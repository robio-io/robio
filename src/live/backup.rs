// SPDX-License-Identifier: MPL-2.0
//! Offline recovery for durable rooms. The format has exactly three streams,
//! no archive-supplied filenames, and no operator credentials or game cache.
use super::{
    journal,
    state::{self, State},
};
use crate::{onboard, process, release};
use anyhow::{Context, Result, ensure};
use aws_lc_rs::aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const KEY: &str = "backup-key.robio-private.bin";
const KEY_MAGIC: &[u8; 5] = b"RBBK\x01";
const MAGIC: &[u8; 5] = b"RBBA\x01";
const STREAMS: [(&str, u64); 3] = [
    (state::PROFILE, 65536),
    (state::CHECKPOINT, 1024),
    ("match.rbj", journal::MAX_BYTES),
];
const BLOCK: usize = 65536;
const TAG: usize = 16;
// Version, archive random ID, signed release ID (zero for a development
// project), and three little-endian lengths. Bind every block to this header.
const HEADER: usize = 5 + 16 + 32 + 3 * 4;

#[derive(clap::Args)]
pub struct Options {
    /// Trusted project or signed game directory used for replay.
    #[arg(long, default_value = ".")]
    project: PathBuf,
    /// New .rbb archive for backup, or a new private room directory for restore.
    #[arg(long)]
    out: PathBuf,
    /// Existing Robio backup key file. Default is in ROBIO_HOME, created only on backup.
    #[arg(long)]
    key_file: Option<PathBuf>,
}

fn parent(p: &Path) -> &Path {
    p.parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn private(path: &Path, max: u64) -> Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let m = f.metadata()?;
    ensure!(
        m.is_file() && m.nlink() == 1 && m.mode() & 0o077 == 0 && m.len() <= max,
        "expected an owner-only, single-link regular file of at most {max} bytes"
    );
    Ok(f)
}

// The journal lock excludes other Robio hosts. Also detect edits by the
// project or external tools while auditing, without buffering a whole match.
pub(super) fn room_digest(dir: &Path) -> Result<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    for (name, max) in STREAMS {
        let f = private(&dir.join(name), max)?;
        let len = f.metadata()?.len();
        hash.update(&len.to_le_bytes());
        ensure!(
            std::io::copy(&mut f.take(max + 1), &mut hash)? == len,
            "room changed during audit"
        );
    }
    Ok(hash.finalize())
}

fn create(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create_new(true)
        .open(path)?)
}

fn release_id(root: &Path) -> Result<Option<blake3::Hash>> {
    let receipt = root.join("robio-release.json");
    if receipt.try_exists()? || receipt.is_symlink() {
        let report = release::verify(root, None, None)?;
        return Ok(Some(blake3::Hash::from_hex(
            report["releaseId"].as_str().context("missing release ID")?,
        )?));
    }
    Ok(None)
}

fn aad(header: &[u8; HEADER], stream: usize, index: usize) -> [u8; HEADER + 5] {
    let mut data = [0; HEADER + 5];
    data[..HEADER].copy_from_slice(header);
    data[HEADER] = stream as u8;
    data[HEADER + 1..].copy_from_slice(&(index as u32).to_le_bytes());
    data
}

fn length(n: usize) -> std::ops::Range<usize> {
    let start = HEADER - 12 + 4 * n;
    start..start + 4
}

fn encode(
    key: &RandomizedNonceKey,
    mut inputs: [File; 3],
    out: &mut File,
    release: Option<blake3::Hash>,
) -> Result<blake3::Hash> {
    let mut header = [0; HEADER];
    header[..5].copy_from_slice(MAGIC);
    header[5..21].copy_from_slice(&crate::net::token()?);
    if let Some(id) = release {
        header[21..53].copy_from_slice(id.as_bytes());
    }
    for (i, f) in inputs.iter().enumerate() {
        let len = f.metadata()?.len();
        ensure!(
            (1..=STREAMS[i].1).contains(&len),
            "invalid room component length"
        );
        header[length(i)].copy_from_slice(&(len as u32).to_le_bytes());
    }
    let mut hash = blake3::Hasher::new();
    hash.update(&header);
    out.write_all(&header)?;
    let mut block = Vec::with_capacity(BLOCK + TAG);
    for (i, f) in inputs.iter_mut().enumerate() {
        let len = u32::from_le_bytes(header[length(i)].try_into()?) as usize;
        for (j, start) in (0..len).step_by(BLOCK).enumerate() {
            process::check_interrupted()?;
            block.resize((len - start).min(BLOCK), 0);
            f.read_exact(&mut block)?;
            let nonce = key.seal_in_place_append_tag(Aad::from(aad(&header, i, j)), &mut block)?;
            out.write_all(nonce.as_ref())?;
            out.write_all(&block)?;
            hash.update(nonce.as_ref()).update(&block);
        }
        ensure!(
            f.metadata()?.len() == len as u64,
            "room changed during backup"
        );
    }
    out.sync_all()?;
    Ok(hash.finalize())
}

