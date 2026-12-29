// SPDX-License-Identifier: MPL-2.0
//! Developer identity is local to this machine. Only explicitly selected
//! game files, a public key and a detached manifest signature leave it.
use crate::{live, project};
use anyhow::{Context, Result, ensure};
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{self, Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

const RECEIPT: &str = "robio-release.json";
const DEFAULT_FILES: [&str; 5] = [
    "robio.json",
    "game.py",
    "client.html",
    "scenario.json",
    "ROBIO-EXAMPLES-LICENSE.txt",
];
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_FILES: usize = 512;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    version: u8,
    email: Option<String>,
    private_der: Vec<u8>,
}
pub(crate) fn private_directory(path: &Path) -> Result<()> {
    if !path.try_exists()? {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(path)?;
    }
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
        "use an owner-only ROBIO_HOME directory"
    );
    Ok(())
}
pub(crate) fn create(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(mode)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}
pub(crate) fn home_path() -> Result<PathBuf> {
    let home = env::var_os("ROBIO_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".robio")))
        .context("set ROBIO_HOME")?;
    ensure!(home.is_absolute(), "ROBIO_HOME must be absolute");
    Ok(home)
}
pub(crate) fn private_home() -> Result<PathBuf> {
    let home = home_path()?;
    private_directory(&home)?;
    Ok(home)
}
fn identity(email: Option<&str>) -> Result<(Ed25519KeyPair, bool, bool)> {
    if let Some(email) = email {
        let (user, domain) = email.split_once('@').context("expected an email address")?;
        ensure!(
            !user.is_empty()
                && !domain.is_empty()
                && email.len() <= 254
                && !domain.contains('@')
                && !email.chars().any(|c| c.is_control() || c.is_whitespace()),
            "invalid email address"
        );
    }
    let home = private_home()?;
    let path = home.join("identity.json");
    let created = !path.try_exists()?;
    if created {
        let der = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| anyhow::anyhow!("generating local signing key"))?;
        let profile = Profile {
            version: 1,
            email: email.map(str::to_owned),
            private_der: der.as_ref().to_vec(),
        };
        create(&path, &serde_json::to_vec(&profile)?, 0o600)?;
    }
    let profile: Profile = serde_json::from_slice(&project::read_private(&path, 4096)?)?;
    ensure!(profile.version == 1, "unknown identity format");
    ensure!(
        email.is_none() || profile.email.as_deref() == email,
        "existing local identity has a different email. Choose a separate ROBIO_HOME"
    );
    let signer = Ed25519KeyPair::from_pkcs8(&profile.private_der)
        .map_err(|_| anyhow::anyhow!("invalid signing key"))?;
    Ok((signer, created, profile.email.is_some()))
}
fn fingerprint(public: &[u8]) -> String {
    blake3::hash(public).to_hex().to_string()
}
pub fn setup(email: Option<&str>) -> Result<Value> {
    let (signer, created, has_email) = identity(email)?;
    Ok(
        json!({"ok":true,"created":created,"developerId":fingerprint(signer.public_key().as_ref()),"emailConfigured":has_email,
        "scope":"local","emailVerified":false,"remoteAccountCreated":false,"next":["robio","doctor","--json"]}),
    )
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Release {
    format: u8,
    runtime: String,
    public_key: [u8; 32],
    files: BTreeMap<String, Entry>,
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Entry {
    size: usize,
    digest: String,
    executable: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    release: Release,
    signature: Vec<u8>,
}

pub(crate) fn valid(name: &str) -> Result<()> {
    ensure!(
        name.len() <= 240 && name != RECEIPT && name.split('/').count() <= 12,
        "invalid package path"
    );
    for part in name.split('/') {
        let lower = part.to_ascii_lowercase();
        ensure!(
            !part.is_empty()
                && !part.starts_with('.')
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                && !matches!(
                    lower.as_str(),
                    "identity.json"
                        | "player-identity.json"
                        | "credentials.json"
                        | "id_rsa"
                        | "id_ed25519"
                )
                && ![
                    ".pem",
                    ".key",
                    ".p12",
                    ".rbj",
                    ".rbb",
                    ".trace",
                    ".env",
                    ".invites.json",
                    ".robio-invites.json",
                    ".robio-private.json",
                    ".robio-private.bin",
                    ".robio-seat.json"
                ]
                .iter()
                .any(|s| lower.ends_with(s)),
            "excluded or invalid package path {name}"
        );
    }
    Ok(())
}
fn selected(root: &Path, include: &[String], assets: &[String]) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for name in DEFAULT_FILES {
        if root.join(name).try_exists()? {
            names.insert(name.to_owned());
        }
    }
    names.extend(include.iter().chain(assets).cloned());
    ensure!(
        names.len() <= MAX_FILES,
        "at most {MAX_FILES} package files"
    );
    ensure!(names.contains("robio.json"), "missing project manifest");
    Ok(names)
}
// Avoid shipping links pasted into comments, capture files or asset data.
// Match the actual hex capability, not protocol documentation or client code.
fn contains_invitation(data: &[u8]) -> bool {
    data.split(|b| *b == b'#').skip(1).any(|part| {
        let key = part
            .strip_prefix(b"join:")
            .or_else(|| part.strip_prefix(b"drop-in="))
            .or_else(|| {
                let port = &part[..part.len().min(6)];
                let i = port.iter().position(|b| *b == b':')?;
                if i == 0 || !port[..i].iter().all(u8::is_ascii_digit) {
                    return None;
                }
                Some(&part[i + 1..])
            });
        key.is_some_and(|b| b.len() >= 32 && b[..32].iter().all(u8::is_ascii_hexdigit))
    })
}
pub(crate) fn check_credentials(name: &str, data: &[u8]) -> Result<()> {
    ensure!(
        !data.starts_with(b"RBBK")
            && !data.starts_with(b"RBBA")
            && !data.starts_with(b"RBJL")
            && !data.starts_with(b"RBGC\x01")
            && !data.starts_with(b"RBRL\x01")
            && !data.starts_with(b"RBDI\x01")
            && !contains_invitation(data)
            && !data.windows(7).any(|w| w == b"robio1_")
            && !data.windows(11).any(|bytes| bytes == b"PRIVATE KEY")
            && !data.windows(13).any(|bytes| bytes == b"\"private_der\"")
            && !data.windows(16).any(|bytes| bytes == b"\"certificatePem\"")
            && !data.windows(9).any(|bytes| bytes == b"\"roomKey\"")
            && !data.windows(10).any(|bytes| bytes == b"\"adminKey\""),
        "possible credentials in {name}"
    );
    Ok(())
}

pub(crate) fn checkpoint_digest(root: &Path, names: &[String]) -> Result<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    let mut total = 0;
    for name in names {
        let (entry, _) = read_entry(root, name, &mut total)
            .with_context(|| format!("checkpoint file {name}"))?;
        serde_json::to_writer(&mut hash, &(name, entry))?;
    }
    Ok(hash.finalize())
}

