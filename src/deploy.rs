// SPDX-License-Identifier: MPL-2.0
//! Build separate, atomic inputs for the room image and the static publisher.
use crate::{assets::Client, project, release};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

mod cloud;
mod optimize;
#[cfg(feature = "wasm")]
pub(crate) use cloud::native_tls;

#[derive(clap::Args)]
pub struct Options {
    #[arg(default_value = ".")]
    pub directory: PathBuf,
    /// New private directory for the server, hosting manifest and optional site.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Publish one project to the invitation-only Robio Cloud private preview.
    #[arg(long, value_name = "PROJECT", conflicts_with = "room")]
    pub cloud: Option<String>,
    /// Preview control plane from your invitation. Defaults to https://cloud.robio.io.
    #[arg(long)]
    endpoint: Option<String>,
    /// Print the approval URL instead of opening a browser.
    #[arg(long)]
    no_open: bool,
    /// Copy the private game link after a successful Cloud upload.
    #[arg(long, conflicts_with_all = ["check", "room"])]
    pub copy: bool,
    /// Build and check Cloud compatibility locally without contacting Robio.
    #[arg(long, conflicts_with = "room")]
    check: bool,
    /// Publish only the managed room for native clients. No browser assets.
    #[arg(long,conflicts_with_all=["site","room","server_only","out"])]
    native: bool,
    /// Leave static hosting to the developer. Omit both origins for a native game.
    #[arg(long)]
    server_only: bool,
    /// Exact HTTPS origin for this game's browser client. No path or wildcard.
    #[arg(long)]
    site: Option<String>,
    /// Exact HTTPS origin of the room slot. The client connects over WSS.
    #[arg(long, requires = "site")]
    room: Option<String>,
    /// Additional private worker dependency. Repeat as needed.
    #[arg(long)]
    include: Vec<String>,
    /// Preserve asset contents except for the generated transport's room binding.
    #[arg(long)]
    no_optimize: bool,
    #[arg(long)]
    pub json: bool,
}

pub fn authority(origin: &str) -> Result<&str> {
    let addr = origin
        .strip_prefix("https://")
        .context("expected an HTTPS origin")?;
    let host = if let Some((name, port)) = addr.split_once(':') {
        let number = port.parse::<u16>()?;
        ensure!(
            number != 443 && number != 0 && number.to_string() == port,
            "use the canonical HTTPS port"
        );
        name
    } else {
        addr
    };
    let dns = host.contains('.')
        && host.len() <= 253
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
        && host
            .rsplit('.')
            .next()
            .unwrap()
            .bytes()
            .any(|b| b.is_ascii_lowercase());
    ensure!(
        dns || host.parse::<std::net::Ipv4Addr>().is_ok() || host == "localhost",
        "use a lowercase DNS name or IPv4 address without credentials, path, query or fragment"
    );
    Ok(addr)
}

impl Options {
    pub fn run(&self, root: &Path) -> Result<Value> {
        let hosted =
            self.out.is_none() && !self.server_only && self.site.is_none() && self.room.is_none();
        if self.cloud.is_some() || hosted || self.check {
            let directory = root.canonicalize()?;
            let inferred;
            let name = if let Some(explicit) = &self.cloud {
                explicit.as_str()
            } else {
                let folder = directory
                    .file_name()
                    .and_then(|s| s.to_str())
                    .context("use --cloud PROJECT to name this game")?;
                inferred = cloud::project_name(folder)?;
                &inferred
            };
            let project = project::manifest(root)?;
            ensure!(
                (2..=16).contains(&project.seats),
                "Cloud preview supports 2–16 seats. Choose a smaller capacity with robio resize --players 12 or keep playing locally."
            );
            ensure!(
                (1..=60).contains(&project.tick_hz),
                "Cloud preview supports up to 60 Hz. Adjust tickHz and gameplay timing before deploying."
            );
            let wasm = cfg!(feature = "wasm") && project.command[0] == "robio:wasm";
            let python = project
                .command
                .starts_with(&["python3".into(), "game.py".into()]);
            ensure!(
                project.protocol == 2 && project.require_contract && (python || wasm),
                "Cloud preview requires a Robio WASM worker or python3 game.py, protocol 2 and requireContract enabled. Use robio play for local testing."
            );
            ensure!(
                project.layout.input.is_some(),
                "P004: Cloud requires layout.input for worker probes"
            );
            if wasm {
                ensure!(
                    self.include.is_empty(),
                    "WASM preview packages only the compiled worker"
                );
                project::load(root)?;
            }
            ensure!(
                self.server_only == self.site.is_some() && self.server_only == self.out.is_some(),
                "hosted Cloud chooses its own origins. For external hosting supply --server-only --site ORIGIN --out NEW_DIR"
            );
            if let Some(site) = &self.site {
                authority(site)?;
            }
            let endpoint = self.endpoint.as_deref().unwrap_or("https://cloud.robio.io");
            authority(endpoint)?;
            return cloud::publish(self, root, endpoint, name, project.seats, project.tick_hz);
        }
        ensure!(
            self.endpoint.is_none() && !self.no_open && !self.copy,
            "use --cloud PROJECT for Cloud deployment with staging options"
        );
        self.stage(
            root,
            self.out.as_deref().context("missing --out")?,
            self.site.as_deref(),
            self.room.as_deref(),
        )
    }