fn decode(
    key: &RandomizedNonceKey,
    mut input: File,
    stage: &Path,
    expected: blake3::Hash,
) -> Result<Option<blake3::Hash>> {
    let mut header = [0; HEADER];
    input.read_exact(&mut header)?;
    ensure!(
        &header[..5] == MAGIC,
        "not a Robio backup or unsupported version"
    );
    let mut hash = blake3::Hasher::new();
    hash.update(&header);
    let mut block = vec![0; NONCE_LEN + BLOCK + TAG];
    for (i, (name, max)) in STREAMS.iter().enumerate() {
        let len = u32::from_le_bytes(header[length(i)].try_into()?) as usize;
        ensure!((1..=*max).contains(&(len as u64)), "invalid archive length");
        let mut out = create(&stage.join(name))?;
        for (j, start) in (0..len).step_by(BLOCK).enumerate() {
            process::check_interrupted()?;
            let record = &mut block[..NONCE_LEN + (len - start).min(BLOCK) + TAG];
            input.read_exact(record).context("truncated backup")?;
            hash.update(record);
            let (nonce, sealed) = record.split_at_mut(NONCE_LEN);
            let bytes = key
                .open_in_place(
                    Nonce::try_assume_unique_for_key(nonce)?,
                    Aad::from(aad(&header, i, j)),
                    sealed,
                )
                .map_err(|_| {
                    anyhow::anyhow!("backup authentication failed. Check the key and archive")
                })?;
            out.write_all(bytes)?;
        }
        out.sync_all()?;
    }
    ensure!(
        input.read(&mut [0])? == 0,
        "unexpected trailing archive data"
    );
    ensure!(
        hash.finalize() == expected,
        "backup ID mismatch. Check the latest trusted receipt"
    );
    let id: [u8; 32] = header[21..53].try_into()?;
    Ok((id != [0; 32]).then(|| blake3::Hash::from_bytes(id)))
}

impl Options {
    fn key(&self, generate: bool) -> Result<(RandomizedNonceKey, PathBuf)> {
        let path = match &self.key_file {
            Some(path) => path.clone(),
            None if generate => release::private_home()?.join(KEY),
            None => release::home_path()?.join(KEY),
        };
        let mut bytes = [0; 37];
        if generate && self.key_file.is_none() && !path.try_exists()? {
            bytes[..5].copy_from_slice(KEY_MAGIC);
            getrandom::fill(&mut bytes[5..])
                .map_err(|_| anyhow::anyhow!("key generation failed"))?;
            let stage = release::Stage::create(&path)?;
            let tmp = stage.path().join(KEY);
            release::create(&tmp, &bytes, 0o600)?;
            release::exclusive_move(&tmp, &path)?;
            File::open(parent(&path))?.sync_all()?;
        }
        let mut input = private(&path, 37)
            .context("missing or unsafe backup key. Supply the original --key-file")?;
        input
            .read_exact(&mut bytes)
            .context("invalid backup key length")?;
        ensure!(&bytes[..5] == KEY_MAGIC, "invalid backup key format");
        let key = RandomizedNonceKey::new(&AES_256_GCM, &bytes[5..])?;
        Ok((key, path))
    }
    fn setup(&self) -> Result<PathBuf> {
        process::trap_signals()?;
        ensure!(
            self.project.to_str().is_some()
                && self.out.to_str().is_some()
                && self
                    .key_file
                    .as_deref()
                    .is_none_or(|p| p.to_str().is_some()),
            "use UTF-8 paths for backup and restore"
        );
        let root = onboard::discover(&self.project);
        let dest = parent(&self.out).canonicalize()?;
        ensure!(
            self.out.file_name().is_some() && !self.out.try_exists()? && !self.out.is_symlink(),
            "choose a new output path"
        );
        if root.join("robio-release.json").try_exists()? {
            ensure!(
                !dest.starts_with(root.canonicalize()?),
                "keep backups and restored rooms outside the signed release"
            );
        }
        Ok(root)
    }

