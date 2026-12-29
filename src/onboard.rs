// SPDX-License-Identifier: MPL-2.0
//! Local project discovery and sidecar generation. Never execute a discovered project.
use crate::project;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

const SIDECAR: &str = "robio-game";

pub fn discover(root: &Path) -> PathBuf {
    if root.join("robio.json").exists() || !root.join(SIDECAR).join("robio.json").exists() {
        root.to_owned()
    } else {
        root.join(SIDECAR)
    }
}

pub fn inspect(root: &Path) -> Result<Value> {
    ensure!(root.is_dir(), "expected a project directory");
    let mut stack = vec![(root.to_owned(), 0usize)];
    let mut engines = BTreeSet::new();
    let mut candidates = BTreeSet::new();
    let mut scanned = 0;
    let mut limited = false;
    'scan: while let Some((dir, level)) = stack.pop() {
        for entry in fs::read_dir(dir)? {
            if scanned >= 4096 {
                limited = true;
                break 'scan;
            }
            scanned += 1;
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.starts_with('.') || kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                if matches!(
                    name.as_str(),
                    "target"
                        | "node_modules"
                        | "build"
                        | "dist"
                        | "vendor"
                        | "library"
                        | "temp"
                        | "logs"
                        | "binaries"
                        | "deriveddatacache"
                        | "intermediate"
                        | "__pycache__"
                ) {
                    continue;
                }
                if level < 6 {
                    stack.push((entry.path(), level + 1))
                } else {
                    limited = true;
                }
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let signal = match name.as_str() {
                "project.godot" => Some("Godot"),
                "projectversion.txt"
                    if entry
                        .path()
                        .parent()
                        .and_then(Path::file_name)
                        .is_some_and(|s| s == "ProjectSettings") =>
                {
                    Some("Unity")
                }
                "package.json" | "index.html" => Some("Web or JavaScript"),
                "cargo.toml" => Some("Rust"),
                _ if name.ends_with(".swift") => Some("Swift"),
                "pyproject.toml" | "requirements.txt" => Some("Python"),
                _ if name.ends_with(".uproject") => Some("Unreal"),
                _ => None,
            };
            if let Some(engine) = signal {
                engines.insert(engine);
            }
            if (signal.is_some()
                || name == "robio.json"
                || name.contains("player")
                || name.contains("network")
                || name.contains("gameplay")
                || name.contains("simulation")
                || name.contains("rules"))
                && candidates.len() < 64
            {
                candidates.insert(entry.path().strip_prefix(root)?.to_owned());
            }
        }
    }
    let dir = discover(root);
    let configured = dir.join("robio.json").is_file();
    let next = if configured {
        json!(["robio", "check", dir, "--json"])
    } else {
        json!(["robio", "integrate", root, "--json"])
    };
    Ok(
        json!({"ok":true,"directory":root,"configured":configured,"project":configured.then_some(dir),
        "signals":engines,"candidates":candidates,"scannedEntries":scanned,"truncated":limited,
        "executedProject":false,"next":next}),
    )
}

