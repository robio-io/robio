// SPDX-License-Identifier: MPL-2.0
//! One encrypted, single-writer record per pinned invitation. A record always
//! describes the exact next checked request. If a relay dies mid-handshake,
//! either that request is still usable or the host can repeat its Welcome.
use super::{Invitation, host};
use crate::{live::hello::Hello, net::token, project, release};
use anyhow::{Context, Result, ensure};
use aws_lc_rs::aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};
use std::{
    fs::{self, File},
    os::unix::fs::MetadataExt,
    path::PathBuf,
};

const MAGIC: &[u8] = b"RBRL\x01";
const FILE: &str = "next.robio-private.bin";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Inspect,
    Relay,
    Forget,
}

pub(super) struct Recovery {
    dir: File,
    path: PathBuf,
    key: RandomizedNonceKey,
    pub next: Option<Hello>,
    // A browser can miss the local Welcome after the host delivered it.
    // Preserve the exact wire request for that browser's retry as well.
    last: Option<(Hello, Hello)>,
}

impl Recovery {
    pub fn open(seat: &Invitation, mode: Mode) -> Result<Option<Self>> {
        let mut binding = blake3::Hasher::new_derive_key("Robio local relay recovery v1");
        binding
            .update(&seat.key)
            .update(&[seat.protocol, seat.seat])
            .update(seat.certificate_sha256.as_bytes())
            .update(seat.player_id.as_deref().unwrap_or("").as_bytes())
            .update(seat.url.as_bytes());
        let key_bytes = binding.finalize();
        let id = blake3::hash(key_bytes.as_bytes()).to_hex();
        let home = release::home_path()?;
        let root = home.join("relays");
        let folder = root.join(id.as_str());
        for dir in [&home, &root, &folder] {
            if mode != Mode::Relay && !dir.try_exists()? && !dir.is_symlink() {
                return Ok(None);
            }
            release::private_directory(dir)?;
        }
        let dir = File::open(&folder)?;
        if mode != Mode::Inspect {
            dir.try_lock().context("this invitation already has a relay. Keep the original relay or stop it before restarting")?;
        }
        let path = folder.join(FILE);
        let key = RandomizedNonceKey::new(&AES_256_GCM, key_bytes.as_bytes())?;
        let mut store = Self {
            dir,
            path,
            key,
            next: None,
            last: None,
        };
        if store.path.try_exists()? || store.path.is_symlink() {
            let meta = store.path.symlink_metadata()?;
            ensure!(
                meta.is_file() && meta.nlink() == 1,
                "unsafe local recovery file"
            );
            if mode == Mode::Forget {
                store.clear()?;
            } else {
                let mut data = project::read_private(&store.path, 128)?;
                let hello = store.decode(&mut data, seat)
                    .context("invalid local recovery record. Use the original invitation or ask the host to reissue the seat")?;
                store.next = Some(hello);
            }
        } else if mode == Mode::Forget {
            return Ok(None);
        }
        Ok(Some(store))
    }
    fn decode(&self, data: &mut [u8], seat: &Invitation) -> Result<Hello> {
        ensure!(data.starts_with(MAGIC), "unknown record");
        let sealed = &mut data[MAGIC.len()..];
        let (nonce, encrypted) = sealed
            .split_at_mut_checked(NONCE_LEN)
            .context("missing nonce")?;
        let raw = self.key.open_in_place(
            Nonce::try_assume_unique_for_key(nonce)?,
            Aad::from(MAGIC),
            encrypted,
        )?;
        let hello = Hello::decode(raw)?;
        ensure!(
            raw[1] == seat.protocol
                && raw[2..18] == [0; 16]
                && hello.attempt.is_some()
                && hello.resume.is_none_or(|(id, _)| id == seat.seat as usize),
            "unexpected recovery request"
        );
        Ok(hello)
    }
    fn save(&mut self, next: Hello, version: u8) -> Result<()> {
        // Never store the invitation key, code, URL or a browser's loopback key.
        let mut encrypted = next.encode(version, &[0; 16]);
        let nonce = self
            .key
            .seal_in_place_append_tag(Aad::from(MAGIC), &mut encrypted)?;
        let data = [MAGIC, nonce.as_ref(), &encrypted].concat();
        let temp = self
            .path
            .with_file_name(format!(".{}.robio-private.bin", host::hex(&token()?)));
        release::create(&temp, &data, 0o600)?;
        if let Err(err) = fs::rename(&temp, &self.path) {
            let _ = fs::remove_file(&temp);
            return Err(err.into());
        }
        self.next = Some(next);
        self.dir.sync_all()?;
        Ok(())
    }
    pub fn clear(&mut self) -> Result<()> {
        fs::remove_file(&self.path)?;
        self.next = None;
        self.dir.sync_all()?;
        Ok(())
    }
    pub fn request(&mut self, local: Hello, version: u8) -> Result<Hello> {
        if let Some((previous, sent)) = self.last
            && local == previous
        {
            return Ok(sent);
        }
        if let Some(saved) = self.next {
            ensure!(
                local.contract == saved.contract
                    && local.sparse == saved.sparse
                    && local.attempt.is_some(),
                "use the same checked game client to recover this seat"
            );
            // Only a fresh relay link may attach a browser with no previous
            // ticket. A second tab must not inherit the current tab's seat.
            ensure!(
                (self.last.is_none() && local.resume.is_none()) || local.resume == saved.resume,
                "wrong browser ticket. Return to the original tab"
            );
            // Only the connection capability changes on a transport upgrade.
            return Ok(Hello {
                rematch: local.rematch,
                finished: local.finished,
                ..saved
            });
        }
        if local.attempt.is_some() {
            self.save(local, version)?;
        }
        Ok(local)
    }
    pub fn welcome(&mut self, local: Hello, sent: Hello, welcome: &[u8]) -> Result<()> {
        if sent.attempt.is_none() || self.last == Some((local, sent)) {
            return Ok(());
        }
        let next = Hello {
            attempt: Some(token()?),
            resume: Some((usize::from(welcome[2]), welcome[5..21].try_into()?)),
            ..sent
        };
        // Publish to disk before the browser can confirm a rotated ticket.
        self.save(next, welcome[1])?;
        self.last = Some((local, sent));
        Ok(())
    }
}