fn read_entry(root: &Path, name: &str, total: &mut usize) -> Result<(Entry, Vec<u8>)> {
    valid(name)?;
    let mut path = root.to_owned();
    for part in name.split('/') {
        path.push(part);
        ensure!(
            !path.symlink_metadata()?.is_symlink(),
            "package symlinks are forbidden"
        );
    }
    let data = project::read_bounded(&path, MAX_BYTES - *total)?;
    check_credentials(name, &data)?;
    *total += data.len();
    let entry = Entry {
        size: data.len(),
        digest: blake3::hash(&data).to_hex().to_string(),
        executable: path.metadata()?.permissions().mode() & 0o111 != 0,
    };
    Ok((entry, data))
}

// Copy only declared inputs into an empty directory. Use the same path,
// size and credential checks as a signed export, including for development.
pub(crate) fn copy_worker_files(root: &Path, out: &Path, files: &BTreeSet<String>) -> Result<()> {
    let mut total = 0;
    for name in files {
        let (entry, bytes) = read_entry(root, name, &mut total)
            .with_context(|| format!("isolated worker file {name}"))?;
        ensure!(
            std::os::unix::fs::MetadataExt::nlink(&root.join(name).symlink_metadata()?) == 1,
            "worker files must have a single link"
        );
        let dest = out.join(name);
        fs::create_dir_all(dest.parent().context("missing worker directory")?)?;
        create(&dest, &bytes, if entry.executable { 0o500 } else { 0o400 })?;
    }
    Ok(())
}

