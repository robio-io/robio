// SPDX-License-Identifier: MPL-2.0
//! Prepare replacement TLS identities off the room loop. Every accepted
//! connection snapshots a complete config, including the roster verifier.
use crate::project;
use anyhow::{Context, Result, ensure};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject},
    server::danger::ClientCertVerifier,
};
use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};

#[derive(Clone)]
pub(super) struct Live(Arc<RwLock<Arc<ServerConfig>>>);

impl Live {
    pub fn new(config: Arc<ServerConfig>) -> Self {
        Self(Arc::new(RwLock::new(config)))
    }
    pub fn current(&self) -> Arc<ServerConfig> {
        self.0.read().unwrap().clone()
    }
    pub fn install(&self, config: Arc<ServerConfig>) {
        *self.0.write().unwrap() = config;
    }
}

pub(super) struct Source {
    pub cert: PathBuf,
    pub key: PathBuf,
    pub name: String,
    pub verifier: Option<Arc<dyn ClientCertVerifier>>,
}

pub(super) struct Loaded {
    pub config: Arc<ServerConfig>,
    pub fingerprint: String,
    pub expires: i64,
}

impl Source {
    pub fn load(&self) -> Result<Loaded> {
        let key = PrivateKeyDer::from_pem_slice(&project::read_private(&self.key, 65536)?)?;
        let bytes = project::read_bounded(&self.cert, 1024 * 1024)?;
        let chain = CertificateDer::pem_slice_iter(&bytes)
            .take(17)
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(
            chain.len() <= 16,
            "TLS certificate chain exceeds 16 certificates"
        );
        prepare(chain, key, &self.name, self.verifier.clone())
    }
}

pub(super) fn prepare(
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
    name: &str,
    verifier: Option<Arc<dyn ClientCertVerifier>>,
) -> Result<Loaded> {
    let leaf = chain.first().context("missing leaf certificate")?;
    rustls::client::verify_server_name(
        &rustls::server::ParsedCertificate::try_from(leaf)?,
        &ServerName::try_from(name)?,
    )
    .context("TLS certificate does not cover the advertised name. Check --domain or --bind")?;
    // Check the material the operator supplied. Only the client can decide
    // whether the final issuer chains to one of its own trust anchors.
    let mut previous: Option<x509_parser::certificate::X509Certificate<'_>> = None;
    let mut expires = i64::MAX;
    for der in &chain {
        let (rest, cert) = x509_parser::parse_x509_certificate(der)
            .map_err(|_| anyhow::anyhow!("invalid TLS certificate"))?;
        ensure!(
            rest.is_empty() && cert.validity().is_valid(),
            "TLS certificate expired, not yet valid or malformed"
        );
        expires = expires.min(cert.validity().not_after.timestamp());
        if let Some(child) = previous {
            ensure!(cert.is_ca(), "TLS issuer must be a CA");
            ensure!(
                child.issuer() == cert.subject(),
                "TLS chain order mismatch. Supply the leaf first"
            );
            child
                .verify_signature(Some(cert.public_key()))
                .context("invalid TLS issuer signature")?;
        } else {
            ensure!(!cert.is_ca(), "TLS leaf cannot be a CA");
            if let Some(usage) = cert.extended_key_usage()? {
                ensure!(
                    usage.value.any || usage.value.server_auth,
                    "TLS leaf lacks server authentication usage"
                );
            }
            if let Some(usage) = cert.key_usage()? {
                ensure!(
                    usage.value.digital_signature(),
                    "TLS leaf cannot sign handshakes"
                );
            }
        }
        previous = Some(cert);
    }
    let fingerprint = super::host::hex(
        aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, leaf.as_ref()).as_ref(),
    );
    // Use fresh session storage and ticket keys, even for a chain-only change.
    let builder = ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?;
    let mut config = match verifier {
        Some(check) => builder.with_client_cert_verifier(check),
        None => builder.with_no_client_auth(),
    }
    .with_single_cert(chain, key)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Loaded {
        config: Arc::new(config),
        fingerprint,
        expires,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{
        CertificateParams, ExtendedKeyUsagePurpose, KeyPair, KeyUsagePurpose, date_time_ymd,
    };

    #[test]
    fn refuses_out_of_date_and_non_server_certificates() -> Result<()> {
        let key = KeyPair::generate()?;
        for case in ["expired", "future", "client", "signing"] {
            let mut params = CertificateParams::new(vec!["test.invalid".to_owned()])?;
            match case {
                "expired" => params.not_after = date_time_ymd(2001, 1, 1),
                "future" => params.not_before = date_time_ymd(4090, 1, 1),
                "client" => params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth],
                _ => params.key_usages = vec![KeyUsagePurpose::KeyEncipherment],
            }
            let cert = params.self_signed(&key)?;
            let result = prepare(
                vec![cert.der().clone()],
                PrivateKeyDer::Pkcs8(key.serialize_der().into()),
                "test.invalid",
                None,
            );
            let error = result
                .err()
                .context("inappropriate certificate accepted")?
                .to_string();
            assert!(
                error.contains(match case {
                    "expired" | "future" => "not yet valid",
                    "client" => "server authentication",
                    _ => "cannot sign",
                }),
                "{case} {error}"
            );
        }
        Ok(())
    }
}
