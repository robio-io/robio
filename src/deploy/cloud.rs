// SPDX-License-Identifier: MPL-2.0
//! Browser-approved publication. The CLI uses a one-time approval for each upload.
use super::{Options, authority};
use crate::{onboard, project, release};
use anyhow::{Context, Result, ensure};
use data_encoding::{BASE64, BASE64URL_NOPAD, HEXLOWER, HEXUPPER};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
use ureq::tls::{Certificate, RootCerts, TlsConfig};

const MAX_BYTES: usize = 36 << 20;

struct Api<'a> {
    origin: &'a str,
    agent: ureq::Agent,
}

pub(crate) fn native_tls() -> Result<TlsConfig> {
    // Use the operating system's trust store. SSL_CERT_FILE also supports
    // operators testing their own endpoint with an explicit private CA.
    let roots = rustls_native_certs::load_native_certs();
    ensure!(
        !roots.certs.is_empty(),
        "No trusted certificates available. Check system certificates and SSL_CERT_FILE."
    );
    let tls = TlsConfig::builder()
        .unversioned_rustls_crypto_provider(rustls::crypto::aws_lc_rs::default_provider().into())
        .root_certs(RootCerts::from(
            roots
                .certs
                .iter()
                .map(|c| Certificate::from_der(c).to_owned()),
        ))
        .build();
    Ok(tls)
}

impl<'a> Api<'a> {
    fn new(origin: &'a str) -> Result<Self> {
        let agent = ureq::Agent::config_builder()
            .tls_config(native_tls()?)
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(75)))
            .build()
            .into();
        Ok(Self { origin, agent })
    }

    fn post(&self, route: &str, data: Value) -> Result<Value> {
        let mut response = self
            .agent
            .post(format!("{}{route}", self.origin))
            .header("Content-Type", "application/json")
            .send(serde_json::to_vec(&data)?)
            .with_context(|| {
                format!(
                    "Could not contact {}. Check the network and TLS certificate trust.",
                    self.origin
                )
            })?;
        let bytes = response
            .body_mut()
            .with_config()
            .limit(65536)
            .read_to_vec()?;
        let value: Value = serde_json::from_slice(&bytes).context("Invalid Cloud response")?;
        if response.status() != 200 || value["ok"] != true {
            let reason: String = value["error"]
                .as_str()
                .unwrap_or("Request refused")
                .chars()
                .filter(|c| !c.is_control())
                .take(160)
                .collect();
            anyhow::bail!("Cloud: {reason}");
        }
        Ok(value)
    }
}

fn allowed(name: &str) -> bool {
    if let Some(path) = name.strip_prefix("server/") {
        return (cfg!(feature = "wasm") && path == "game.wasm")
            || matches!(path, "robio-release.json" | "ROBIO-EXAMPLES-LICENSE.txt")
            || (release::valid(path).is_ok()
                && (path.ends_with(".py") || path.ends_with(".json")));
    }
    name == "public/index.html"
        || name
            .strip_prefix("public/")
            .is_some_and(|path| crate::assets::validate(&[path.to_owned()]).is_ok())
}

// Inspect only a freshly built release. External client files stay on disk.
fn bundle(out: &Path, external: bool, collect: bool) -> Result<(Value, usize)> {
    let mut dirs = vec![out.join("server")];
    if !external {
        dirs.push(out.join("public"));
    }
    let mut files = serde_json::Map::new();
    let mut bytes = 0;
    while let Some(dir) = dirs.pop() {
        ensure!(
            dir.symlink_metadata()?.is_dir(),
            "Expected a release directory"
        );
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                dirs.push(path);
                continue;
            }
            let name = path
                .strip_prefix(out)?
                .to_str()
                .context("Invalid release filename")?;
            ensure!(
                kind.is_file() && allowed(name),
                "Unsupported preview file: {name}"
            );
            ensure!(
                files.len() < 200,
                "Preview permits at most 200 files. Remove unused files."
            );
            let size = usize::try_from(entry.metadata()?.len())?;
            ensure!(
                size <= MAX_BYTES - bytes,
                "Preview limit is 36 MiB per deployment."
            );
            bytes += size;
            let content = if collect {
                let data = project::read_bounded(&path, size)?;
                ensure!(data.len() == size, "File changed during upload");
                Value::String(BASE64.encode(&data))
            } else {
                Value::Null
            };
            files.insert(name.into(), content);
        }
    }
    Ok((Value::Object(files), bytes))
}

