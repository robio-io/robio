// SPDX-License-Identifier: MPL-2.0
//! Derive requirements from the actual worker and artifact. Never load a pass receipt.
mod browser;
use crate::{assets, deploy, live, project, release};
use anyhow::{Context, Result, ensure};
pub(crate) use browser::{browser_executable, native_pair};
use serde_json::{Value, json};
use std::{collections::BTreeSet, env, fs, path::Path};

#[derive(serde::Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub code: String,
    pub press: Vec<u8>,
    pub release: Vec<u8>,
}

pub(crate) fn bindings(p: &project::Project) -> Result<Vec<Binding>> {
    let fps = (p.command[0] == "robio:wasm" && p.wasm_abi == 1)
        || (p.require_contract && p.layout.input.as_ref().is_some_and(|r| r.fps_input()));
    ensure!(
        p.command[0] != "robio:wasm" || p.require_contract,
        "FPS001: enable requireContract for WASM"
    );
    let mut actions = p.bindings.clone();
    if fps && actions.is_empty() {
        for (code, bit) in [("KeyW", 1), ("Space", 16)] {
            actions.push(Binding {
                code: code.into(),
                press: vec![bit, 1, 0],
                release: vec![0, 1, 0],
            });
        }
    }
    ensure!(actions.len() <= 8, "P004: at most eight keyboard bindings");
    let mut keys = BTreeSet::new();
    let mut presses = BTreeSet::new();
    for a in &actions {
        ensure!(
            p.layout.input.is_some() && p.require_contract,
            "P002: bindings need layout.input and requireContract"
        );
        let code = a.code.as_bytes();
        ensure!(
            matches!(
                a.code.as_str(),
                "Space" | "Enter" | "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight"
            ) || (code.len() == 4 && code.starts_with(b"Key") && code[3].is_ascii_uppercase()),
            "P004: unsupported keyboard code"
        );
        ensure!(
            keys.insert(&a.code)
                && presses.insert(&a.press)
                && a.press != a.release
                && a.release == actions[0].release,
            "P004: controls must have distinct keys and presses and a common neutral release"
        );
        p.layout.input(&a.press)?;
        p.layout.input(&a.release)?;
    }
    if fps {
        ensure!(
            [1, 16].iter().all(|&b| actions
                .iter()
                .any(|a| a.press == [b, 1, 0] && a.release == [0, 1, 0])),
            "FPS003: forward and fire bindings are mandatory"
        );
    }
    Ok(actions)
}

pub fn run(root: &Path, web: Option<(&Path, &str, &[String])>) -> Result<Value> {
    let p = project::manifest(root)?;
    let wasm = p.command[0] == "robio:wasm" && p.wasm_abi == 1;
    let actions = bindings(&p)?;
    let resolved = project::load(root)?;
    let evidence = live::protocol_probe(root, &resolved, &actions).context(if wasm {
        "FPS002: independent wire and recovery probe failed"
    } else {
        "worker conformance failed"
    })?;
    let gameplay = json!({"reference":null});
    #[cfg(feature = "wasm")]
    let bundled = wasm
        && project::read_bounded(&root.join("game.wasm"), 2 << 20)?
            == include_bytes!("../examples/fluxyard/game.wasm").as_slice();
    #[cfg(feature = "wasm")]
    let gameplay = if bundled {
        let bots = p.command.iter().any(|x| x == "--fill");
        ensure!(
            !bots || p.presence,
            "P011: enable presence for the bundled bot worker"
        );
        if bots {
            live::bot_handoff(root, &resolved)?;
        }
        let cases = serde_json::from_value(crate::wasm::opening(p.seats, p.tick_hz))?;
        let result = live::run_cases(root, &resolved, cases, false, true, Some(2))
            .context("FPS002: starter reference trace failed")?;
        ensure!(
            result["ok"] == true,
            "FPS002: starter reference diverged at tick {} seat {}",
            result["tick"],
            result["seat"]
        );
        json!({"reference":"fluxyard","botHandoff":bots,"ticks":result["ticks"],"checks":result["checks"]})
    } else {
        gameplay
    };
    let page = if let Some((dir, room, names)) = web {
        Some((dir, "index.html", names, deploy::authority(room)?))
    } else if root.join("client.html").try_exists()? {
        Some((root, "client.html", p.assets.as_slice(), ""))
    } else {
        None
    };
    let browser = if let Some((web, page, names, host)) = page {
        assets::validate(names)?;
        let html = project::read_bounded(&web.join(page), assets::HTML_LIMIT)?;
        let known = false;
        #[cfg(feature = "wasm")]
        let known = if bundled
            && names.is_empty()
            && p.bindings.is_empty()
            && p.contract()
                == project::compile(&crate::wasm::starter_spec(p.seats, p.tick_hz)?)?.contract()
        {
            let mut reference = crate::wasm::starter_client(&p.contract().hex());
            if !host.is_empty() {
                reference = reference.replace(
                    "const robioRoomHost = location.host // robio:room-host-v1",
                    &format!("const robioRoomHost = {}", json!(host)),
                );
            }
            html == reference.as_bytes()
        } else {
            known
        };
        if known {
            "bundled"
        } else if actions.is_empty() {
            ensure!(
                host.is_empty() || !p.require_contract,
                "P004: checked hosted browsers need keyboard bindings in robio.json"
            );
            "protocol-only"
        } else {
            controls(root, web, &html, names, &p, host, &actions).context(if wasm {
                "FPS003: browser controls unverified"
            } else {
                "P004: browser controls unverified"
            })?;
            "controls-passed"
        }
    } else {
        "server-only"
    };
    Ok(
        json!({"ok":true,"profile":if wasm {"fps-v1"} else if p.wasm_abi == 2 {"wasm-v2"} else {"worker-v1"},"contractId":p.contract().hex(),
        "worker":"passed","participants":p.seats,"browser":browser,"gameplay":gameplay,
        "checks":evidence,"bindings":actions.iter().map(|a|&a.code).collect::<Vec<_>>()}),
    )
}

