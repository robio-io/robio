// SPDX-License-Identifier: MPL-2.0
#![cfg(feature = "wasm")]
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::{fs, path::PathBuf, process::Command};

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "one-time managed toolchain download unless ROBIO_HOME has a cached copy"]
fn cli_only_fluxyard() {
    let tmp = std::env::temp_dir().join(format!("robio-fluxyard-{}", std::process::id()));
    fs::create_dir(&tmp).unwrap();
    let tmp = Temp(tmp);
    let run = |args: &[&str], ok: bool| {
        let output = Command::new(env!("CARGO_BIN_EXE_robio"))
            .current_dir(&tmp.0)
            .env("PATH", tmp.0.join("empty"))
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            ok,
            "{args:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let data: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(data["ok"], ok, "{data}");
        data
    };
    run(
        &["new", "arena", "--template", "fluxyard", "--hz", "30"],
        true,
    );
    let root = tmp.0.join("arena");
    assert!(!root.join("game.py").exists());
    let module = root.join("game.wasm");
    assert_eq!(module.metadata().unwrap().permissions().mode() & 0o111, 0);
    fs::set_permissions(&module, fs::Permissions::from_mode(0o700)).unwrap();
    run(
        &[
            "deploy",
            "arena",
            "--out",
            "export",
            "--site",
            "https://game.example",
            "--room",
            "https://room.example",
        ],
        true,
    );
    let exported = tmp.0.join("export/server");
    assert_eq!(
        exported
            .join("game.wasm")
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0
    );
    assert!(!exported.join("game.rs").exists());
    assert!(!exported.join("game.py").exists());
    assert_ne!(module.metadata().unwrap().permissions().mode() & 0o111, 0);
    assert_eq!(run(&["test", "arena", "--wire"], true)["checks"], 48);
    assert_eq!(
        run(&["test", "arena", "--checkpoint-at", "2"], true)["checkpoint"]["comparedViews"],
        408
    );
    run(&["preflight", "arena"], true);
    let check = run(&["deploy", "arena", "--check"], true);
    assert_eq!(check["uploaded"], false);
    let bundled = fs::read(&module).unwrap();
    run(&["wasm-build", "arena"], true);
    assert_eq!(fs::read(&module).unwrap(), bundled);
    run(&["test", "arena", "--wire", "--isolate"], true);
    run(&["resize", "arena", "--players", "8"], true);
    run(&["test", "arena", "--wire"], true);
    let original = fs::read(root.join("game.wasm")).unwrap();
    let source = fs::read_to_string(root.join("game.rs")).unwrap();
    fs::write(root.join("game.rs"), "not a program").unwrap();
    run(&["wasm-build", "arena"], false);
    assert_eq!(fs::read(root.join("game.wasm")).unwrap(), original);
    assert!(
        run(&["check", "arena"], false)["message"]
            .as_str()
            .unwrap()
            .contains("wasm-build")
    );
    fs::write(root.join("game.rs"), source + "\n// Rebuild\n").unwrap();
    run(&["wasm-build", "arena"], true);
    run(&["test", "arena"], true);
    assert_ne!(fs::read(root.join("game.wasm")).unwrap(), original);
}

