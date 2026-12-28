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
