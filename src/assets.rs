// SPDX-License-Identifier: MPL-2.0
//! Snapshot the public client before launching game code. HTTP requests only
//! index this immutable set, never the filesystem.
use crate::release;
use anyhow::{Context, Result, ensure};
use nix::{
    fcntl::{OFlag, openat},
    sys::stat::Mode,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};
use tungstenite::Bytes;

pub const HTML_LIMIT: usize = 2 << 20;
pub(crate) const FILE_LIMIT: usize = 8 << 20;
pub(crate) const TOTAL_LIMIT: usize = 32 << 20;
const INDEX_LIMIT: usize = 64 << 10;
pub const PACK_LIMIT: usize = 4 + INDEX_LIMIT + HTML_LIMIT + TOTAL_LIMIT;
pub const PACK_TYPE: &str = "application/vnd.robio.client.v1";
const PAGE: &str = "client.html";

fn media_type(path: &str) -> Option<&'static str> {
    Some(match path.rsplit_once('.')?.1 {
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "wasm" => "application/wasm",
        "json" => "application/json",
        "bin" => "application/octet-stream",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "png" => "image/png",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "ogg" => "audio/ogg",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        _ => return None,
    })
}

pub fn validate(paths: &[String]) -> Result<()> {
    ensure!(paths.len() <= 128, "at most 128 public assets");
    let mut seen = BTreeSet::new();
    for name in paths {
        release::valid(name)?;
        ensure!(
            !matches!(
                name.rsplit('/')
                    .next()
                    .unwrap()
                    .to_ascii_lowercase()
                    .as_str(),
                "robio.json" | "robio-release.json" | "scenario.json"
            ),
            "private project metadata cannot be a public asset"
        );
        ensure!(
            name.starts_with("assets/") && media_type(name).is_some(),
            "expected a supported public file under assets/ with lowercase extension: {name}"
        );
        ensure!(
            seen.insert(name.to_ascii_lowercase()),
            "duplicate asset {name}"
        );
    }
    Ok(())
}

// Resolve every component relative to an already open directory. Never
// follow a symlink, including if the path is replaced during startup.
fn read_file(root: &File, name: &str, limit: usize) -> Result<Bytes> {
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK;
    let mut dir = None;
    let mut parts = name.split('/').peekable();
    while let Some(part) = parts.next() {
        let parent = dir.as_ref().unwrap_or(root);
        if parts.peek().is_some() {
            dir = Some(File::from(openat(
                parent,
                part,
                flags | OFlag::O_DIRECTORY,
                Mode::empty(),
            )?));
            continue;
        }
        let file = File::from(openat(parent, part, flags, Mode::empty())?);
        let stat = file.metadata()?;
        ensure!(
            stat.is_file() && stat.nlink() == 1 && stat.len() <= limit as u64,
            "expected a regular file with a single link of at most {limit} bytes"
        );
        let mut bytes = Vec::with_capacity(stat.len() as usize);
        file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= limit, "public file exceeds {limit} bytes");
        release::check_credentials(name, &bytes)?;
        return Ok(bytes.into());
    }
    anyhow::bail!("missing asset name")
}

// This diagnostic only recognizes our generated marker. The actual check
// happens at admission, including for arbitrary native or minified clients.
fn check_marker(name: &str, bytes: &[u8], expected: &str, finish: bool) -> Result<()> {
    let Ok(source) = std::str::from_utf8(bytes) else {
        return Ok(());
    };
    let mut bound = false;
    for line in source.lines() {
        if let Some(id) = line
            .trim()
            .strip_prefix("const robioContractId = \"")
            .and_then(|s| s.strip_suffix("\" // robio:contract"))
        {
            bound = true;
            ensure!(
                id == expected,
                "stale client contract in {name}. Review both payload layouts and rules before updating robioContractId to {expected}"
            );
        }
    }
    if bound && finish {
        ensure!(
            source
                .lines()
                .any(|line| line.trim() == "const robioFlags = 15 // robio:flags"),
            "stale client in {name}. Use robio transport to regenerate the browser transport for finishWhen"
        );
    }
    Ok(())
}

#[derive(Clone)]
pub struct Client {
    pub html: Bytes,
    files: BTreeMap<String, Bytes>,
    index: Vec<u8>,
    pack_size: usize,
    wasm: bool,
}

