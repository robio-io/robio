// SPDX-License-Identifier: MPL-2.0
//! Optional closed rosters. TLS authenticates the client certificate, then
//! the gateway checks its exact fingerprint against the requested seat.
use super::host::hex;
use crate::{project, release};
use anyhow::{Context, Result, ensure};
use rcgen::{CertificateParams, DnType, ExtendedKeyUsagePurpose, KeyPair, KeyUsagePurpose};
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, PrivateKeyDer, UnixTime, pem::PemObject},
    server::WebPkiClientVerifier,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, path::Path, sync::Arc};

const FILE: &str = "player-identity.json";
type Cert = CertificateDer<'static>;

fn fingerprint(certificate: &CertificateDer<'_>) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, certificate.as_ref());
    hex(digest.as_ref())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Player {
    version: u8,
    public_pem: String,
    private_der: Vec<u8>,
}
impl Player {
    fn generate() -> Result<Self> {
        let key = KeyPair::generate()?;
        let mut params = CertificateParams::default();
        // Unique, opaque names keep the issuer lookup independent of roster size.
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(DnType::CommonName, hex(&crate::net::token()?));
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        Ok(Self {
            version: 1,
            public_pem: params.self_signed(&key)?.pem(),
            private_der: key.serialize_der(),
        })
    }
    fn read(path: &Path) -> Result<Self> {
        let bytes = project::read_private(path, 32768).context(
            "player credential unavailable. Use the ROBIO_HOME that created this player",
        )?;
        let profile: Self = serde_json::from_slice(&bytes)?;
        ensure!(profile.version == 1, "unsupported player identity");
        Ok(profile)
    }
    fn material(self) -> Result<(Cert, PrivateKeyDer<'static>)> {
        let cert = CertificateDer::from_pem_slice(self.public_pem.as_bytes())?;
        let key = PrivateKeyDer::Pkcs8(self.private_der.into());
        Ok((cert, key))
    }
}

pub fn enroll(out: Option<&Path>) -> Result<Value> {
    let path = release::private_home()?.join(FILE);
    let created = !path.try_exists()?;
    if created {
        let data = serde_json::to_vec(&Player::generate()?)?;
        release::create(&path, &data, 0o600)?;
    }
    let player = Player::read(&path)?;
    let pem = player.public_pem.clone();
    let (cert, key) = player.material()?;
    let id = fingerprint(&cert);
    let pair = rustls::sign::CertifiedKey::from_der(
        vec![cert],
        key,
        &rustls::crypto::aws_lc_rs::default_provider(),
    )?;
    pair.keys_match()?;
    if let Some(path) = out {
        release::create(path, pem.as_bytes(), 0o600)?;
    }
    Ok(json!({"ok":true,"scope":"local","playerId":id,"created":created,"publicCertificate":out}))
}

pub(super) fn client(
    builder: rustls::ConfigBuilder<ClientConfig, rustls::client::WantsClientCert>,
    expected: &str,
) -> Result<ClientConfig> {
    let (cert, key) = credentials(expected)?;
    Ok(builder.with_client_auth_cert(vec![cert], key)?)
}

pub(super) fn credentials(expected: &str) -> Result<(Cert, PrivateKeyDer<'static>)> {
    let home = release::home_path()?;
    ensure!(
        home.try_exists()?,
        "player credential unavailable. Use the ROBIO_HOME that created this player"
    );
    release::private_directory(&home)?;
    let player = Player::read(&home.join(FILE))?;
    let (cert, key) = player.material()?;
    ensure!(
        fingerprint(&cert) == expected,
        "this invitation belongs to a different player"
    );
    Ok((cert, key))
}

fn public_certificate(path: &Path) -> Result<Cert> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected regular public certificate file"
    );
    let bytes = project::read_bounded(path, 8192)?;
    let pem = std::str::from_utf8(&bytes)?.trim_ascii();
    let body = pem
        .strip_prefix("-----BEGIN CERTIFICATE-----")
        .and_then(|s| s.strip_suffix("-----END CERTIFICATE-----"))
        .context("expected a single public certificate")?;
    ensure!(
        !body.contains('-'),
        "supply one public certificate per seat"
    );
    Ok(CertificateDer::from_pem_slice(pem.as_bytes())?)
}

type Verifier = Arc<dyn rustls::server::danger::ClientCertVerifier>;
fn verifier(certs: &[Cert]) -> Result<Verifier> {
    let mut roots = RootCertStore::empty();
    for cert in certs {
        roots.add(cert.clone())?;
    }
    let verifier = WebPkiClientVerifier::builder_with_provider(
        roots.into(),
        Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
    )
    .clear_root_hint_subjects()
    .build()?;
    for cert in certs {
        verifier
            .verify_client_cert(cert, &[], UnixTime::now())
            .context("invalid or expired player certificate")?;
    }
    Ok(verifier)
}

pub fn inspect(path: &Path) -> Result<Value> {
    let cert = public_certificate(path)?;
    verifier(std::slice::from_ref(&cert))?;
    Ok(json!({"ok":true,"scope":"local","playerId":fingerprint(&cert),"publicCertificate":path}))
}

pub(super) struct Roster {
    players: Vec<Option<String>>,
    pub verifier: Verifier,
}
impl Roster {
    pub fn load(dir: &Path, seats: u8) -> Result<Self> {
        ensure!(
            dir.symlink_metadata()?.is_dir(),
            "expected roster directory"
        );
        let mut players = vec![None; usize::from(seats)];
        let mut certs = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let filename = entry.file_name();
            if filename == ".DS_Store" {
                continue;
            }
            let name = filename.to_str().context("invalid roster filename")?;
            let id: usize = name
                .strip_suffix(".pem")
                .context("roster files must be named SEAT.pem")?
                .parse()?;
            ensure!(
                id < players.len() && format!("{id}.pem") == name && entry.file_type()?.is_file(),
                "invalid roster seat {name}"
            );
            let cert = public_certificate(&entry.path())
                .with_context(|| format!("invalid player certificate for seat {id}"))?;
            let player = fingerprint(&cert);
            ensure!(
                !players.iter().flatten().any(|p| p == &player),
                "duplicate player in roster"
            );
            certs.push(cert);
            players[id] = Some(player);
        }
        ensure!(!certs.is_empty(), "empty player roster");
        let verifier = verifier(&certs)?;
        Ok(Self { players, verifier })
    }
    pub fn ids(&self) -> &[Option<String>] {
        &self.players
    }
    pub fn binding(&self) -> [u8; 32] {
        let mut hash = blake3::Hasher::new();
        hash.update(b"robio-roster-v1");
        for id in &self.players {
            hash.update(&[u8::from(id.is_some())]);
            if let Some(id) = id {
                hash.update(id.as_bytes());
            }
        }
        *hash.finalize().as_bytes()
    }
    pub fn seat(&self, leaf: &CertificateDer<'_>) -> Result<usize> {
        let id = fingerprint(leaf);
        self.players
            .iter()
            .position(|p| p.as_ref() == Some(&id))
            .context("unregistered client certificate")
    }
}