pub(super) fn publish(
    options: &Options,
    root: &Path,
    endpoint: &str,
    name: &str,
    seats: u8,
    hz: u8,
) -> Result<Value> {
    ensure!(
        (2..=40).contains(&name.len())
            && name.as_bytes()[0].is_ascii_lowercase()
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "Use --cloud arena or another name of 2–40 lowercase letters, numbers or hyphens starting with a letter."
    );
    if let Some(out) = &options.out {
        ensure!(
            !out.try_exists()?,
            "Choose a new --out directory for the external site."
        );
    }
    release::setup(None)?;
    let scratch =
        release::Stage::create(&std::env::temp_dir().join(HEXLOWER.encode(&crate::net::token()?)))?;
    let probe = scratch.path().join("probe");
    options.stage(
        root,
        &probe,
        Some("https://preview.invalid"),
        Some("https://room.invalid:12400"),
    )?;
    let (_, size) = bundle(&probe, options.server_only, false)?;
    if options.check {
        return Ok(
            json!({"ok":true,"checked":true,"uploaded":false,"billed":false,"seats":seats,"hz":hz,"bytes":size}),
        );
    }

    let api = Api::new(endpoint)?;
    eprintln!(
        "Local build passed. Free preview · 2 active rooms · 3 releases · 10 room hours and 1 GiB total."
    );
    let mut random = [0; 36];
    getrandom::fill(&mut random)
        .map_err(|e| anyhow::anyhow!("Generating approval credentials: {e}"))?;
    let secret = BASE64URL_NOPAD.encode(&random[..32]);
    let code = HEXUPPER.encode(&random[32..]);
    let grant = api.post(
        "/device",
        json!({
            "project": name, "proof": super::optimize::sha256(secret.as_bytes()),
            "code": code, "site": options.site,
        }),
    )?;
    let id = grant["id"].as_str().context("Missing approval ID")?;
    ensure!(
        id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "Unexpected approval response"
    );
    let link = format!("{endpoint}/#approve/{id}");
    eprintln!(
        "Approve {name} in your browser at {link}\nEnter code {code} within five minutes. Keep this code private."
    );
    if !options.no_open {
        onboard::open_browser(&link);
    }
    let deadline = Instant::now() + Duration::from_secs(300);
    let status = loop {
        crate::process::check_interrupted()?;
        ensure!(
            Instant::now() < deadline,
            "Approval expired. Run robio deploy again."
        );
        let status = api.post("/poll", json!({"id":id,"secret":secret}))?;
        if status["ready"] == true {
            break status;
        }
        std::thread::sleep(Duration::from_millis(1500));
    };
    let site = status["site"].as_str().context("Missing game origin")?;
    let room = status["room"].as_str().context("Missing room origin")?;
    authority(site)?;
    authority(room)?;
    if let Some(expected) = &options.site {
        ensure!(site == expected, "Unexpected external site");
    }
    let build = scratch.path().join("build");
    let out = options.out.as_deref().unwrap_or(&build);
    options.stage(root, out, Some(site), Some(room))?;
    let (files, _) = bundle(out, options.server_only, true)?;
    let manifest: Value = serde_json::from_slice(&fs::read(out.join("hosting.json"))?)?;
    let mut upload = json!({"id":id,"secret":secret,"manifest":manifest});
    upload["files"] = files;
    crate::process::check_interrupted()?;
    let result = api.post("/upload", upload)?;
    ensure!(
        result["releaseId"] == manifest["releaseId"]
            && result["join"]
                .as_str()
                .is_some_and(|link| link.starts_with(&format!("{site}/#drop-in="))
                    && !link.chars().any(char::is_control)),
        "Invalid Cloud release response"
    );
    if let Some(play) = result["play"].as_str() {
        ensure!(
            play.strip_prefix(&format!("{endpoint}/play#"))
                .is_some_and(|key| key.len() == 43
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')),
            "Invalid Cloud game link"
        );
    }
    let mut answer = json!({"ok":true,"uploaded":true,"billed":false,"project":name,
        "dashboard":endpoint,"join":result["join"],"play":result["play"],
        "releaseId":result["releaseId"],"expires":result["expires"]});
    if options.server_only {
        answer["serveDirectory"] = json!(out.join("external"));
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_is_limited_to_declared_release_types() {
        for path in [
            "server/game.py",
            "server/robio-release.json",
            "server/robio.json",
            "server/ROBIO-EXAMPLES-LICENSE.txt",
            "public/index.html",
            "public/assets/map.glb",
        ] {
            assert!(allowed(path), "{path}");
        }
        for path in [
            "server/../key.json",
            "server/.aws/config.json",
            "server/credentials.json",
            "server/player-identity.json",
            "server/key.pem",
            "public/assets/robio.json",
            "public/assets/game.py",
            "public/other.js",
            "external/index.html",
            "hosting.json",
        ] {
            assert!(!allowed(path), "{path}");
        }
    }

    #[test]
    fn server_only_skips_browser_files_and_rejects_links_and_oversize() -> Result<()> {
        let tmp = release::Stage::create(&std::env::temp_dir().join("robio-bundle-test"))?;
        let root = tmp.path();
        for dir in ["server", "external", "public"] {
            fs::create_dir(root.join(dir))?;
        }
        fs::write(root.join("external/index.html"), "external")?;
        fs::write(root.join("public/index.html"), "public")?;
        fs::write(root.join("server/game.py"), "game")?;
        let (server, bytes) = bundle(root, true, true)?;
        assert_eq!(bytes, 4);
        assert_eq!(server, json!({"server/game.py": BASE64.encode(b"game")}));
        assert_eq!(bundle(root, false, false)?.1, 10);
        let extra = root.join("server/extra.json");
        std::os::unix::fs::symlink("../external/index.html", &extra)?;
        assert!(bundle(root, true, true).is_err());
        fs::remove_file(&extra)?;
        fs::File::create(&extra)?.set_len(MAX_BYTES as u64)?;
        assert!(bundle(root, true, false).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires a network connection to the public dashboard"]
    fn native_tls_dashboard() -> Result<()> {
        let api = Api::new("https://cloud.robio.io")?;
        let response = api.agent.get(format!("{}/", api.origin)).call()?;
        assert_eq!(response.status(), 200);
        Ok(())
    }
}