    pub fn backup(&self, dir: &Path) -> Result<Value> {
        let root = self.setup()?;
        ensure!(
            !parent(&self.out)
                .canonicalize()?
                .starts_with(dir.canonicalize()?),
            "store the backup outside the room"
        );
        let state = State::read(dir)?.context("missing durable room")?;
        let release = release_id(&root)?;
        let (journal, report) = journal::audit_room(&root, &state)?;
        ensure!(
            release_id(&root)? == release,
            "release changed during audit"
        );
        let profile = private(&dir.join(state::PROFILE), STREAMS[0].1)?;
        let guard = private(&dir.join(state::CHECKPOINT), STREAMS[1].1)?;
        if self.key_file.is_none() && self.out.file_name().is_some_and(|n| n == KEY) {
            anyhow::bail!("choose a backup filename distinct from the backup key");
        }
        let (key, path) = self.key(true)?;
        let stage = release::Stage::create(&self.out)?;
        let temp = stage.path().join("room.rbb");
        let mut out = create(&temp)?;
        let id = encode(
            &key,
            [profile, guard, journal.try_clone()?],
            &mut out,
            release,
        )?;
        let bytes = out.metadata()?.len();
        process::check_interrupted()?;
        release::exclusive_move(&temp, &self.out)?;
        File::open(parent(&self.out))?.sync_all()?;
        let destination = format!("{}.restored", self.out.display());
        let mut next = vec![
            json!("robio"),
            json!("restore"),
            json!(self.out),
            json!("--project"),
            json!(self.project),
            json!("--backup-id"),
            json!(id.to_hex().as_str()),
            json!("--out"),
            json!(destination),
        ];
        if self.key_file.is_some() {
            next.extend([json!("--key-file"), json!(path)]);
        }
        next.push(json!("--json"));
        Ok(
            json!({"ok":true,"restoreNext":next,"file":self.out,"bytes":bytes,"backupId":id.to_hex().as_str(),
            "keyFile":path,"releaseId":release.map(|v|v.to_hex().to_string()),"replay":report,
            "uploaded":false,"warning":"Protect the key separately. Keep the latest backup ID in a trusted record. Restoring an old room can revive revoked credentials."}),
        )
    }

    pub fn restore(&self, file: &Path, id: &str) -> Result<Value> {
        let root = self.setup()?;
        let expected = blake3::Hash::from_hex(id)
            .context("use the 64 hex digits from the trusted backup receipt")?;
        let (key, _) = self.key(false)?;
        let input = private(file, journal::MAX_BYTES + (1 << 20))?;
        let stage = release::Stage::create(&self.out)?;
        let release = decode(&key, input, stage.path(), expected)?;
        ensure!(
            release_id(&root)? == release,
            "restore requires the original signed release or matching development project"
        );
        let state = State::read(stage.path())?.context("missing restored identity")?;
        let (_journal, report) = journal::audit_room(&root, &state)?;
        ensure!(
            release_id(&root)? == release,
            "release changed during audit"
        );
        ensure!(
            stage.path().read_dir()?.count() == STREAMS.len(),
            "unexpected files in restored room"
        );
        process::check_interrupted()?;
        File::open(stage.path())?.sync_all()?;
        stage.finish(&self.out)?;
        File::open(parent(&self.out))?.sync_all()?;
        Ok(
            json!({"ok":true,"directory":self.out,"backupId":expected.to_hex().as_str(),
            "releaseId":release.map(|v|v.to_hex().to_string()),"replay":report,
            "port":state.profile.port,"bind":state.profile.ip,"authority":state.profile.authority,"externalCertificate":state.profile.certificate.is_none(),
            "started":false,"warning":"Keep the original room offline. Use this copy only if the backup includes every access change."}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn authenticate_every_block_and_its_position() -> Result<()> {
        let root = release::Stage::create(
            &std::env::temp_dir().join(format!("robio-block-test-{}", std::process::id())),
        )?;
        let base = root.path();
        let key = RandomizedNonceKey::new(&AES_256_GCM, &[92; 32])?;
        let data = [
            vec![1; BLOCK],
            vec![2],
            (0..BLOCK * 2 + 11).map(|n| (n % 251) as u8).collect(),
        ];
        for ((name, _), bytes) in STREAMS.iter().zip(&data) {
            create(&base.join(name))?.write_all(bytes)?;
        }
        let archive = base.join("test.rbb");
        let [a, b, c] = STREAMS.map(|(name, limit)| private(&base.join(name), limit));
        let id = encode(&key, [a?, b?, c?], &mut create(&archive)?, None)?;
        let staging = release::Stage::create(&base.join("restored"))?;
        assert_eq!(
            decode(&key, File::open(&archive)?, staging.path(), id)?,
            None
        );
        for ((name, _), bytes) in STREAMS.iter().zip(&data) {
            assert_eq!(&fs::read(staging.path().join(name))?, bytes);
        }
        let mut changed = fs::read(&archive)?;
        let overhead = NONCE_LEN + TAG;
        let journal = HEADER + BLOCK + 1 + 2 * overhead;
        let size = BLOCK + overhead;
        changed[journal..journal + size * 2].rotate_left(size);
        fs::write(&archive, &changed)?;
        let staging = release::Stage::create(&base.join("changed"))?;
        let err = decode(
            &key,
            File::open(&archive)?,
            staging.path(),
            blake3::hash(&changed),
        )
        .unwrap_err();
        assert!(err.to_string().contains("authentication failed"));
        Ok(())
    }
}
