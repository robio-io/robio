// SPDX-License-Identifier: MPL-2.0
//! Private compiler cache for a single trusted, dependency-free game.rs.
//! No shell, Cargo, build scripts, rustup, PATH lookup or global installation.
use super::*;
use aws_lc_rs::digest::{Context as Digest, SHA256};
use std::{
    env::consts::{ARCH, OS},
    io::Seek,
    os::unix::fs::PermissionsExt,
    process::Command,
    time::Duration,
};

// SHA-256 from the same version's Rust distribution channel manifest.
const VERSION: &str = "1.100.1";
const DIST: &str = "https://static.rust-lang.org/dist/2026-11-27";
const TARGET: &str = "wasm32-unknown-unknown";
const STD: &str = "d32ec64a90451a011a30f179c44b50e3e32b5e250ae847b1f84b4c6a5d3cd759";

fn compiler() -> Result<PathBuf> {
    let (host, checksum) = match (ARCH, OS) {
        ("aarch64", "macos") => (
            "aarch64-apple-darwin",
            "587b18cf659f0e559485c4cf37eae773bba70b416b6cb9d5a5ce54dcd128fd20",
        ),
        ("x86_64", "macos") => (
            "x86_64-apple-darwin",
            "22deb5e9172f6760d08f13ecb38e845dd37a4aaaccb4818c22b5a2ea795609d0",
        ),
        ("aarch64", "linux") => (
            "aarch64-unknown-linux-gnu",
            "c7d99abaedc213b0d0f2671d1fab706547e54f88f1682d62d777f2cca80fd751",
        ),
        ("x86_64", "linux") => (
            "x86_64-unknown-linux-gnu",
            "11c38d8d8e935a7ad871227d51053eb7f8d0a9e3c998b6f500d7ad35eb4120d9",
        ),
        _ => anyhow::bail!("unsupported host for the managed WASM compiler"),
    };
    let dir = release::private_home()?.join(format!("wasm-rust-{VERSION}-{host}"));
    if !dir.try_exists()? {
        let stage = release::Stage::create(&dir)?;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(crate::deploy::native_tls()?)
            .https_only(true)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(300)))
            .build()
            .into();
        for (component, target, hash) in [("rustc", host, checksum), ("rust-std", TARGET, STD)] {
            let name = format!("{component}-{VERSION}-{target}");
            eprintln!("Downloading and verifying {name} for local builds (one-time)");
            let mut resp = agent.get(format!("{DIST}/{name}.tar.gz")).call()?;
            let archive = stage.path().join("download");
            let mut file = fs::File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&archive)?;
            let mut digest = Digest::new(&SHA256);
            let mut reader = resp.body_mut().with_config().limit(256 << 20).reader();
            let mut buf = [0; 65536];
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                digest.update(&buf[..n]);
                file.write_all(&buf[..n])?;
            }
            ensure!(
                data_encoding::HEXLOWER.encode(digest.finish().as_ref()) == hash,
                "bad checksum for {name}"
            );
            file.rewind()?;
            let prefix = Path::new(&name).join(if component == "rustc" {
                "rustc".into()
            } else {
                format!("rust-std-{TARGET}")
            });
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
            for item in tar.entries()? {
                let mut item = item?;
                let path = item.path()?.into_owned();
                let Ok(relative) = path.strip_prefix(&prefix) else {
                    continue;
                };
                if !(relative.starts_with("lib") || relative.starts_with("bin")) {
                    continue;
                }
                ensure!(
                    relative
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_))),
                    "invalid archive path"
                );
                let dest = stage.path().join(relative);
                fs::create_dir_all(dest.parent().unwrap())?;
                item.unpack(dest)?;
            }
            fs::remove_file(archive)?;
        }
        ensure!(
            stage.path().join("bin/rustc").is_file()
                && stage
                    .path()
                    .join(format!("lib/rustlib/{TARGET}/lib"))
                    .is_dir(),
            "incomplete compiler"
        );
        stage.finish(&dir)?;
    }
    release::private_directory(&dir)?;
    Ok(dir)
}

// A valid WASM custom section. Refuse to silently play a stale module after edits.
pub(super) fn stamp(source: &[u8]) -> Vec<u8> {
    let mut section = b"\x00\x29\x08robio.rs".to_vec();
    section.extend(blake3::hash(source).as_bytes());
    section
}

pub(super) fn contract_stamp(contract: &project::Contract, fill: bool) -> Vec<u8> {
    let mut section = b"\x00\x1a\x08robio.v2".to_vec();
    section.extend(contract.id);
    section.push(fill.into());
    section
}

pub(super) fn compile(root: &Path) -> Result<Value> {
    let p = project::manifest(root)?;
    ensure!(
        p.command[0] == "robio:wasm",
        "expected a Robio WASM project"
    );
    let source = project::read_bounded(&root.join("game.rs"), 1 << 20)?;
    let stage = release::Stage::create(&root.join(".robio-compile"))?;
    let dir = compiler().context(
        "preparing the managed compiler. First build needs access to static.rust-lang.org",
    )?;
    fs::write(stage.path().join("game.rs"), &source)?;
    let fill = p.command.iter().any(|a| a == "--fill");
    if p.wasm_abi == 2 {
        let mut api = crate::layout::generate::rust(&p)?;
        api.push_str(include_str!("guest.rs"));
        if !fill {
            api.push_str("\nfn strategy(_: u32, _: usize) -> Option<Input> { None }\n");
        } else {
            api.push_str("\nuse crate::bot as strategy;\n");
        }
        fs::write(stage.path().join("robio.rs"), api)?;
    }
    let result = Command::new(dir.join("bin/rustc"))
        .current_dir(stage.path())
        .env_clear()
        .env("PATH", dir.join("bin"))
        .args([
            "--edition=2024",
            "--crate-type=cdylib",
            "--target",
            TARGET,
            "-Copt-level=3",
            "-Cpanic=abort",
            "-Cstrip=symbols",
            "-Clink-arg=-zstack-size=131072",
            "--sysroot",
        ])
        .arg(&dir)
        .args(["game.rs", "-o", "game.wasm"])
        .status()?;
    ensure!(result.success(), "game.rs did not compile");
    let out = stage.path().join("game.wasm");
    let mut file = fs::OpenOptions::new().append(true).open(&out)?;
    file.write_all(&stamp(&source))?;
    let contract = (p.wasm_abi == 2).then(|| p.contract());
    if let Some(id) = &contract {
        file.write_all(&contract_stamp(id, fill))?;
    }
    drop(file);
    let bytes = project::read_bounded(&out, MAX_MODULE)?;
    let mut guest = runtime::Guest::new(&bytes, contract)?;
    guest.init(p.seats, p.tick_hz, fill)?;
    let current = project::manifest(root)?;
    ensure!(
        current.contract() == p.contract()
            && current.command == p.command
            && project::read_bounded(&root.join("game.rs"), 1 << 20)? == source,
        "project changed during wasm-build"
    );
    // rustc emits an executable. This module is data read by Robio, and
    // Cloud reconstructs uploaded files without executable permissions.
    fs::set_permissions(&out, fs::Permissions::from_mode(0o600))?;
    fs::rename(out, root.join("game.wasm"))?;
    Ok(
        json!({"ok":true,"target":TARGET,"compiler":VERSION,"bytes":bytes.len(),"module":root.join("game.wasm")}),
    )
}