#[test]
fn offline_default_fps_and_cloud_check() {
    let root = Temp(std::env::temp_dir().join(format!("robio-fps-default-{}", std::process::id())));
    fs::create_dir(&root.0).unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_robio"))
            .env("PATH", root.0.join("empty"))
            .env("ROBIO_HOME", root.0.join("private"))
            .current_dir(&root.0)
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(output.status.success(), "{args:?} {report}");
        report
    };
    for (n, args) in [
        vec!["new", "arena"],
        vec!["new", "other", "--template", "fps", "--players", "8"],
    ]
    .iter()
    .enumerate()
    {
        let created = run(args);
        assert_eq!(created["tickHz"], 60);
        assert_eq!(created["seats"], [12, 8][n]);
        let dir = root.0.join(args[1]);
        assert!(dir.join("game.rs").is_file() && dir.join("game.wasm").is_file());
        assert!(!dir.join("game.py").exists());
        assert_eq!(
            run(&["test", args[1], "--wire"])["wire"]["allPrivateViewsVerified"],
            true
        );
    }
    assert_eq!(run(&["deploy", "arena", "--check"])["uploaded"], false);
    let nested = run(&["init", "missing/child", "--example", "fps"]);
    assert_eq!(nested["tickHz"], 60);
    assert!(root.0.join("missing/child/game.wasm").is_file());
    let existing = root.0.join("occupied");
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("game.rs"), "keep").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_robio"))
        .current_dir(&root.0)
        .args(["init", "occupied", "--example", "fps", "--json"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert_eq!(
        fs::read_to_string(existing.join("game.rs")).unwrap(),
        "keep"
    );
    assert_eq!(fs::read_dir(existing).unwrap().count(), 1);
    assert_eq!(run(&["new", "fast", "--hz", "128"])["tickHz"], 128);
}

fn probe_project(name: &str) -> Temp {
    let dir = Temp(std::env::temp_dir().join(format!("robio-{name}-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    probe(&dir, &["new", "arena"], true);
    dir
}

fn probe(root: &Temp, args: &[&str], ok: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_robio"))
        .env("ROBIO_HOME", root.0.join("private"))
        .current_dir(&root.0)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.success(), ok, "{args:?} {report}");
    assert_eq!(report["ok"], ok);
    report
}

#[test]
fn wasm_contract_rejects_fourth_byte_even_with_updated_client() {
    let root = probe_project("layout-gate");
    let dir = root.0.join("arena");
    let path = dir.join("robio.json");
    let mut spec: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let original = spec["layout"]["input"].clone();
    spec["ruleset"] = serde_json::json!("arena-v2");
    let client = dir.join("client.html");
    let text = fs::read_to_string(&client).unwrap();
    // Recreate the original v0.1.9 non-presence manifest and client together.
    spec.as_object_mut().unwrap().remove("presence");
    let marker = text
        .lines()
        .find_map(|line| line.strip_prefix("const robioContractId = \""))
        .unwrap()
        .split('"')
        .next()
        .unwrap();

    assert!(text.contains("const intent=[bits,life&255,life>>8]"));
    let scenario = dir.join("scenario.json");
    let mut cases: Value = serde_json::from_slice(&fs::read(&scenario).unwrap()).unwrap();
    for case in cases.as_array_mut().unwrap() {
        for input in case["inputs"].as_array_mut().unwrap() {
            let bytes = input.as_array_mut().unwrap();
            if !bytes.is_empty() {
                bytes.push(Value::from(0));
            }
        }
    }
    fs::write(scenario, cases.to_string()).unwrap();
    // Contract from the original reproduction, with coordinated browser and worker layouts.
    fs::write(
        &client,
        text.replace(marker, "f21e50f4a80e57686c4fdd11e885b817")
            .replace(
                "const intent=[bits,life&255,life>>8]",
                "const intent=[bits,life&255,life>>8,0]",
            ),
    )
    .unwrap();
    let mut extended = original.clone();
    extended["fields"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"name":"weapon","type":"u8","max":4}));
    let mut variable = original;
    variable["repeat"] = serde_json::json!([{"name":"weapon","type":"u8"}]);
    variable["maxRows"] = serde_json::json!(1);
    for input in [Some(extended), Some(variable), None] {
        if let Some(record) = input {
            spec["layout"]["input"] = record;
        } else {
            spec["layout"].as_object_mut().unwrap().remove("input");
        }
        fs::write(&path, spec.to_string()).unwrap();
        for args in [
            &["check", "arena"][..],
            &["test", "arena", "--wire"],
            &["preflight", "arena"],
            &["deploy", "arena", "--check"],
            &["conformance", "arena"],
        ] {
            let r = probe(&root, args, false);
            assert!(r["message"].as_str().unwrap().contains("FPS001"), "{r}");
        }
    }
}

#[test]
fn starter_and_legacy_scenarios_cannot_replace_the_probe() {
    let root = probe_project("fixture-gate");
    let path = root.0.join("arena/scenario.json");
    let mut cases: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let r = probe(&root, &["preflight", "arena"], true);
    assert_eq!(r["starterScenario"], true);
    assert!(r["scenario"]["ticks"].as_u64().unwrap() > 60);
    assert_eq!(r["conformance"]["worker"], "passed");
    cases.as_array_mut().unwrap().truncate(1);
    fs::write(&path, cases.to_string()).unwrap();
    let old = probe(&root, &["preflight", "arena"], true);
    assert_eq!(old["starterScenario"], true);
    assert_eq!(old["scenario"]["ticks"], 1);
    assert_eq!(old["conformance"]["gameplay"]["ticks"], 88);
    assert_eq!(old["conformance"]["gameplay"]["botHandoff"], true);
    assert!(!old["warnings"].as_array().unwrap().is_empty());
    probe(&root, &["resize", "arena", "--players", "8"], true);
    for (n, hz) in [(2, 30), (3, 31), (8, 47), (12, 61), (13, 90), (16, 128)] {
        let name = format!("arena-{n}");
        probe(
            &root,
            &[
                "new",
                &name,
                "--players",
                &n.to_string(),
                "--hz",
                &hz.to_string(),
            ],
            true,
        );
        probe(&root, &["test", &name], true);
    }
}

// Runs in the browser CI job. No skip or success fallback in the release path.
#[test]
#[ignore = "requires Chrome/Chromium"]
fn browser_controls_gate() {
    let root = probe_project("controls-gate");
    let path = root.0.join("arena/client.html");
    let original = fs::read_to_string(&path).unwrap();
    fs::write(&path, original.replace("FLUXYARD", "ORBIT")).unwrap();
    assert_eq!(
        probe(&root, &["conformance", "arena"], true)["browser"],
        "controls-passed"
    );
    let checked = probe(&root, &["deploy", "arena", "--check"], true);
    assert_eq!(checked["conformance"]["browser"], "controls-passed");
    fs::write(
        &path,
        original.replace("const intent=[bits,", "const intent=[bits&~16,"),
    )
    .unwrap();
    let r = probe(&root, &["conformance", "arena"], false);
    assert!(
        r["message"].as_str().unwrap().contains("Space press"),
        "{r}"
    );
    let broken = original.replace(
        "const intent=[bits,life&255,life>>8]",
        "const intent=[0,life&255,life>>8]",
    );
    assert_ne!(original, broken);
    fs::write(&path, broken).unwrap();
    // Leaving an apparently correct expression in a comment cannot satisfy this test.
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .and_then(|mut f| {
            use std::io::Write;
            writeln!(f, "<!-- const intent=[bits,life&255,life>>8] -->")
        })
        .unwrap();
    for args in [
        &["preflight", "arena"][..],
        &["test", "arena", "--wire"],
        &["deploy", "arena", "--check", "--no-optimize"],
        &["publish", "arena", "--out", "bad"],
    ] {
        let r = probe(&root, args, false);
        assert!(r["message"].as_str().unwrap().contains("KeyW press"), "{r}");
        assert!(!root.0.join("bad").exists());
    }
    fs::remove_file(root.0.join("arena/scenario.json")).unwrap();
    let r = probe(&root, &["conformance", "arena"], false);
    assert!(r["message"].as_str().unwrap().contains("KeyW press"), "{r}");
}

#[test]
fn checked_bindings_cannot_turn_off_fps_actions() {
    let root = probe_project("binding-gate");
    let path = root.0.join("arena/robio.json");
    let mut spec: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let forward = serde_json::json!({"code":"KeyI","press":[1,1,0],"release":[0,1,0]});
    let fire = serde_json::json!({"code":"KeyF","press":[16,1,0],"release":[0,1,0]});
    for invalid in [
        serde_json::json!([forward]),
        serde_json::json!([forward, forward]),
        serde_json::json!([forward,fire,{"code":"KeyA","press":[0,1,0],"release":[0,1,0]}]),
    ] {
        spec["bindings"] = invalid;
        fs::write(&path, spec.to_string()).unwrap();
        probe(&root, &["check", "arena"], false);
    }
    spec["bindings"] = serde_json::json!([forward, fire]);
    fs::write(&path, spec.to_string()).unwrap();
    probe(&root, &["check", "arena"], true);
    spec["requireContract"] = false.into();
    fs::write(&path, spec.to_string()).unwrap();
    probe(&root, &["check", "arena"], false);
}

#[test]
#[ignore = "requires Chrome/Chromium"]
fn custom_python_controls_and_private_views() {
    let root = probe_project("python-gate");
    probe(&root, &["new", "custom", "--template", "duel"], true);
    let path = root.0.join("custom/robio.json");
    let page = root.0.join("custom/client.html");
    let mut spec: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    spec["requireContract"] = true.into();
    spec["bindings"] = serde_json::json!([
        {"code":"KeyI","press":[1,1,0,1,0],"release":[0,1,0,1,0]},
        {"code":"KeyF","press":[16,1,0,1,0],"release":[0,1,0,1,0]}]);
    fs::write(&path, spec.to_string()).unwrap();
    let client = fs::read_to_string(&page)
        .unwrap()
        .replace("KeyW", "KeyI")
        .replace("Space", "KeyF")
        .replace("if (bits && displayed", "if (displayed");
    fs::write(&page, &client).unwrap();
    fs::remove_file(root.0.join("custom/scenario.json")).unwrap();
    let result = probe(&root, &["deploy", "custom", "--check"], false);
    assert_eq!(result["verified"], false);
    assert_eq!(result["code"], "coverage_missing");
    assert!(
        result["missing"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("gameplaySpecification"))
    );
    let r = &result["conformance"];
    assert_eq!(r["profile"], "worker-v1");
    assert_eq!(r["browser"], "controls-passed");
    assert_eq!(r["checks"]["checkpoint"], true);
    assert_eq!(r["checks"]["actionEffect"], true);
    assert_eq!(r["bindings"], serde_json::json!(["KeyI", "KeyF"]));
    assert_eq!(r["checks"]["effects"], 2);
    let worker = root.0.join("custom/game.py");
    let source = fs::read_to_string(&worker).unwrap();
    fs::write(&worker, source.replace("if keys & 16 and", "if False and")).unwrap();
    let ignored = probe(&root, &["conformance", "custom"], false);
    assert!(
        ignored["message"]
            .as_str()
            .unwrap()
            .contains("KeyF had no observable effect"),
        "{ignored}"
    );
    fs::write(&worker, source).unwrap();
    fs::write(&page, client.replace("send([bits,", "send([0,")).unwrap();
    let bad = probe(&root, &["conformance", "custom"], false);
    assert!(
        bad["message"].as_str().unwrap().contains("KeyI press"),
        "{bad}"
    );
    spec["bindings"] = serde_json::json!([]);
    fs::write(&path, spec.to_string()).unwrap();
    let missing = probe(&root, &["deploy", "custom", "--check"], false);
    assert!(
        missing["message"]
            .as_str()
            .unwrap()
            .contains("need keyboard bindings"),
        "{missing}"
    );
}