    fn stage(
        &self,
        root: &Path,
        out: &Path,
        site: Option<&str>,
        room: Option<&str>,
    ) -> Result<Value> {
        ensure!(
            site.is_some() == room.is_some() && (self.server_only || site.is_some()),
            "supply both --site and --room"
        );
        let stage = release::Stage::create(out)?;
        let dir = stage.path();
        let project = project::load(root)?;
        let mut report = json!({"format":1, "ok":true, "target":"portable", "uploaded":false,
            "billed":false, "site":site, "room":room,
            "mode":if self.native {"native"} else if self.server_only {"server-only"} else {"hosted"},
            "assets":{}, "usage":{"storedBytes":0,"objects":0}});
        if !self.native
            && let (Some(site), Some(room)) = (site, room)
        {
            authority(site)?;
            let host = authority(room)?;
            ensure!(site != room, "use separate browser and room origins");
            let client =
                Client::load(root, &project)?.context("browser hosting requires client.html")?;
            client.check_browser_group()?;
            let folder = if self.server_only {
                "external"
            } else {
                "public"
            };
            let web = dir.join(folder);
            fs::create_dir(&web)?;
            fs::write(web.join("index.html"), &client.html)?;
            let mut types = json!({"index.html":"text/html; charset=utf-8"});
            for path in &project.assets {
                let (data, mime) = client.get(&format!("/{path}")).context("missing asset")?;
                let file = web.join(path);
                fs::create_dir_all(file.parent().unwrap())?;
                fs::write(file, data)?;
                types[path] = json!(mime);
            }
            let summary = optimize::run(&web, host, !self.no_optimize, &types)?;
            report["browser"] = summary["stats"].clone();
            if !self.server_only {
                report["assets"] = summary["assets"].clone();
                report["usage"] = summary["usage"].clone();
            }
        }
        // Strip the browser from the *signed* room, including the asset list.
        // The worker must still pass its scenario with the remaining files.
        let source = release::Stage::create(&dir.join("input"))?;
        release::server_source(root, source.path(), &self.include, &project.assets)?;
        let server = dir.join("server");
        let build = release::publish(source.path(), Some(&server), &self.include)?;
        report["verified"] = json!(false);
        report["conformance"] = build["conformance"].clone();
        let web = dir.join(if self.server_only {
            "external"
        } else {
            "public"
        });
        let clients = if self.native {
            Some(crate::validation::Clients::Native)
        } else if let Some(room) = room {
            let browser = Some((web.as_path(), room, project.assets.as_slice()));
            report["conformance"] = crate::conformance::run(&server, browser)?;
            (!self.server_only || self.cloud.is_some() || self.check)
                .then_some(crate::validation::Clients::Browser(browser))
        } else {
            None
        };
        if let Some(clients) = clients {
            let validation = crate::validation::signed(
                &server,
                clients,
                if self.native { None } else { site },
                build["developerId"].as_str().context("missing signer")?,
                build["releaseId"].as_str().context("missing release")?,
                None,
            )?;
            report["verified"] = validation["verified"].clone();
            report["validation"] = validation;
        }
        ensure!(
            build["contractId"] == project.contract().hex(),
            "server contract changed"
        );
        for key in ["releaseId", "developerId", "contractId", "scenarioChecks"] {
            report[key] = build[key].clone();
        }
        report["usage"]["serverBytes"] = build["bytes"].clone();
        drop(source);
        let manifest = serde_json::to_vec_pretty(&report)?;
        fs::write(dir.join("hosting.json"), &manifest)?;
        let hash = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &manifest);
        report["manifestSha256"] = json!(data_encoding::HEXLOWER.encode(hash.as_ref()));
        report["directory"] = json!(out);
        stage.finish(out)?;
        Ok(report)
    }
}

#[test]
fn exact_origins() {
    for bad in [
        "http://a.test",
        "https://*.test",
        "https://a.test:443",
        "https://a.test/",
        "https://a.test@b.test",
        "https://a.test?x",
        "https://a.test#x",
        "https://a.test:0005",
        "https://a.test\n",
    ] {
        assert!(authority(bad).is_err());
    }
    assert_eq!(authority("https://a.test:8443").unwrap(), "a.test:8443");
}
