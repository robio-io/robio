// SPDX-License-Identifier: MPL-2.0
//! Create a project without executing its worker. The capacity belongs to a
//! build. Never mutate a live room or reinterpret its saved state.
use crate::{project, release};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn layout(n: u8) -> Result<Value> {
    let mut spec: Value = serde_json::from_str(include_str!("../examples/teams/layout.json"))?;
    let fields = spec["view"]["fields"].as_array_mut().unwrap();
    // Keep the manifest bounded even at 128 seats. The browser decodes the
    // ten-byte player records with decodePlayer and the life counters separately.
    let lives = fields.iter().position(|v| v["name"] == "lives").unwrap();
    fields.drain(..lives);
    fields[0]["count"] = json!(n);
    fields[0]["perSeat"] = json!(1);
    fields.insert(
        0,
        json!({"name":"players","type":"u8","perSeat":10,"count":10*usize::from(n)}),
    );
    Ok(spec)
}

pub(crate) fn scenario(n: u8) -> Value {
    // Before bots activate a shot from seat zero hits its opposite. A stale shot
    // from seat one on the next tick is ignored.
    let mut view = Vec::<u8>::new();
    for i in 0..n {
        let pair = usize::from(i / 2);
        let y = if n <= 12 {
            [500u16, 360, 640, 220, 780, 900][pair]
        } else if pair == 0 {
            500
        } else {
            let d = (64 + (pair - 1) / 2 * 400 / (usize::from(n).div_ceil(2) / 2)) as u16;
            if pair % 2 == 1 { 500 - d } else { 500 + d }
        };
        view.extend(if i % 2 == 0 { 110u16 } else { 890 }.to_le_bytes());
        view.extend(y.to_le_bytes());
        view.extend([
            180 * (i % 2),
            0,
            if i == 1 { 50 } else { 100 },
            0,
            0,
            if i == 0 { 10 } else { 0 },
        ]);
    }
    for _ in 0..n {
        view.extend([1, 0]);
    }
    let base = view.len();
    view.extend([0, 0]); // Slayer, no winner
    view.extend(1799u16.to_le_bytes());
    view.extend([0; 4]); // scores
    for x in [110u16, 890] {
        view.extend(x.to_le_bytes());
        view.extend(500u16.to_le_bytes());
        view.push(255); // flags at home
    }
    view.extend([200, 0, 0]); // stationary cart
    view.extend([1, 0, 1, 0]); // one shot, one hit
    view.extend([0; 8]);
    let first = json!({"tick":1,"inputs":[[16,1,0]],"expectAll":view});
    view[9] = 9;
    view[base + 2..base + 4].copy_from_slice(&1798u16.to_le_bytes());
    json!([first,{"tick":2,"inputs":[[],[16,0,0]],"expectAll":view}])
}

pub fn fps(root: &Path, n: u8) -> Result<Value> {
    let manifest = json!({"protocol":2,"seats":n,"tickHz":30,"requireContract":true,
        "command":["python3","game.py","--fill","--players",n.to_string()],
        "layout":layout(n)?,"checkpoint":{"intervalTicks":900,"files":["game.py"]}});
    let client = format!(
        "{}\n{}\n{}\n{}\n{}\n</script>\n",
        include_str!("../examples/teams/client.html")
            .replace("Crossline · 6v6", "Crossline · Arena")
            .replace("6 vs 6", "Joining")
            .replace(
                "if(roster && local.player.hp)bits=aimInput(bits)",
                "if(local.player.hp)bits=arenaControls(bits)"
            ),
        include_str!("../examples/duel/render.js"),
        include_str!("../examples/duel/sync.js"),
        include_str!("../examples/client.js"),
        include_str!("../examples/teams/controls.js")
    );
    project::write_starter(
        root,
        "fps",
        project::team_rules("slayer"),
        client,
        manifest,
        scenario(n).to_string(),
    )
}

