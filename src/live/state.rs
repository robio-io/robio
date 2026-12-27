// SPDX-License-Identifier: MPL-2.0
//! Private host material stays outside the portable replay. The journal stores
//! only grant and ticket generations, expiration times and attempt digests.
use crate::{net::token, project, release};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    net::IpAddr,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(super) const OPERATOR: &str = "room.robio-invites.json";
pub(super) const CHECKPOINT: &str = "access.robio-private.json";
pub(super) const PROFILE: &str = "host.robio-private.json";
pub(super) const MARKER: [u8; 4] = [255; 4];
pub(super) const SIZE: usize = 42;
const REVOKE: u8 = 1;
const REISSUE: u8 = 2;
const ROTATE: u8 = 3;
const CONFIRM: u8 = 4;
const DROP_IN_POLICY: u8 = 5;
const RENEW_TLS: u8 = 6;
const REMATCH: u8 = 7;

pub(super) fn millis() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DropIn {
    pub until: u64,
    pub local: Option<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    version: u8,
    secret: [u8; 32],
    pub ip: IpAddr,
    pub port: u16,
    pub authority: String,
    pub fingerprint: String,
    pub certificate: Option<String>,
    pub private_der: Option<Vec<u8>>,
    pub expires_ms: u64,
    pub teams: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_in: Option<DropIn>,
}
pub(super) struct State {
    pub dir: PathBuf,
    pub profile: Profile,
    pub binding: [u8; 32],
    pub restoring: bool,
    stage: Option<(release::Stage, PathBuf)>,
}
impl State {
    pub fn load(dir: &Path, ip: IpAddr, port: u16) -> Result<Option<Self>> {
        let Some(room) = Self::read(dir)? else {
            return Ok(None);
        };
        ensure!(
            room.profile.ip == ip && (port == 0 || port == room.profile.port),
            "state requires the original bind address and port. Use --port 0 to reuse the saved port"
        );
        Ok(Some(room))
    }
    pub fn read(dir: &Path) -> Result<Option<Self>> {
        let meta = match dir.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
            "state must be a private, owner-only directory"
        );
        let path = dir.join(PROFILE);
        ensure!(
            path.symlink_metadata()
                .context("missing state identity. Use a new directory for a new room")?
                .nlink()
                == 1,
            "expected a single-link state identity"
        );
        let bytes = project::read_private(&path, 65536)?;
        let profile: Profile = serde_json::from_slice(&bytes).context("invalid room identity")?;
        ensure!(
            profile.version == 1
                && profile.port != 0
                && profile.certificate.is_some() == profile.private_der.is_some(),
            "invalid room identity"
        );
        let state = Self {
            dir: dir.to_owned(),
            profile,
            binding: *blake3::hash(&bytes).as_bytes(),
            restoring: true,
            stage: None,
        };
        let operator = state.operator_path();
        if operator.try_exists()? || operator.is_symlink() {
            let old: serde_json::Value =
                serde_json::from_slice(&project::read_private(&operator, 1024 * 1024)?)?;
            ensure!(
                old["stateId"] == super::host::hex(&state.binding),
                "unexpected operator file in room directory"
            );
        }
        Ok(Some(state))
    }
    pub fn create(
        dir: &Path,
        address: std::net::SocketAddr,
        authority: String,
        fingerprint: String,
        generated: Option<(String, Vec<u8>)>,
        ttl: u64,
        pool: (Option<u8>, Option<DropIn>),
    ) -> Result<Self> {
        let (teams, drop_in) = pool;
        let (certificate, private_der) = generated.unzip();
        let mut secret = [0; 32];
        getrandom::fill(&mut secret).map_err(|_| anyhow::anyhow!("room randomness unavailable"))?;
        let profile = Profile {
            version: 1,
            secret,
            ip: address.ip(),
            port: address.port(),
            authority,
            fingerprint,
            certificate,
            private_der,
            expires_ms: if teams.is_some() {
                0
            } else {
                millis()? + ttl * 1000
            },
            teams,
            drop_in,
        };
        let bytes = serde_json::to_vec(&profile)?;
        let stage = release::Stage::create(dir)?;
        release::create(&stage.path().join(PROFILE), &bytes, 0o600)?;
        let state = Self {
            dir: stage.path().to_owned(),
            profile,
            binding: *blake3::hash(&bytes).as_bytes(),
            restoring: false,
            stage: Some((stage, dir.to_owned())),
        };
        state.checkpoint(0, blake3::Hash::from_bytes(state.binding))?;
        Ok(state)
    }
    // Keep the identity and journal private until the initial game tick succeeds.
    pub fn install(&mut self) -> Result<()> {
        if let Some((stage, dest)) = self.stage.take() {
            stage.finish(&dest)?;
            self.dir = dest;
            fs::File::open(
                self.dir
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new(".")),
            )?
            .sync_all()?;
        }
        Ok(())
    }
    // The latest entry may have synced just before the checkpoint was
    // interrupted. Authenticate even those entries on private restoration.
    pub fn authenticate(&self, digest: blake3::Hash) -> [u8; 16] {
        let mut mac = blake3::Hasher::new_keyed(&self.profile.secret);
        mac.update(b"robio-access-change-v1\0")
            .update(&self.binding)
            .update(digest.as_bytes());
        mac.finalize().as_bytes()[..16].try_into().unwrap()
    }
    pub fn game_mac(&self, data: &[u8]) -> blake3::Hash {
        let mut mac = blake3::Hasher::new_keyed(&self.profile.secret);
        mac.update(b"robio-game-cache-v1\0")
            .update(&self.binding)
            .update(data);
        mac.finalize()
    }
    // Pin the journal prefix of the most recent durable access change.
    // A complete truncation at an older valid record boundary must not undo
    // a revocation or make a superseded ticket valid again.
    fn seal(&self, size: u64, digest: blake3::Hash) -> [u8; 32] {
        let mut mac = blake3::Hasher::new_keyed(&self.profile.secret);
        mac.update(b"robio-access-prefix-v1\0")
            .update(&self.binding)
            .update(&size.to_le_bytes())
            .update(digest.as_bytes());
        *mac.finalize().as_bytes()
    }
    pub fn checkpoint(&self, size: u64, digest: blake3::Hash) -> Result<()> {
        let data = serde_json::to_vec(&(size, digest.as_bytes(), self.seal(size, digest)))?;
        let temp = self.dir.join(format!(
            ".{}.robio-private.json",
            super::host::hex(&token()?)
        ));
        release::create(&temp, &data, 0o600)?;
        fs::rename(temp, self.dir.join(CHECKPOINT))?;
        fs::File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
    pub fn guard(&self) -> Result<Option<(u64, blake3::Hash)>> {
        let data = project::read_private(&self.dir.join(CHECKPOINT), 1024)?;
        let (size, digest, mac): (u64, [u8; 32], [u8; 32]) = serde_json::from_slice(&data)?;
        let digest = blake3::Hash::from_bytes(digest);
        ensure!(
            blake3::Hash::from_bytes(self.seal(size, digest)) == mac,
            "access checkpoint does not match this room"
        );
        Ok((size > 0).then_some((size, digest)))
    }
    pub fn operator_path(&self) -> PathBuf {
        self.dir.join(OPERATOR)
    }
    pub fn journal_path(&self) -> PathBuf {
        self.dir.join("match.rbj")
    }
    pub fn save_operator(&self, data: &[u8]) -> Result<()> {
        let target = self.operator_path();
        if !self.restoring {
            return release::create(&target, data, 0o600);
        }
        self.replace_operator(data)
    }
    pub fn replace_operator(&self, data: &[u8]) -> Result<()> {
        let target = self.operator_path();
        let temp = self.dir.join(format!(
            ".{}.robio-invites.json",
            super::host::hex(&token()?)
        ));
        release::create(&temp, data, 0o600)?;
        fs::rename(temp, target)?;
        fs::File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
    fn derive(&self, role: u8, seat: usize, generation: [u8; 16]) -> [u8; 16] {
        let mut h = blake3::Hasher::new_keyed(&self.profile.secret);
        h.update(b"robio-room-v1\0")
            .update(&[role, seat as u8])
            .update(&generation);
        h.finalize().as_bytes()[..16].try_into().unwrap()
    }
    pub fn drop_in_key(&self) -> [u8; 16] {
        self.derive(6, 0, [0; 16])
    }
    pub fn reservation(&self, generation: [u8; 16]) -> [u8; 16] {
        self.derive(5, 0, generation)
    }
    pub fn permit(&self, id: usize, saved: &Saved) -> Grant {
        Grant {
            key: self.derive(REISSUE, id, saved.generation),
            until: saved.until.unwrap_or(self.profile.expires_ms),
            active: !saved.revoked,
            pooled: self.profile.teams.is_some() && saved.pool_eligible(),
            reservation: saved.booked.then(|| self.reservation(saved.generation)),
        }
    }
    pub fn ticket(&self, id: usize, saved: &Saved) -> Option<[u8; 16]> {
        saved.ticket.map(|salt| self.derive(ROTATE, id, salt))
    }
}

pub(super) struct Grant {
    pub key: [u8; 16],
    pub until: u64,
    pub active: bool,
    pub pooled: bool,
    pub reservation: Option<[u8; 16]>,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Saved {
    booked: bool,
    generation: [u8; 16],
    until: Option<u64>,
    revoked: bool,
    ticket: Option<[u8; 16]>,
    pending: Option<([u8; 16], u64)>,
}
impl Saved {
    fn pool_eligible(&self) -> bool {
        !self.revoked && (self.booked || self.until.is_none())
    }
    pub fn assign(&mut self, salt: [u8; 16], until: u64) -> Result<()> {
        ensure!(
            self.ticket.is_none() && self.pool_eligible(),
            "cannot reserve protected seat"
        );
        *self = Self {
            generation: salt,
            until: Some(until),
            booked: true,
            ..Self::default()
        };
        Ok(())
    }
    pub fn release(&mut self) -> Result<[u8; 16]> {
        ensure!(
            self.booked && self.ticket.is_none(),
            "cannot release a protected seat"
        );
        let salt = self.generation;
        *self = Self::default();
        Ok(salt)
    }
    pub fn pending(&self) -> Result<Option<([u8; 16], Duration)>> {
        let now = millis()?;
        Ok(self.pending.map(|(tag, end)| {
            (
                tag,
                Duration::from_millis(end.saturating_sub(now).min(30_000)),
            )
        }))
    }
    pub fn apply(&mut self, event: &Event) -> Result<()> {
        let data = &event.0;
        let nonce = data[2..18].try_into().unwrap();
        let until = u64::from_le_bytes(data[18..26].try_into().unwrap());
        let tag = data[26..42].try_into().unwrap();
        match data[1] {
            REVOKE => {
                *self = Self {
                    revoked: true,
                    ..Default::default()
                }
            }
            REISSUE => {
                *self = Self {
                    generation: nonce,
                    until: Some(until),
                    ..Default::default()
                }
            }
            ROTATE => {
                ensure!(!self.revoked, "ticket for revoked seat");
                self.ticket = Some(nonce);
                self.pending = (until != 0).then_some((tag, until));
            }
            CONFIRM => {
                ensure!(self.pending.take().is_some(), "no pending ticket");
            }
            _ => anyhow::bail!("unknown access record"),
        }
        Ok(())
    }
}

pub(super) struct Event(pub [u8; SIZE]);
impl Event {
    fn new(id: usize, kind: u8) -> Self {
        let mut data = [0; SIZE];
        data[0] = id as u8;
        data[1] = kind;
        Self(data)
    }
    // No seat uses id 255. The remaining bytes must be canonical zeroes.
    pub fn rematch(number: u8, baseline: blake3::Hash) -> Self {
        let mut event = Self::new(255, REMATCH);
        event.0[2] = number;
        event.0[3..35].copy_from_slice(baseline.as_bytes());
        event
    }
    pub fn next_match(&self, current: u8, baseline: blake3::Hash) -> Result<Option<u8>> {
        if self.0[1] != REMATCH {
            return Ok(None);
        }
        let next = current.checked_add(1).context("match limit reached")?;
        ensure!(
            self.0 == Self::rematch(next, baseline).0,
            "invalid rematch number or initial private views"
        );
        Ok(Some(next))
    }
    pub fn renew_tls(fingerprint: &str) -> Result<Self> {
        let mut event = Self::new(255, RENEW_TLS);
        let digest = data_encoding::HEXLOWER.decode(fingerprint.as_bytes())?;
        ensure!(digest.len() == 32, "expected a SHA-256 fingerprint");
        event.0[2..34].copy_from_slice(&digest);
        Ok(event)
    }
    pub fn tls_fingerprint(&self) -> Result<Option<String>> {
        if self.0[1] != RENEW_TLS {
            return Ok(None);
        }
        ensure!(
            self.0[0] == 255 && self.0[34..] == [0; 8],
            "invalid TLS renewal record"
        );
        Ok(Some(super::host::hex(&self.0[2..34])))
    }
    pub fn drop_in_policy(paused: bool) -> Self {
        let mut event = Self::new(255, DROP_IN_POLICY);
        event.0[2] = u8::from(paused);
        event
    }
    pub fn policy(&self) -> Result<Option<bool>> {
        if self.0[1] != DROP_IN_POLICY {
            return Ok(None);
        }
        let paused = self.0[2] == 1;
        ensure!(
            self.0 == Self::drop_in_policy(paused).0,
            "malformed drop-in policy record"
        );
        Ok(Some(paused))
    }
    pub fn seat(&self) -> usize {
        usize::from(self.0[0])
    }
    pub fn replace(id: usize, expiry: Option<u64>) -> Result<Self> {
        let mut e = Self::new(id, if expiry.is_some() { REISSUE } else { REVOKE });
        if let Some(unix) = expiry {
            e.0[2..18].copy_from_slice(&token()?);
            e.0[18..26].copy_from_slice(&unix.to_le_bytes());
        }
        Ok(e)
    }
    pub fn rotate(id: usize, attempt: Option<[u8; 16]>) -> Result<Self> {
        let mut e = Self::new(id, ROTATE);
        e.0[2..18].copy_from_slice(&token()?);
        if let Some(tag) = attempt {
            e.0[18..26].copy_from_slice(&(millis()? + 30_000).to_le_bytes());
            e.0[26..].copy_from_slice(&tag);
        }
        Ok(e)
    }
    pub fn confirm(id: usize) -> Self {
        Self::new(id, CONFIRM)
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    #[test]
    fn room_policy_has_no_seat_and_rejects_noncanonical_bytes() {
        for paused in [false, true] {
            let event = Event::drop_in_policy(paused);
            assert_eq!(event.policy().unwrap(), Some(paused));
            assert!(Saved::default().apply(&event).is_err());
            for i in 0..SIZE {
                if i == 1 {
                    continue;
                }
                let mut other = Event(event.0);
                other.0[i] ^= 128;
                assert!(other.policy().is_err());
            }
        }
        assert_eq!(Event::confirm(0).policy().unwrap(), None);
    }
}