pub fn doctor(root: &Path) -> Result<Value> {
    ensure!(root.is_dir(), "expected a directory");
    let dir = discover(root);
    let python=Command::new("python3").args(["-I","-S","-c","import sys; print('.'.join(map(str,sys.version_info[:3]))); sys.exit(sys.version_info < (3,9))"])
        .output().ok().filter(|r|r.status.success()).map(|r|String::from_utf8_lossy(&r.stdout).trim().to_owned());
    let mut issues = Vec::new();
    let mut warnings = Vec::new();
    let browser = crate::conformance::browser_executable();
    if browser.is_none() {
        warnings.push("Browser validation needs Chrome or Chromium in /Applications on macOS or /usr/bin on Linux. Local play can use another browser.");
    }
    let project = if dir.join("robio.json").exists() {
        match project::load(&dir) {
            Ok(p) => {
                if Path::new(&p.command[0]).ends_with("python3") && python.is_none() {
                    issues.push("The starter requires Python 3.9+.".to_string());
                }
                if !dir.join("scenario.json").is_file() {
                    warnings.push("Add a scenario.json before running robio test.");
                }
                match crate::assets::Client::load(&dir, &p) {
                    Ok(None) => warnings
                        .push("No browser client. Connect your own binary WebSocket client."),
                    Ok(Some(_)) => (),
                    Err(err) => issues.push(format!("{err:#}")),
                }
                Some(
                    json!({"directory":dir,"workerIsolation":p.isolated(),"seats":p.seats,"presence":p.presence,"protocol":p.protocol,"tickHz":p.tick_hz,
                    "checkpoint":p.checkpoint,"assetCount":p.assets.len(),"contractId":p.contract().hex(),"requireContract":p.require_contract,"maxViewPayloadBytesPerSecond":u64::from(p.seats)*u64::from(p.tick_hz)*8192}),
                )
            }
            Err(e) => {
                issues.push(format!("{e:#}"));
                None
            }
        }
    } else {
        if !cfg!(feature = "wasm") && python.is_none() {
            issues.push("Install Python 3.9+ for the bundled examples.".to_string());
        }
        None
    };
    let next = if !issues.is_empty() {
        json!(["robio", "docs", "troubleshooting"])
    } else if project.is_some() {
        json!(["robio", "test", dir, "--json"])
    } else {
        json!(["robio", "new", root.join("arena"), "--json"])
    };
    Ok(
        json!({"ok":issues.is_empty(),"code":if issues.is_empty(){"ready"}else{"diagnostics_failed"},
        "version":env!("CARGO_PKG_VERSION"),"os":std::env::consts::OS,"arch":std::env::consts::ARCH,
        "capabilities":{"schema":1,"wasm":cfg!(feature = "wasm"),
            "validationPolicy":crate::validation::POLICY,"browserLan":true,
            "nativeProtocol":2,"codecs":["rust","typescript"]},
        "browserValidation":{"detected":browser.is_some(),"executable":browser},
        "python":python,"project":project,"executedProject":false,"warnings":warnings,"issues":issues,"next":next,
        "worker":{"defaults":crate::process::worker::Limits::default(), "isolation":crate::process::isolation::description(),
            "defaultStepMs":crate::process::TIMEOUT.as_millis(),
            "sampledGroupLimits":crate::process::budget::description()},
        "limits":{"maxSeats":128,"maxTickHz":128,"maxInputBytes":512,"maxViewBytes":8192,
            "maxCheckpointBytes":1048576,"maxCheckpointFiles":128,"maxManifestBytes":16384,"maxScenarioBytes":1048576,"maxScenarioTicks":36000,"maxClientHtmlBytes":2097152}}),
    )
}

pub fn display_doctor(d: &Value) -> Result<()> {
    println!(
        "Robio {} · {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    if let Some(version) = d["python"].as_str() {
        println!("Python {version}");
    }
    for key in ["issues", "warnings"] {
        for message in d[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            println!("- {message}");
        }
    }
    if d["ok"] != true {
        println!("For help, run robio docs troubleshooting.");
        anyhow::bail!("Robio found a setup problem");
    }
    if d["project"].is_object() {
        println!(
            "Project loaded · {} seats · {} Hz",
            d["project"]["seats"], d["project"]["tickHz"]
        );
        println!("Run robio test in the project directory to check your game.");
    } else {
        println!(
            "Create your first game with robio new arena in a fresh directory. See robio docs new-game."
        );
        println!("Adding multiplayer to an existing game? Run robio docs agent.");
    }
    println!("Use robio doctor --json for full diagnostics or --report for a shareable summary.");
    Ok(())
}

/// Only allow fixed strings, counts and booleans. Even the reported Python
/// version can contain arbitrary data from a locally supplied executable.
pub fn report(diagnostics: Option<&Value>) -> Value {
    let Some(d) = diagnostics else {
        return json!({"ok":false,"code":"directory_unavailable","version":env!("CARGO_PKG_VERSION")});
    };
    json!({
        "ok":d["ok"]==true,
        "code":if d["ok"]==true {"ready"} else {"diagnostics_failed"},
        "version":env!("CARGO_PKG_VERSION"),"os":std::env::consts::OS,"arch":std::env::consts::ARCH,
        "pythonAvailable":d["python"].is_string(),
        "browserDetected":d["browserValidation"]["detected"]==true,
        "projectLoaded":d["project"].is_object(),
        "issues":d["issues"].as_array().map_or(0,Vec::len),
        "warnings":d["warnings"].as_array().map_or(0,Vec::len)
    })
}

pub fn transport(root: &Path, out: &Path) -> Result<Value> {
    let dir = discover(root);
    let project = project::manifest(&dir)?;
    let contract = project.contract().hex();
    let source = project::bind_transport(include_str!("../examples/client.js"), &project)?;
    crate::release::create(out, source.as_bytes(), 0o644)?;
    Ok(json!({"ok":true,"directory":dir,"out":out,"contractId":contract,"bytes":source.len()}))
}

