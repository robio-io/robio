// SPDX-License-Identifier: MPL-2.0
//! Each local profile presents a different random-looking proof per room.
//! Keep the profile key on this machine. The server sees only a room proof.
use super::Remote;
use crate::{
    live::{control::drop_in::*, hello::DROP_IN},
    project, release,
};
use anyhow::{Context, Result, ensure};
use std::{fs::File, os::unix::fs::MetadataExt};
use tungstenite::Message;

const MAGIC: &[u8] = b"RBDI\x01";
const FILE: &str = "drop-in.robio-private.bin";

fn local_key(create: bool) -> Result<Option<[u8; 32]>> {
    let home = release::home_path()?;
    if !create && !home.try_exists()? && !home.is_symlink() {
        return Ok(None);
    }
    release::private_directory(&home)?;
    let path = home.join(FILE);
    if !create && !path.try_exists()? && !path.is_symlink() {
        return Ok(None);
    }
    // Serialize simultaneous first-use joins. Save before asking for a seat.
    let dir = File::open(&home)?;
    dir.try_lock()
        .context("local profile busy. Retry with the same code")?;
    if create && !path.try_exists()? && !path.is_symlink() {
        let mut key = [0; 32];
        getrandom::fill(&mut key).map_err(|_| anyhow::anyhow!("profile randomness unavailable"))?;
        release::create(&path, &[MAGIC, &key].concat(), 0o600)?;
        dir.sync_all()?;
    }
    ensure!(
        path.symlink_metadata()?.nlink() == 1,
        "unsafe drop-in profile"
    );
    let data = project::read_private(&path, MAGIC.len() + 32)?;
    ensure!(
        data.len() == MAGIC.len() + 32 && data.starts_with(MAGIC),
        "invalid drop-in profile"
    );
    Ok(Some(data[MAGIC.len()..].try_into()?))
}

impl Remote {
    fn proof(&self, key: [u8; 32], id: [u8; 16]) -> [u8; 16] {
        let mut h = blake3::Hasher::new_keyed(&key);
        h.update(b"Robio drop-in guest v1\0")
            .update(&self.seat.key)
            .update(&id)
            .update(self.seat.certificate_sha256.as_bytes());
        h.finalize().as_bytes()[..16].try_into().unwrap()
    }
    pub(super) fn place(&mut self, id: [u8; 16], check: bool) -> Result<bool> {
        let mut key = local_key(false)?;
        loop {
            // An unknown room cannot cause a local credential to be created.
            // Authenticate and check capacity first on a new machine.
            let inspect = check || key.is_none();
            let proof = key.map(|k| self.proof(k, id)).unwrap_or_default();
            let mut socket = self.socket()?;
            let mut request = vec![DROP_IN, self.seat.protocol];
            request.extend(self.seat.key);
            request.extend(id);
            request.push(u8::from(!inspect));
            request.extend(proof);
            socket.send(Message::binary(request))?;
            let Ok(Message::Binary(reply)) = socket.read() else {
                anyhow::bail!(
                    "drop-in check failed. Verify the room and retry with the same code and profile"
                );
            };
            match reply.as_ref() {
                [DROP_IN, AVAILABLE] if inspect => {
                    if check {
                        return Ok(false);
                    }
                    key = local_key(true)?;
                }
                [DROP_IN, ASSIGNED, seat, body @ ..]
                    if key.is_some() && *seat < 128 && body.len() == 24 =>
                {
                    self.seat.version = 1;
                    self.seat.seat = *seat;
                    self.seat.key = body[..16].try_into()?;
                    self.seat.expires_at = u64::from_le_bytes(body[16..].try_into()?);
                    return Ok(true);
                }
                [DROP_IN, PAUSED] => anyhow::bail!("host paused new drop-in reservations"),
                [DROP_IN, FULL] => anyhow::bail!("room full. Ask the host about another room"),
                [DROP_IN, EXPIRED] => anyhow::bail!("drop-in invitation expired"),
                [DROP_IN, STALE] => anyhow::bail!(
                    "drop-in reservation revoked or released. Ask the host for a private invitation"
                ),
                [DROP_IN, LIMIT] => {
                    anyhow::bail!("drop-in reservation limit reached. Ask the host for a new room")
                }
                _ => anyhow::bail!("unexpected drop-in response"),
            }
        }
    }
}