pub fn new_game(root: &Path, template: &str, players: Option<u8>) -> Result<Value> {
    ensure!(
        players.is_none() || template == "fps",
        "--players is available for the fps template. Other templates use their own game-specific roster."
    );
    let stage =
        release::Stage::create(root).context("choose a new project name in an existing folder")?;
    let dir = stage.path();
    let mut info = if template == "fps" {
        fps(dir, players.unwrap_or(12))?
    } else {
        project::init(dir, template)?
    };
    let project = project::load(dir).context(
        "checking the generated worker. Run robio doctor and install Python 3.9+ if using a Python worker",
    )?;
    crate::assets::Client::load(dir, &project)?;
    fs::write(dir.join("AGENTS.md"), include_str!("../docs/new-game.md"))?;
    fs::write(
        dir.join("README.md"),
        format!(
            "# My Robio game\n\nCreated from the {template} template. Run these commands in this directory.\n\n- Run `robio play` for a local game. Stop with Ctrl-C.\n- Run `robio play --lan` on trusted private Wi-Fi. Share the Friends link or QR. Guests only need a browser. LAN traffic is unencrypted.\n- Run `robio test --wire`, `robio preflight` and `robio validate --json`. Require a successful exit and `verified: true`. Browser validation needs Chrome or Chromium.\n- Run `robio deploy --check` for an offline Cloud check. Only with permission, run `robio deploy` to publish with an invited email. First sign-in creates the account. Without an invitation, request access on the updated Cloud dashboard. Check the destination and approve in the browser. Share the private game link, or use Invite friends in the game for this match.\n\nSee [the project guide](AGENTS.md) for editing and testing.\n"
        ),
    )?;
    info["files"]
        .as_array_mut()
        .unwrap()
        .extend([json!("AGENTS.md"), json!("README.md")]);
    info["directory"] = json!(root);
    info["seats"] = json!(project.seats);
    info["next"] = json!(["robio", "check", root, "--json"]);
    info["stage"] = json!("starter");
    info["validated"] = json!(["manifest", "workerPaths", "browserContract"]);
    stage.finish(root)?;
    Ok(info)
}

