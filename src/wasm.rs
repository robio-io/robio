// SPDX-License-Identifier: MPL-2.0
//! Rust/WASM starter for the Fluxyard FPS.
mod compiler;
mod runtime;

use crate::{project, release};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const MAX_MODULE: usize = 2 << 20;

pub fn build(root: &Path) -> Result<Value> {
    compiler::compile(root)
}
pub fn run(n: u8, fill: bool) -> Result<()> {
    runtime::serve(n, fill)
}

pub fn resolve(root: &Path, p: &mut project::Project) -> Result<()> {
    ensure!(
        p.protocol == 2 && !p.presence && p.seats >= 2 && p.tick_hz >= 30,
        "invalid Fluxyard manifest"
    );
    ensure!(
        p.worker_files == ["game.wasm"]
            && p.checkpoint
                .as_ref()
                .is_some_and(|c| c.files == ["game.wasm"]),
        "bind the game.wasm worker and checkpoint files"
    );
    let args = &p.command[1..];
    let args = args.strip_prefix(&["--fill".to_owned()]).unwrap_or(args);
    ensure!(
        args == ["--players", &p.seats.to_string()],
        "expected [--fill] --players matching seats"
    );
    let module = project::read_bounded(&root.join("game.wasm"), MAX_MODULE)
        .context("run robio wasm-build")?;
    if root.join("game.rs").try_exists()? {
        let src = project::read_bounded(&root.join("game.rs"), 1 << 20)?;
        ensure!(
            module.ends_with(&compiler::stamp(&src)),
            "game.rs changed. Run robio wasm-build"
        );
    }
    p.command[0] = std::env::current_exe()?
        .to_str()
        .context("expected UTF-8 CLI path")?
        .into();
    p.command.insert(1, "__wasm".into());
    Ok(())
}

// Independent first volley. Keep the agent's longer fixture for the original arena.
pub fn opening(n: u8, hz: u8) -> Value {
    if n == 12 && hz == 30 {
        return serde_json::from_str(include_str!("../examples/fluxyard/scenario.json")).unwrap();
    }
    let mut view = Vec::new();
    for i in 0..n {
        let pair = u16::from(i / 2);
        let y = if n <= 12 {
            [500, 360, 640, 220, 780, 900][pair as usize]
        } else if pair == 0 {
            500
        } else {
            let spacing = 64 + ((pair - 1) / 2) * 400 / (u16::from(n).div_ceil(2) / 2);
            if pair % 2 == 1 {
                500 - spacing
            } else {
                500 + spacing
            }
        };
        for v in [
            if i % 2 == 0 { 110u16 } else { 890 },
            y,
            180 * u16::from(i % 2),
        ] {
            view.extend(v.to_le_bytes())
        }
        view.extend([
            if i < 2 { 75 } else { 100 },
            0,
            0,
            if i < 2 { 4 } else { 0 },
        ]);
    }
    for _ in 0..n {
        view.extend([1, 0])
    }
    view.extend([0, 0]);
    view.extend((if hz == 30 { 2699u16 } else { 2700 }).to_le_bytes());
    view.extend([0; 4]);
    for x in [110u16, 890] {
        view.extend(x.to_le_bytes());
        view.extend([244, 1, 255]);
    }
    view.extend([200, 0, 0, 2, 0, 2, 0]);
    view.extend([0; 8]);
    json!([{"tick":1,"inputs":[[16,1,0],[16,1,0]],"expectAll":view}])
}

/// Like the other init examples, accept an existing project directory and
/// create missing parents. Validate the entire example before adding files.
pub fn init(dest: &Path) -> Result<Value> {
    fs::create_dir_all(dest)?;
    let stage = release::Stage::create(&dest.join(".robio-fps"))?;
    let mut report = write_game(stage.path(), dest, 12, 60)?;
    let mut files = fs::read_dir(stage.path())?
        .map(|file| Ok(file?.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.sort();
    for name in &files {
        let path = dest.join(name);
        ensure!(
            matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
            "{} already exists",
            path.display()
        );
    }
    for name in &files {
        release::exclusive_move(&stage.path().join(name), &dest.join(name))?;
    }
    report["files"] = json!(
        files
            .iter()
            .map(|n| n.to_string_lossy())
            .collect::<Vec<_>>()
    );
    Ok(report)
}

pub fn new_game(dest: &Path, n: u8, hz: u8) -> Result<Value> {
    let stage = release::Stage::create(dest)?;
    let report = write_game(stage.path(), dest, n, hz)?;
    stage.finish(dest)?;
    Ok(report)
}

fn write_game(root: &Path, dest: &Path, n: u8, hz: u8) -> Result<Value> {
    let mut spec: Value = serde_json::from_str(include_str!("../examples/fluxyard/robio.json"))?;
    spec["command"] = json!(["robio:wasm", "--fill", "--players", n.to_string()]);
    spec["checkpoint"]["files"] = json!(["game.wasm"]);
    if crate::process::isolation::required() {
        spec["isolate"] = json!(true);
    }
    spec["workerFiles"] = json!(["game.wasm"]);
    spec["seats"] = json!(n);
    spec["tickHz"] = json!(hz);
    for field in spec["layout"]["view"]["fields"].as_array_mut().unwrap() {
        if let Some(k) = field["perSeat"].as_u64() {
            field["count"] = json!(k * u64::from(n));
        }
    }
    let id = project::compile(&spec)?.contract().hex();
    let client = include_str!("../examples/fluxyard/client.html")
        .replace("392c7cc15eab7f6702f47bab0ae30dee", &id);
    let guide = "# Fluxyard • Relay 09\n\nRun `robio play`. Move with WASD, click for mouse look and fire. Stand on the green rail for double damage. Bots fill idle seats. Stop the server before running `robio resize --players 8`.\n\nEdit game.rs, then run `robio wasm-build`, `robio test --wire` and `robio play`. Only build trusted sources. The first rebuild downloads a verified compiler. The bundled module works offline.\n\nRun `robio preflight` and `robio deploy --check`. Invited developers can run `robio deploy`, approve in the browser and share the private game link. See AGENTS.md for the full guide.\n";
    fs::write(root.join("robio.json"), serde_json::to_vec_pretty(&spec)?)?;
    fs::write(
        root.join("scenario.json"),
        serde_json::to_vec(&opening(n, hz))?,
    )?;
    fs::write(root.join("client.html"), client)?;
    fs::write(
        root.join("game.rs"),
        include_str!("../examples/fluxyard/game.rs"),
    )?;
    fs::write(root.join("README.md"), guide)?;
    fs::write(root.join("AGENTS.md"), include_str!("../docs/new-game.md"))?;
    fs::write(
        root.join("ROBIO-EXAMPLES-LICENSE.txt"),
        include_str!("../examples/LICENSE"),
    )?;
    // Ship the reproducible starter module so the first match also works offline.
    // resolve() checks its source stamp before the project is committed.
    let module = include_bytes!("../examples/fluxyard/game.wasm");
    fs::write(root.join("game.wasm"), module)?;
    let p = project::load(root)?;
    crate::assets::Client::load(root, &p)?;
    Ok(
        json!({"ok":true,"example":"fluxyard","directory":dest,"seats":n,"tickHz":hz,"contractId":id,
        "stage":"starter","workerBytes":module.len(),"next":["robio","play",dest]}),
    )
}