pub fn integrate(root: &Path, example: &str) -> Result<Value> {
    fs::create_dir_all(root)?;
    let dir = root.join(SIDECAR);
    ensure!(
        !root.join("robio.json").try_exists()?,
        "project already configured. Run robio check"
    );
    if dir.try_exists()? {
        ensure!(
            dir.symlink_metadata()?.is_dir() && dir.join("robio.json").is_file(),
            "robio-game already exists. Existing files preserved"
        );
        let check = project::check(&dir)?;
        return Ok(
            json!({"ok":true,"created":false,"contractId":check["contractId"],"engineCodeModified":false,"directory":dir,"next":["robio","test",dir,"--json"]}),
        );
    }
    fs::create_dir(&dir)?;
    project::init(&dir, example)?;
    let project = project::manifest(&dir)?;
    let contract = project.contract().hex();
    let transport = project::bind_transport(include_str!("../examples/client.js"), &project)?;
    for (name, data) in [
        ("INTEGRATION.md", include_str!("../docs/integration.md")),
        ("AGENT-GUIDE.md", include_str!("../docs/agent.md")),
        ("PROTOCOL.md", include_str!("../docs/live.md")),
        ("LAYOUT.md", include_str!("../docs/layout.md")),
        (
            "robio.schema.json",
            include_str!("../docs/robio.schema.json"),
        ),
        ("transport.js", transport.as_str()),
        ("worker-loop.py", include_str!("../examples/loop.py")),
    ] {
        fs::File::create_new(dir.join(name))?.write_all(data.as_bytes())?;
    }
    Ok(
        json!({"ok":true,"created":true,"directory":dir,"example":example,"integrationGuide":dir.join("INTEGRATION.md"),"agentGuide":dir.join("AGENT-GUIDE.md"),"contractId":contract,
        "engineCodeModified":false,"next":["robio","test",dir,"--json"]}),
    )
}

pub fn prepare(root: &Path, example: Option<&str>) -> Result<PathBuf> {
    let dir = discover(root);
    if !dir.join("robio.json").try_exists()? {
        integrate(root, example.unwrap_or("duel"))?;
    } else if let Some(requested) = example {
        let current = project::manifest(&dir)?;
        ensure!(
            current.ruleset == requested,
            "this directory already contains a different project. Use robio start fresh-{requested} --example {requested} in a new directory, or omit --example to run the trusted existing project"
        );
    }
    let dir = discover(root);
    project::check(&dir).context("checking project before startup")?;
    Ok(dir)
}

pub fn host_project(root: &Path, example: Option<&str>) -> Result<PathBuf> {
    if let Some(id) = example {
        // Never start unknown code when the caller asked for a bundled starter.
        fs::DirBuilder::new().create(root).context(
            "choose a new game directory or omit --example to host an existing trusted project",
        )?;
        project::init(root, id)?;
        return Ok(root.to_owned());
    }
    Ok(discover(root))
}

pub fn open_local(link: &str) {
    if !link.starts_with("http://127.0.0.1:") {
        return;
    }
    open_browser(link);
}

pub(crate) fn open_browser(link: &str) {
    let opener = if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        "/usr/bin/xdg-open"
    };
    let url = link.to_owned();
    let _ = std::thread::Builder::new()
        .name("robio-browser".into())
        .spawn(move || {
            if !Command::new(opener)
                .arg(url)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
            {
                eprintln!("Open the printed link in your browser.");
            }
        });
}

// Ask the running controller for a guest code, just like robio invite.
// Never put it on a command line or the general stdout stream.
pub fn copy_invite(state: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("robio-invitation".into())
        .spawn(move || match write_invitation(&state) {
            Ok(true) => {
                eprintln!("Link copied. Send it privately. Guests open it in their browser.")
            }
            Ok(false) => {
                eprintln!("Invitation copied. Send it privately. Guests run robio join --open.")
            }
            Err(_) => {
                eprintln!("Clipboard unavailable. Use the printed link or invitation command.")
            }
        });
}

fn write_invitation(state: &Path) -> Result<bool> {
    let link = crate::live::control::drop_in(state)?;
    let invite = crate::live::guest::group(&link)?;
    let browser = invite["client"].as_str();
    let code = browser
        .or_else(|| invite["joinCode"].as_str())
        .context("no group invitation")?;
    copy_text(code)?;
    Ok(browser.is_some())
}

pub fn copy_text(code: &str) -> Result<()> {
    use std::process::Stdio;
    let mut command = if cfg!(target_os = "macos") {
        Command::new("/usr/bin/pbcopy")
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        Command::new("/usr/bin/wl-copy")
    } else {
        let mut cmd = Command::new("/usr/bin/xclip");
        cmd.args(["-selection", "clipboard"]);
        cmd
    };
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let sent = child
        .stdin
        .take()
        .context("missing clipboard input")?
        .write_all(code.as_bytes());
    ensure!(child.wait()?.success(), "clipboard unavailable");
    Ok(sent?)
}