pub fn resize(
    root: &Path,
    n: u8,
    reset_scenario: bool,
    replacement: Option<&Path>,
) -> Result<Value> {
    ensure!(
        !root.join("robio-release.json").try_exists()?,
        "resize the source project and sign a new build"
    );
    let old = project::manifest(root)?;
    let names: &[&str] = if old.wasm_abi == 2 {
        &["robio.json", "client.html", "scenario.json", "game.wasm"]
    } else {
        &["robio.json", "client.html", "scenario.json"]
    };
    let mut original = Vec::new();
    for name in names {
        let path = root.join(name);
        ensure!(
            path.symlink_metadata()?.is_file(),
            "expected a regular {name}"
        );
        original.push(project::read_bounded(&path, 8 * 1024 * 1024)?);
    }
    let mut manifest: Value = serde_json::from_slice(&original[0])?;
    let before = old.contract().hex();
    ensure!(old.seats >= 2, "expected a multiplayer project");
    let standard_rate = old.tick_hz == 30;
    #[cfg(feature = "wasm")]
    let standard_rate = standard_rate || old.command[0] == "robio:wasm";
    let standard = old.wasm_abi == 1 && manifest["layout"] == layout(old.seats)? && standard_rate;
    #[cfg(feature = "wasm")]
    let standard = standard
        || (old.wasm_abi == 2
            && manifest["layout"] == crate::wasm::loadout::spec(old.seats, old.tick_hz)?["layout"]);
    let baseline = |seats| {
        #[cfg(feature = "wasm")]
        if old.wasm_abi == 2 {
            return crate::wasm::loadout::scenario(seats, old.tick_hz);
        }
        #[cfg(feature = "wasm")]
        if old.command[0] == "robio:wasm" {
            return crate::wasm::opening(seats, old.tick_hz);
        }
        scenario(seats)
    };
    ensure!(
        standard || replacement.is_some(),
        "custom layout or tick rate. Declare perSeat on each roster field and supply --scenario FILE for the new capacity"
    );
    let index = old
        .command
        .iter()
        .position(|v| v == "--players")
        .context("missing --players argument")?
        + 1;
    ensure!(
        old.command.get(index) == Some(&old.seats.to_string()),
        "correct the worker capacity before resizing"
    );
    if n == old.seats {
        return Ok(json!({"ok":true,"changed":false,"seats":n,"contractId":before}));
    }
    let previous = serde_json::from_slice::<Value>(&original[2])?;
    let custom = previous != baseline(old.seats);
    #[cfg(feature = "wasm")]
    let custom = custom
        && !(old.wasm_abi == 1
            && old.command[0] == "robio:wasm"
            && crate::wasm::starter(&previous, old.seats, old.tick_hz));
    ensure!(
        !custom || reset_scenario || replacement.is_some(),
        "custom scenario detected. Supply --scenario FILE for the new capacity or --reset-scenario for the standard FPS fixture. Both back up your assertions."
    );
    manifest["command"][index] = json!(n.to_string());
    let mut updated_fields = 0;
    for key in ["input", "view"] {
        for section in ["fields", "repeat"] {
            if let Some(fields) = manifest["layout"]
                .get_mut(key)
                .and_then(|r| r.get_mut(section))
                .and_then(Value::as_array_mut)
            {
                for field in fields {
                    if let Some(count) = field["perSeat"].as_u64() {
                        field["count"] = json!(count * u64::from(n));
                        updated_fields += 1;
                    }
                }
            }
        }
    }
    ensure!(
        updated_fields > 0 || old.wasm_abi == 2,
        "declare perSeat for the FPS layout fields that scale with capacity"
    );
    manifest["seats"] = json!(n);
    let id = project::compile(&manifest)?.contract().hex();
    let client = std::str::from_utf8(&original[1])?;
    let marker = format!("const robioContractId = \"{before}\" // robio:contract");
    ensure!(
        client.matches(&marker).count() == 1,
        "expected one current browser contract marker. Review client.html before resizing."
    );
    let fixture = if let Some(path) = replacement {
        let bytes = project::read_bounded(path, 1024 * 1024)?;
        let cases: Vec<crate::live::Case> = serde_json::from_slice(&bytes)?;
        let spec = project::compile(&manifest)?;
        let count = usize::from(n);
        ensure!(!cases.is_empty(), "empty replacement scenario");
        for case in cases {
            ensure!(
                case.inputs.len() <= count && case.expect.len() <= count,
                "scenario has more players than the requested capacity"
            );
            for input in &case.inputs {
                if !input.is_empty() {
                    spec.layout.input(input)?;
                }
            }
            if let Some(view) = &spec.layout.view {
                for expected in case.expect.iter().flatten().chain(&case.expect_all) {
                    view.check(expected)
                        .context("scenario view does not match the new roster")?;
                }
            }
        }
        String::from_utf8(bytes)?
    } else {
        baseline(n).to_string()
    };
    let updated = [
        format!("{manifest:#}\n"),
        client.replace(&marker, &marker.replace(&before, &id)),
        fixture,
    ];
    let backup = root.join(format!(
        "scenario.{before}.{}.json",
        &blake3::hash(&original[2]).to_hex()[..12]
    ));
    let stage = release::Stage::create(&root.join(".robio-resize"))?;
    for ((name, data), bytes) in names.iter().zip(updated).zip(&original) {
        let path = stage.path().join(name);
        fs::write(&path, data)?;
        fs::set_permissions(&path, root.join(name).metadata()?.permissions())?;
        let prev = stage.path().join(format!("{name}.prev"));
        fs::write(&prev, bytes)?;
        fs::set_permissions(&prev, root.join(name).metadata()?.permissions())?;
    }
    #[cfg(feature = "wasm")]
    if old.wasm_abi == 2 {
        // The generated worker has capacity-specific types. Stage its rebuild
        // with the edited client and manifest so a compiler failure changes nothing.
        ensure!(
            root.join("game.rs").symlink_metadata()?.is_file(),
            "expected a regular game.rs"
        );
        let source = project::read_bounded(&root.join("game.rs"), 1 << 20)?;
        fs::write(stage.path().join("game.rs"), &source)?;
        fs::write(stage.path().join("game.wasm.prev"), &original[3])?;
        fs::set_permissions(
            stage.path().join("game.wasm.prev"),
            root.join("game.wasm").metadata()?.permissions(),
        )?;
        crate::wasm::build(stage.path())?;
        project::load(stage.path())?;
        ensure!(
            project::read_bounded(&root.join("game.rs"), 1 << 20)? == source,
            "game.rs changed during resize"
        );
    }
    // Validate the generated contract without requiring copies of user assets.
    let mut browser = project::manifest(stage.path())?;
    browser.assets.clear();
    crate::assets::Client::load(stage.path(), &browser)?;
    for (name, bytes) in names.iter().zip(&original) {
        ensure!(
            project::read_bounded(&root.join(name), bytes.len())? == *bytes,
            "{name} changed during resize"
        );
    }
    if custom {
        if backup.try_exists()? {
            ensure!(
                project::read_private(&backup, original[2].len())? == original[2],
                "scenario backup collision"
            );
        } else {
            release::create(&backup, &original[2], 0o600)?;
        }
    }
    for (i, name) in names.iter().enumerate() {
        if let Err(err) = fs::rename(stage.path().join(name), root.join(name)) {
            for prev in &names[..i] {
                fs::rename(stage.path().join(format!("{prev}.prev")), root.join(prev))?;
            }
            return Err(err.into());
        }
    }
    Ok(
        json!({"ok":true,"changed":true,"previousSeats":old.seats,"seats":n,"contractId":id,"scenarioBackup":custom.then_some(backup),"next":["robio","preflight",root,"--json"]}),
    )
}
