// SPDX-License-Identifier: MPL-2.0
//! A disposable, room-authenticated cache. The journal is still the source
//! of all commands, acknowledgements, access changes and party allocations.
use super::{Game, state::State};
use crate::{
    project::{self, Project},
    release,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    time::Instant,
};

const MAGIC: &[u8; 5] = b"RBGC\x01";
const NAME: &str = "game.robio-private.bin";
const MAX: usize = 1024 * 1024;
const PREFIX: usize = 5 + 32 + 4 + 8 + 32;
const TAG: usize = 32;

impl Game {
    pub(super) fn save_game(&mut self, tick: u32) -> Result<Vec<u8>> {
        self.bounded(|g| {
            let mut header = [0u8; 6];
            header[..4].copy_from_slice(&tick.to_le_bytes());
            header[5] = b'S';
            g.stream.get_mut().write_all(&header)?;
            let mut size = [0; 4];
            g.stream.read_exact(&mut size)?;
            let size = u32::from_le_bytes(size) as usize;
            ensure!(
                (1..=MAX).contains(&size),
                "game checkpoint size must be 1..1048576"
            );
            let mut data = vec![0; size];
            g.stream.read_exact(&mut data)?;
            Ok(data)
        })
        .context("saving game checkpoint")
    }
    pub(super) fn load_game(&mut self, tick: u32, data: &[u8]) -> Result<()> {
        self.bounded(|g| {
            ensure!(
                g.initial && (1..=MAX).contains(&data.len()),
                "invalid game checkpoint"
            );
            let mut header = [0u8; 10];
            header[..4].copy_from_slice(&tick.to_le_bytes());
            header[5] = b'L';
            header[6..].copy_from_slice(&(data.len() as u32).to_le_bytes());
            g.stream.get_mut().write_all(&header)?;
            g.stream.get_mut().write_all(data)?;
            let mut reply = [0];
            g.stream.read_exact(&mut reply)?;
            ensure!(reply == *b"R", "game declined checkpoint");
            Ok(())
        })
        .context("loading game checkpoint. Disable checkpoint in robio.json to force full replay")
    }
}