impl Client {
    pub fn load(root: &Path, project: &crate::project::Project) -> Result<Option<Self>> {
        let paths = &project.assets;
        validate(paths)?;
        match root.join(PAGE).symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                ensure!(paths.is_empty(), "public assets require client.html");
                return Ok(None);
            }
            result => {
                result?;
            }
        }
        let dir = File::open(root)?;
        let html = read_file(&dir, PAGE, HTML_LIMIT).context("reading client.html")?;
        let mut files = BTreeMap::new();
        let mut remaining = TOTAL_LIMIT;
        for path in paths {
            let bytes = read_file(&dir, path, FILE_LIMIT.min(remaining))
                .with_context(|| format!("reading {path}"))?;
            remaining -= bytes.len();
            files.insert(path.clone(), bytes);
        }
        let expected = project.contract().hex();
        check_marker(PAGE, &html, &expected, project.layout.finish.is_some())?;
        for (name, bytes) in &files {
            if name.ends_with(".js") || name.ends_with(".mjs") {
                check_marker(name, bytes, &expected, project.layout.finish.is_some())?;
            }
        }
        Ok(Some(Self::new(html, files)?))
    }
    fn browser_sources(&self) -> impl Iterator<Item = (&str, &str)> {
        std::iter::once((PAGE, &self.html))
            .chain(
                self.files
                    .iter()
                    .filter(|(name, _)| name.ends_with(".js") || name.ends_with(".mjs"))
                    .map(|(name, bytes)| (name.as_str(), bytes)),
            )
            .filter_map(|(name, bytes)| std::str::from_utf8(bytes).ok().map(|s| (name, s)))
    }
    /// Add the invitation only to the host's private loopback page. Rebuild
    /// the asset index so its length cannot disagree with the served HTML.
    pub(crate) fn with_lan_invite(&self, url: &str) -> Result<Self> {
        let mut html = self.html.to_vec();
        let script = format!(
            "\n<script>\n(()=>{{const lanInvite = {};\n{}\n{}\n}})();\n</script>\n",
            serde_json::to_string(url)?,
            include_str!("../examples/qr.js"),
            include_str!("../examples/share.js")
        );
        html.extend_from_slice(script.as_bytes());
        Self::new(html.into(), self.files.clone())
    }
    pub(crate) fn supports_checked_join(&self) -> bool {
        self.browser_sources().any(|(_, s)| {
            s.contains("// robio:lan-v1")
                || (s.contains("// robio:contract")
                    && s.contains("history.state")
                    && s.contains("joinAttempt"))
        })
    }
    pub fn supports_dev_seats(&self) -> bool {
        self.browser_sources()
            .any(|(_, s)| s.contains("// robio:dev-seats-v1"))
    }
    /// Detect an older bundled transport. Custom clients can implement the
    /// protocol themselves and need no generated markers.
    pub fn check_browser_group(&self) -> Result<()> {
        for (name, text) in self.browser_sources() {
            ensure!(
                !text
                    .contains("// WebSocket transport. No package imports or engine dependencies.")
                    || text.contains("// robio:drop-in-v1"),
                "older browser transport in {name}. Run robio transport PROJECT --out new-transport.js and update the transport in your client before sharing a browser group link"
            );
        }
        Ok(())
    }
    fn new(html: Bytes, files: BTreeMap<String, Bytes>) -> Result<Self> {
        let entries: Vec<_> = files.iter().map(|(name, b)| (name, b.len())).collect();
        let index = serde_json::to_vec(&(html.len(), entries))?;
        ensure!(index.len() <= INDEX_LIMIT, "oversized client index");
        let pack_size =
            4 + index.len() + html.len() + files.values().map(Bytes::len).sum::<usize>();
        let wasm = files.keys().any(|f| f.ends_with(".wasm"));
        Ok(Self {
            html,
            files,
            index,
            pack_size,
            wasm,
        })
    }
    pub fn get(&self, request: &str) -> Option<(&[u8], &'static str)> {
        let path = request.strip_prefix('/')?.split('?').next()?;
        Some((self.files.get(path)?.as_ref(), media_type(path)?))
    }
    pub fn count(&self) -> usize {
        self.files.len()
    }
    pub fn policy(&self) -> (&'static str, &'static str, &'static str) {
        if self.files.is_empty() {
            return ("", "", "");
        }
        let script = if self.wasm {
            " 'self' 'wasm-unsafe-eval'"
        } else {
            " 'self'"
        };
        (
            script,
            " 'self'",
            "font-src 'self'; media-src 'self'; worker-src 'none'; ",
        )
    }
    // A pinned relay negotiates a single transfer instead of a TLS handshake
    // per asset. The binary body contains a length-prefixed JSON directory,
    // the page, then the raw files in directory order. No per-request packing.
    pub fn pack_size(&self) -> usize {
        self.pack_size
    }
    pub fn write_pack(&self, mut w: impl Write) -> std::io::Result<()> {
        w.write_all(&(self.index.len() as u32).to_le_bytes())?;
        w.write_all(&self.index)?;
        w.write_all(&self.html)?;
        for bytes in self.files.values() {
            w.write_all(bytes)?;
        }
        Ok(())
    }
    pub fn receive(payload: Bytes, packed: bool) -> Result<Self> {
        if !packed {
            ensure!(payload.len() <= HTML_LIMIT, "oversized client.html");
            return Self::new(payload, BTreeMap::new());
        }
        ensure!(
            (4..=PACK_LIMIT).contains(&payload.len()),
            "invalid client pack length"
        );
        let n = u32::from_le_bytes(payload[..4].try_into()?) as usize;
        ensure!(
            n <= INDEX_LIMIT && 4 + n <= payload.len(),
            "invalid client index length"
        );
        let (size, entries): (usize, Vec<(String, usize)>) =
            serde_json::from_slice(&payload[4..4 + n])?;
        ensure!(
            size <= HTML_LIMIT && 4 + n + size <= payload.len(),
            "invalid packed page length"
        );
        let mut offset = 4 + n + size;
        ensure!(
            payload.len() - offset <= TOTAL_LIMIT,
            "oversized packed assets"
        );
        let names: Vec<_> = entries.iter().map(|(name, _)| name.clone()).collect();
        validate(&names)?;
        let html = payload.slice(4 + n..offset);
        let mut files = BTreeMap::new();
        for (name, len) in entries {
            ensure!(
                len <= FILE_LIMIT && len <= payload.len() - offset,
                "invalid packed asset length"
            );
            files.insert(name, payload.slice(offset..offset + len));
            offset += len;
        }
        ensure!(offset == payload.len(), "trailing client bytes");
        Self::new(html, files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relay_rejects_ambiguous_and_truncated_packs() {
        let client = Client::new(
            Bytes::from_static(b"html"),
            BTreeMap::from([
                ("assets/mesh.bin".into(), Bytes::from_static(b"\0\xff\x10")),
                ("assets/name.json".into(), Bytes::from_static(b"true")),
            ]),
        )
        .unwrap();
        let mut buffer = Vec::new();
        client.write_pack(&mut buffer).unwrap();
        assert_eq!(buffer.len(), client.pack_size());
        let bytes = Bytes::from(buffer);
        let decoded = Client::receive(bytes.clone(), true).unwrap();
        assert_eq!(client.files, decoded.files);
        assert_eq!(client.html, decoded.html);
        for n in 0..bytes.len() {
            assert!(Client::receive(bytes.slice(..n), true).is_err());
        }
        let mut trailing = bytes.to_vec();
        trailing.push(0);
        assert!(Client::receive(trailing.into(), true).is_err());
        for index in [
            r#"[18446744073709551615,[]]"#,
            r#"[0,[["assets/x.js",18446744073709551615]]]"#,
            r#"[0,[["assets/x.js",0],["assets/X.js",0]]]"#,
            r#"[0,[["assets/../private.js",0]]]"#,
            r#"[0,[["assets/private.key",0]]]"#,
            r#"[0,[["/play",0]]]"#,
        ] {
            let mut data = (index.len() as u32).to_le_bytes().to_vec();
            data.extend(index.as_bytes());
            assert!(Client::receive(data.into(), true).is_err(), "{index}");
        }
    }
    #[test]
    fn asset_names_are_restricted_to_an_explicit_bounded_namespace() {
        for name in [
            "game.py",
            "/assets/a.js",
            "assets/../a.js",
            "assets//s.js",
            "assets/../private.json",
            "assets/.hidden.js",
            "assets/%2f.js",
            "assets/x.js?y",
            "assets/x.js#y",
            "assets/x.js\\y",
            "assets/robio.json",
            "assets/users/identity.json",
            "assets/join.robio-seat.json",
            "assets/play.html",
            "assets/file.svg",
            "assets/auth.key",
            "assets/logo.png.exe",
        ] {
            assert!(validate(&[name.into()]).is_err(), "{name}");
        }
        let mut names = (0..128)
            .map(|i| format!("assets/{i}.png"))
            .collect::<Vec<_>>();
        validate(&names).unwrap();
        names.push("assets/next.png".to_string());
        assert!(validate(&names).is_err());
    }
}