pub(crate) fn server_source(
    root: &Path,
    out: &Path,
    include: &[String],
    assets: &[String],
) -> Result<()> {
    ensure!(
        !include
            .iter()
            .any(|s| s == "client.html" || s == "robio.json" || assets.contains(s)),
        "keep client and server dependencies separate"
    );
    let mut names = selected(root, include, &[])?;
    names.remove("client.html");
    names.remove("robio.json");
    let mut raw: Value = serde_json::from_slice(&read_entry(root, "robio.json", &mut 0)?.1)?;
    #[cfg(feature = "wasm")]
    if raw["command"][0] == "robio:wasm" {
        names.remove("game.py");
        names.insert("game.wasm".into());
    }
    copy_worker_files(root, out, &names)?;
    #[cfg(feature = "wasm")]
    if raw["command"][0] == "robio:wasm" {
        // Old prototype projects may still have the execute bit from rustc.
        // Normalize the staging copy before signing, never the developer file.
        fs::set_permissions(out.join("game.wasm"), fs::Permissions::from_mode(0o400))?;
    }
    raw.as_object_mut()
        .context("invalid game manifest")?
        .remove("assets");
    create(&out.join("robio.json"), &serde_json::to_vec(&raw)?, 0o600)
}

pub(crate) fn scan(root: &Path) -> Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    let mut stack = vec![root.to_owned()];
    let mut count = 0;
    while let Some(dir) = stack.pop() {
        for e in fs::read_dir(&dir)? {
            let e = e?;
            count += 1;
            ensure!(count <= MAX_FILES * 12 + 1, "too many entries");
            let path = e.path();
            let name = path
                .strip_prefix(root)?
                .to_str()
                .context("invalid filename")?;
            let kind = e.file_type()?;
            if name == RECEIPT && kind.is_file() {
                continue;
            }
            valid(name)?;
            if kind.is_dir() {
                stack.push(path);
            } else {
                ensure!(kind.is_file(), "unexpected package entry");
                found.insert(name.to_owned());
            }
        }
    }
    Ok(found)
}