pub(super) struct Cache {
    interval: u32,
    build: blake3::Hash,
    prefix: blake3::Hasher,
    pending: Option<Vec<u8>>,
    saved: Option<u32>,
    restored: Option<u32>,
    replayed: u32,
    failures: u64,
    rejected: bool,
    last_save_us: Option<u128>,
}
pub(super) struct Image {
    pub tick: u32,
    pub bytes: u64,
    data: Vec<u8>,
}
impl Cache {
    fn build_id(root: &Path, p: &Project, header: &[u8], files: &[String]) -> Result<blake3::Hash> {
        let mut engine = blake3::Hasher::new();
        engine.update(b"robio-game-build-v1\0").update(header);
        if p.isolated() {
            engine.update(b"\0isolated-v1");
        }
        serde_json::to_writer(&mut engine, &p.command)?;
        engine.update(release::checkpoint_digest(root, files)?.as_bytes());
        Ok(engine.finalize())
    }
    pub fn new(root: &Path, p: &Project, header: &[u8]) -> Result<Option<Self>> {
        let Some(config) = &p.checkpoint else {
            return Ok(None);
        };
        let mut prefix = blake3::Hasher::new();
        prefix.update(header);
        Ok(Some(Self {
            interval: config.interval_ticks,
            build: Self::build_id(root, p, header, &config.files)?,
            prefix,
            pending: None,
            saved: None,
            restored: None,
            replayed: 0,
            failures: 0,
            rejected: false,
            last_save_us: None,
        }))
    }
    pub fn check_rematch(&self, root: &Path, p: &Project, header: &[u8]) -> Result<()> {
        let config = p
            .checkpoint
            .as_ref()
            .context("missing game checkpoint config")?;
        ensure!(
            self.build == Self::build_id(root, p, header, &config.files)?,
            "game files changed. Restore the original build before a rematch"
        );
        Ok(())
    }
    pub fn recheck(&mut self, root: &Path, p: &Project, header: &[u8]) -> Result<()> {
        let config = p
            .checkpoint
            .as_ref()
            .context("missing game checkpoint config")?;
        self.build = Self::build_id(root, p, header, &config.files)?;
        Ok(())
    }
    pub fn track(&mut self, data: &[u8]) {
        self.prefix.update(data);
    }
    // Stage the state *before* a new input. Only install the cache after
    // that input commits, so recovery always verifies at least one full
    // post-restore set of private views, even at a checkpoint boundary.
    pub fn capture(&mut self, game: &mut Game, state: &State, tick: u32, bytes: u64) -> Result<()> {
        if !tick.is_multiple_of(self.interval) {
            return Ok(());
        }
        let start = Instant::now();
        let blob = game.save_game(tick - 1)?;
        let mut image = Vec::with_capacity(PREFIX + blob.len() + TAG);
        image.extend(MAGIC);
        image.extend(self.build.as_bytes());
        image.extend((tick - 1).to_le_bytes());
        image.extend(bytes.to_le_bytes());
        image.extend(self.prefix.finalize().as_bytes());
        image.extend(blob);
        image.extend(state.game_mac(&image).as_bytes());
        self.pending = Some(image);
        self.last_save_us = Some(start.elapsed().as_micros());
        Ok(())
    }
    pub fn install(&mut self, state: &State, tick: u32) {
        let Some(image) = self.pending.take() else {
            return;
        };
        let start = Instant::now();
        if write_image(state, &image).is_ok() {
            self.saved = Some(tick - 1);
        } else {
            self.failures += 1;
        }
        self.last_save_us =
            Some(self.last_save_us.unwrap_or_default() + start.elapsed().as_micros());
    }
    pub fn begin(&mut self, state: &State, header: &[u8], length: u64) -> Option<Image> {
        self.prefix.reset().update(header);
        self.pending = None;
        self.saved = None;
        self.restored = None;
        self.replayed = 0;
        self.rejected = false;
        match self.read(state, length) {
            Ok(image) => {
                self.saved = image.as_ref().map(|s| s.tick);
                image
            }
            Err(_) => {
                self.rejected = true;
                None
            }
        }
    }
    fn read(&self, state: &State, length: u64) -> Result<Option<Image>> {
        let path = state.dir.join(NAME);
        let meta = match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        ensure!(meta.is_file() && meta.nlink() == 1, "unsafe game cache");
        let data = project::read_private(&path, PREFIX + MAX + TAG)?;
        ensure!(
            data.len() > PREFIX + TAG && data.starts_with(MAGIC),
            "invalid game cache"
        );
        let (body, tag) = data.split_at(data.len() - TAG);
        ensure!(
            state.game_mac(body) == blake3::Hash::from_bytes(tag.try_into()?),
            "invalid game cache authenticator"
        );
        ensure!(
            data[5..37] == self.build.as_bytes()[..],
            "changed game code"
        );
        let tick = u32::from_le_bytes(data[37..41].try_into()?);
        let bytes = u64::from_le_bytes(data[41..49].try_into()?);
        ensure!(bytes < length && tick < 1_000_000, "outdated game cache");
        Ok(Some(Image { tick, bytes, data }))
    }
    pub fn apply(&mut self, game: &mut Game, image: &Image, bytes: u64) -> Result<()> {
        ensure!(
            bytes.to_le_bytes() == image.data[41..49]
                && self.prefix.finalize().as_bytes()[..] == image.data[49..PREFIX],
            "journal prefix differs from authenticated game checkpoint"
        );
        game.load_game(image.tick, &image.data[PREFIX..image.data.len() - TAG])?;
        self.restored = Some(image.tick);
        Ok(())
    }
    pub fn verified(&mut self, replayed: u32) {
        self.replayed = replayed;
    }
    pub fn report(&self) -> Value {
        json!({"intervalTicks":self.interval,"savedTick":self.saved,"restoredFromTick":self.restored,
            "replayedSteps":self.replayed,"rejectedAtRestore":self.rejected,"writeFailures":self.failures,
            "lastSaveUs":self.last_save_us})
    }
}

fn write_image(state: &State, image: &[u8]) -> Result<()> {
    let temp = state.dir.join(format!(
        ".{}.robio-private.json",
        super::host::hex(&crate::net::token()?)
    ));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp)?;
    let result = (|| -> Result<()> {
        file.write_all(image)?;
        file.sync_data()?;
        fs::rename(&temp, state.dir.join(NAME))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