fn controls(
    root: &Path,
    web: &Path,
    html: &[u8],
    names: &[String],
    p: &project::Project,
    host: &str,
    actions: &[Binding],
) -> Result<()> {
    let stage = prepare(root, web, html, names, p)?;
    browser::exercise(
        stage.path(),
        host,
        &p.contract().hex(),
        p.isolated(),
        actions,
    )
}

fn prepare(
    root: &Path,
    web: &Path,
    html: &[u8],
    names: &[String],
    p: &project::Project,
) -> Result<release::Stage> {
    let stage = release::Stage::create(&env::temp_dir().join("robio-browser-probe"))?;
    let game = stage.path().join("game");
    fs::create_dir(&game)?;
    let mut spec: Value =
        serde_json::from_slice(&project::read_bounded(&root.join("robio.json"), 16384)?)?;
    spec["assets"] = json!(names);
    fs::write(game.join("robio.json"), serde_json::to_vec(&spec)?)?;
    fs::write(game.join("client.html"), html)?;
    let mut files: BTreeSet<_> = p.worker_files.iter().cloned().collect();
    if let Some(c) = &p.checkpoint {
        files.extend(c.files.iter().cloned());
    }
    if p.command[0] == "python3"
        && let Some(script) = p.command.get(1)
    {
        files.insert(script.clone());
    }
    if let Some(exe) = p.command[0].strip_prefix("./") {
        files.insert(exe.into());
    }
    release::copy_worker_files(root, &game, &files)?;
    let mut remaining = assets::TOTAL_LIMIT;
    for name in names {
        let out = game.join(name);
        fs::create_dir_all(out.parent().unwrap())?;
        let bytes = project::read_bounded(&web.join(name), remaining.min(assets::FILE_LIMIT))?;
        remaining -= bytes.len();
        release::create(&out, &bytes, 0o600)?;
    }
    let probe = project::manifest(&game)?;
    ensure!(
        probe.command == p.command && probe.contract() == p.contract(),
        "project changed during validation"
    );
    assets::Client::load(&game, &probe)?;
    Ok(stage)
}

pub(crate) fn pair(
    root: &Path,
    web: Option<(&Path, &str, &[String])>,
    p: &project::Project,
    profile: &crate::validation::Profile,
) -> Result<Value> {
    let (dir, page, names, host) = match web {
        Some((dir, room, names)) => (dir, "index.html", names, deploy::authority(room)?),
        None => (root, "client.html", p.assets.as_slice(), ""),
    };
    let html = project::read_bounded(&dir.join(page), assets::HTML_LIMIT)?;
    let stage = prepare(root, dir, &html, names, p)?;
    let actions = bindings(p)?;
    let pair = browser::verify(stage.path(), host, p, profile, &actions)?;
    let mixed = browser::crossplay(&stage.path().join("game"), Some(host), p, profile, &actions)?;
    Ok(json!({"pair":pair,"crossplay":mixed}))
}