// Build beside the destination, on the same filesystem. No incomplete project
// appears at the requested path, even when a scenario fails or a second writer races.
pub(crate) struct Stage(Option<PathBuf>);
impl Stage {
    pub(crate) fn path(&self) -> &Path {
        self.0.as_deref().unwrap()
    }
    pub(crate) fn create(destination: &Path) -> Result<Self> {
        ensure!(
            destination.file_name().is_some() && !destination.try_exists()?,
            "choose a new output directory"
        );
        let path = destination.with_file_name(format!(
            ".robio-build-{}",
            blake3::hash(&crate::net::token()?).to_hex()
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .context("creating private staging directory")?;
        Ok(Self(Some(path)))
    }
    pub(crate) fn finish(mut self, destination: &Path) -> Result<()> {
        exclusive_move(self.0.as_ref().unwrap(), destination)
            .context("installing output at a new path")?;
        self.0 = None;
        Ok(())
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn exclusive_move(source: &Path, destination: &Path) -> Result<()> {
    use nix::libc;
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let src = CString::new(source.as_os_str().as_bytes())?;
    let dst = CString::new(destination.as_os_str().as_bytes())?;
    // SAFETY: both paths are live NUL-terminated strings throughout the call.
    // Ask the kernel to refuse even an empty directory created by another writer.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(src.as_ptr(), dst.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            src.as_ptr(),
            libc::AT_FDCWD,
            dst.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn exclusive_move(_: &Path, _: &Path) -> Result<()> {
    anyhow::bail!("exclusive release installation requires macOS or Linux")
}

pub fn publish(root: &Path, out: Option<&Path>, include: &[String]) -> Result<Value> {
    export(root, out, include, false)
}

pub(crate) fn export(
    root: &Path,
    out: Option<&Path>,
    include: &[String],
    disposable: bool,
) -> Result<Value> {
    let p = project::load(root)?;
    crate::assets::Client::load(root, &p)?;
    let raw: Value =
        serde_json::from_slice(&project::read_bounded(&root.join("robio.json"), 16384)?)?;
    let command = raw["command"][0].as_str().context("invalid executable")?;
    let names = selected(root, include, &p.assets)?;
    #[cfg(feature = "wasm")]
    let names = if command == "robio:wasm" {
        let mut names = names;
        names.insert("game.wasm".to_owned());
        names
    } else {
        names
    };
    for name in &p.worker_files {
        ensure!(
            names.contains(name),
            "worker file {name} missing. Review it and use --include"
        );
    }
    if let Some(config) = &p.checkpoint {
        for name in &config.files {
            ensure!(
                names.contains(name),
                "checkpoint dependency {name} missing. Review it and use --include"
            );
        }
    }
    ensure!(
        !Path::new(command).is_absolute(),
        "use a portable command or include a local executable"
    );
    if command.contains('/') {
        ensure!(
            names.contains(command.strip_prefix("./").unwrap_or(command)),
            "missing executable. Include it with --include"
        );
    }
    let mut total = 0;
    let mut files = BTreeMap::new();
    let mut payload = Vec::new();
    for name in &names {
        let (entry, bytes) = read_entry(root, name, &mut total)?;
        files.insert(name.clone(), entry);
        if out.is_some() {
            payload.push((name, bytes));
        }
    }
    let Some(out) = out else {
        let mut next = vec![
            json!("robio"),
            json!("publish"),
            json!(root),
            json!("--out"),
            json!("release"),
            json!("--json"),
        ];
        for name in include {
            next.extend([json!("--include"), json!(name)]);
        }
        return Ok(
            json!({"ok":true,"dryRun":true,"workerIsolation":p.isolated(),"contractId":p.contract().hex(),"requireContract":p.require_contract,"uploaded":false,"billed":false,"files":files,
            "bytes":total,"seats":p.seats,"tickHz":p.tick_hz,"protocol":p.protocol,"scenarioIncluded":names.contains("scenario.json"),
            "next":next}),
        );
    };
    let destination = out;
    let stage = Stage::create(destination)?;
    let out = stage.path();
    for (name, bytes) in payload {
        let path = out.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        create(
            &path,
            &bytes,
            if files[name].executable { 0o700 } else { 0o600 },
        )?;
    }
    project::check(out)?;
    let conformance = crate::conformance::run(out, None)?;
    let mut checkpoint_test = None;
    let mut scenario_hash = None;
    let scenario = if names.contains("scenario.json") {
        let result = live::scenario(out, Path::new("scenario.json"), false, true, None)?;
        ensure!(
            result["ok"] == true,
            "release scenario failed at tick {} for seat {}",
            result["tick"],
            result["seat"]
        );
        checkpoint_test = result.get("checkpoint").cloned();
        scenario_hash = result.get("viewHash").cloned();
        Some(result["checks"].clone())
    } else {
        None
    };
    ensure!(scan(out)? == names, "unexpected files after release test");
    let mut size = 0;
    for (name, expected) in &files {
        ensure!(
            read_entry(out, name, &mut size)?.0 == *expected,
            "release test modified {name}"
        );
    }
    let signer = if disposable {
        let der = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| anyhow::anyhow!("generating temporary signing key"))?;
        Ed25519KeyPair::from_pkcs8(der.as_ref())
            .map_err(|_| anyhow::anyhow!("loading temporary signing key"))?
    } else {
        identity(None)?.0
    };
    let release = Release {
        format: 1,
        runtime: env!("CARGO_PKG_VERSION").to_owned(),
        public_key: signer.public_key().as_ref().try_into()?,
        files,
    };
    let manifest = serde_json::to_vec(&release)?;
    let release_id = blake3::hash(&manifest).to_hex().to_string();
    let signature = signer.sign(&manifest).as_ref().to_vec();
    let developer = fingerprint(&release.public_key);
    create(
        &out.join(RECEIPT),
        &serde_json::to_vec_pretty(&Receipt { release, signature })?,
        0o600,
    )?;
    let validation = if !disposable && out.join("client.html").is_file() {
        crate::validation::signed(
            out,
            crate::validation::Clients::Browser(None),
            None,
            &developer,
            &release_id,
            None,
        )?
    } else {
        Value::Null
    };
    stage.finish(destination)?;
    let out = destination;
    Ok(
        json!({"ok":true,"releaseId":release_id,"dryRun":false,"workerIsolation":p.isolated(),"contractId":p.contract().hex(),"requireContract":p.require_contract,"target":"self-host","uploaded":false,"billed":false,
        "directory":out,"bytes":total,"files":names,"scenarioChecks":scenario,"checkpointTest":checkpoint_test,"scenarioViewHash":scenario_hash,"conformance":conformance,"verified":validation["verified"] == true,"validation":validation,
        "developerId":developer,"next":["robio","verify",out,"--developer",developer,"--release-id",release_id,"--json"]}),
    )
}

pub fn verify(root: &Path, pin: Option<&str>, expected_id: Option<&str>) -> Result<Value> {
    let path = root.join(RECEIPT);
    ensure!(path.symlink_metadata()?.is_file(), "invalid receipt file");
    let receipt: Receipt = serde_json::from_slice(&project::read_bounded(&path, 512 * 1024)?)?;
    let r = &receipt.release;
    ensure!(
        r.format == 1 && r.files.len() <= MAX_FILES && r.files.contains_key("robio.json"),
        "invalid release"
    );
    let developer = fingerprint(&r.public_key);
    ensure!(
        pin.is_none_or(|p| p == developer),
        "signing identity mismatch"
    );
    let manifest = serde_json::to_vec(r)?;
    let release_id = blake3::hash(&manifest).to_hex().to_string();
    ensure!(
        expected_id.is_none_or(|i| i == release_id),
        "release ID mismatch"
    );
    signature::UnparsedPublicKey::new(&signature::ED25519, r.public_key)
        .verify(&manifest, &receipt.signature)
        .map_err(|_| anyhow::anyhow!("signature verification failed"))?;
    ensure!(
        scan(root)? == r.files.keys().cloned().collect::<BTreeSet<_>>(),
        "unexpected or missing release files"
    );
    let mut total = 0;
    for (name, expected) in &r.files {
        ensure!(
            read_entry(root, name, &mut total)?.0 == *expected,
            "file integrity failure for {name}"
        );
    }
    let p = crate::project::manifest(root)?;
    Ok(
        json!({"ok":true,"contractId":p.contract().hex(),"requireContract":p.require_contract,"developerId":developer,"releaseId":release_id,"releasePinned":expected_id.is_some(),"signerPinned":pin.is_some(),"files":r.files.len(),
        "bytes":total,"runtime":r.runtime,"executedProject":false,"next":["robio","host",root,"--developer",developer,"--release-id",release_id]}),
    )
}
