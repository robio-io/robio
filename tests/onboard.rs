// SPDX-License-Identifier: MPL-2.0
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const CLI: &str = env!("CARGO_BIN_EXE_robio");

#[test]
fn plain_guides_allow_the_reader_to_stop_early() {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    for topic in ["agent", "protocol"] {
        let (reader, writer) = UnixStream::pair().unwrap();
        drop(reader);
        let result = Command::new(CLI)
            .args(["docs", topic])
            .stdout(OwnedFd::from(writer))
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(result.stderr.is_empty(), "{result:?}");
    }
}

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("robio project {name} {}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn run(root: &Path, args: &[&str], success: bool) -> Value {
    let out = Command::new(CLI)
        .env("ROBIO_HOME", root.join(".robio"))
        .current_dir(root)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.success(), success, "{out:?}");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], success);
    v
}

#[test]
fn doctor_distinguishes_capabilities_from_browser_detection_and_verification() {
    let tmp = Temp::new("doctor capabilities");
    let d = run(&tmp.0, &["doctor"], true);
    assert_eq!(d["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(d["executedProject"], false);
    assert_eq!(
        d["capabilities"],
        json!({
            "schema":1,"wasm":cfg!(feature = "wasm"),"validationPolicy":"robio-e2e-v2",
            "browserLan":true,"nativeProtocol":2,"codecs":["rust","typescript"]
        })
    );
    assert_eq!(d["next"], json!(["robio", "new", "./arena", "--json"]));
    let browser = &d["browserValidation"];
    assert_eq!(browser["detected"], browser["executable"].is_string());
    if browser["detected"] == false {
        assert!(
            d["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str().unwrap().contains("Chrome"))
        );
    }
    let report = run(&tmp.0, &["doctor", "--report"], true);
    assert_eq!(report["browserDetected"], browser["detected"]);
    assert!(report.get("browserValidation").is_none());
    assert!(d.get("verified").is_none());
}

#[test]
fn discovery_and_scaffolding_preserve_the_engine_and_are_idempotent() {
    let tmp = Temp::new("existing");
    let root = &tmp.0;
    fs::write(root.join("project.godot"), "game").unwrap();
    fs::write(root.join("player.gd"), "engine").unwrap();
    symlink(root, root.join("cycle")).unwrap();
    fs::create_dir(root.join(".private")).unwrap();
    fs::write(root.join(".private/secret-player.json"), "").unwrap();
    let found = run(root, &["inspect"], true);
    assert_eq!(found["signals"], json!(["Godot"]));
    assert_eq!(found["candidates"].as_array().unwrap().len(), 2);
    let initial = run(root, &["integrate", "--example", "ctf"], true);
    assert_eq!(initial["created"], true);
    let rules = root.join("robio-game/game.py");
    let adapter = root.join("robio-game/worker-loop.py");
    assert_eq!(
        fs::read(&adapter).unwrap(),
        include_bytes!("../examples/loop.py")
    );
    fs::write(&adapter, "local changes").unwrap();
    let before = fs::read(&rules).unwrap();
    let existing = run(root, &["integrate"], true);
    assert_eq!(existing["created"], false);
    assert_eq!(fs::read_to_string(adapter).unwrap(), "local changes");
    assert_eq!(existing["contractId"], initial["contractId"]);
    assert_eq!(fs::read(&rules).unwrap(), before);
    assert_eq!(fs::read(root.join("player.gd")).unwrap(), b"engine");
    assert_eq!(run(root, &["check"], true)["seats"], 12);
    let report = run(root, &["doctor"], true);
    assert_eq!(report["project"]["tickHz"], 30);
    assert_eq!(report["worker"]["defaultStepMs"], 5000);
    assert_eq!(
        report["worker"]["sampledGroupLimits"]["sampleIntervalMs"],
        100
    );
    assert_eq!(run(root, &["test"], true)["checks"], 12);
    assert!(root.join("robio-game/INTEGRATION.md").is_file());
}

#[test]
fn generated_schema_and_runtime_agree_on_tick_limit() {
    let tmp = Temp::new("tick-limit");
    let root = &tmp.0;
    run(root, &["integrate", "--example", "ctf"], true);
    let dir = root.join("robio-game");
    let schema: Value =
        serde_json::from_slice(&fs::read(dir.join("robio.schema.json")).unwrap()).unwrap();
    let properties = &schema["properties"];
    let limit = &run(root, &["doctor"], true)["limits"]["maxTickHz"];
    assert_eq!(limit, 128);
    assert_eq!(&properties["tickHz"]["maximum"], limit);
    assert_eq!(
        &properties["layout"]["properties"]["idleSnapshots"]["properties"]["everyTicks"]["maximum"],
        limit
    );
    let path = dir.join("robio.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    // A rate change invalidates the starter's browser contract. Validate the
    // manifest through the codec before checking any generated client.
    for (rate, ok) in [(128, true), (129, false)] {
        manifest["tickHz"] = json!(rate);
        fs::write(&path, manifest.to_string()).unwrap();
        let report = run(root, &["codec"], ok);
        if !ok {
            assert!(report["message"].as_str().unwrap().contains("tickHz"));
        }
    }
}

#[test]
fn static_inspection_never_launches_game_and_invalid_manifests_fail_closed() {
    let tmp = Temp::new("static");
    let root = &tmp.0;
    let mut v = json!({"seats":1,"protocol":1,"tickHz":0,"command":["python3","-c","open('executed','w')"]});
    let path = root.join("robio.json");
    fs::write(&path, v.to_string()).unwrap();
    for op in ["inspect", "doctor", "check"] {
        run(root, &[op], true);
    }
    assert!(!root.join("executed").exists());
    for bad in [
        json!([]),
        json!([" "]),
        json!(["python3", "a\0b"]),
        json!(vec!["python3"; 65]),
    ] {
        v["command"] = bad;
        fs::write(&path, v.to_string()).unwrap();
        run(root, &["doctor"], false);
        run(root, &["check"], false);
    }
    run(root, &["host", "--bind", "0.0.0.0"], false);
}

#[test]
fn one_command_bootstrap_and_stop() {
    let tmp = Temp::new("fresh");
    let mut proc = Command::new(CLI)
        .current_dir(&tmp.0)
        .args(["start", "--json"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(proc.stdout.take().unwrap()).lines();
    let line = lines.next().unwrap().unwrap();
    let _ = Command::new("kill")
        .arg("-TERM")
        .arg(proc.id().to_string())
        .status();
    let ready: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(ready["event"], "ready", "{line}");
    assert!(
        ready["client"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:")
    );
    assert_eq!(ready["devSeatRecovery"], true);
    assert!(proc.wait().unwrap().success());
    assert!(tmp.0.join("robio-game/robio.json").is_file());
}

#[test]
fn signed_local_release_does_not_copy_private_data_and_detects_changes() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = Temp::new("export");
    let root = &tmp.0;
    run(root, &["init", "--example", "payload"], true);
    fs::write(root.join(".env"), "EXAMPLE=private").unwrap();
    fs::write(root.join("custom.txt"), "extra asset").unwrap();
    let preview = run(root, &["publish", "--dry-run"], true);
    assert_eq!(preview["dryRun"], true);
    assert!(!root.join(".robio").exists());
    let setup = run(root, &["setup", "--email", "local@example.invalid"], true);
    assert!(setup["created"] == true && setup["emailConfigured"] == true);
    assert_eq!(
        fs::metadata(root.join(".robio/identity.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let id = setup["developerId"].as_str().unwrap();
    assert_eq!(run(root, &["setup"], true)["developerId"], id);
    run(
        root,
        &["setup", "--email", "different@example.invalid"],
        false,
    );
    run(root, &["publish", "--include", ".env"], false);
    run(root, &["publish", "--include", "../secret"], false);
    let report = run(
        root,
        &["publish", "--out", "bundle", "--include", "custom.txt"],
        true,
    );
    assert_eq!(report["scenarioChecks"], 12);
    let release_id = report["releaseId"].as_str().unwrap();
    assert_eq!(release_id.len(), 64);
    let verified = run(
        root,
        &[
            "verify",
            "bundle",
            "--developer",
            id,
            "--release-id",
            release_id,
        ],
        true,
    );
    assert_eq!(verified["releasePinned"], true);
    run(
        root,
        &[
            "verify",
            "bundle",
            "--developer",
            id,
            "--release-id",
            "other",
        ],
        false,
    );
    run(root, &["host", "bundle", "--release-id", "other"], false);
    assert!(!root.join("bundle/.env").exists());
    assert!(!root.join("bundle/.robio").exists());
    assert!(root.join("bundle/custom.txt").is_file());
    assert!(
        !fs::read_to_string(root.join("bundle/robio-release.json"))
            .unwrap()
            .contains("example.invalid")
    );
    assert_eq!(
        run(root, &["verify", "bundle", "--developer", id], true)["signerPinned"],
        true
    );
    run(
        root,
        &["verify", "bundle", "--developer", "untrusted"],
        false,
    );
    run(root, &["publish", "--out", "bundle"], false);
    fs::write(root.join("bundle/game.py"), "raise Exception()").unwrap();
    run(root, &["verify", "bundle"], false);
    run(root, &["host", "bundle", "--developer", id], false);
}

#[test]
fn exports_reject_symlinks_and_nested_credential_files() {
    let tmp = Temp::new("no-credentials");
    let root = &tmp.0;
    run(root, &["init"], true);
    fs::write(root.join("secret.txt"), "-----BEGIN PRIVATE KEY-----").unwrap();
    symlink("game.py", root.join("link")).unwrap();
    run(root, &["publish", "--include", "link"], false);
    run(root, &["publish", "--include", "secret.txt"], false);
    for prefix in ["#drop-in=", "#join:", "#12345:"] {
        let hint = format!(
            "https://localhost/{prefix}{}.{}",
            "0a".repeat(16),
            "5f".repeat(16)
        );
        fs::write(root.join("secret.txt"), &hint).unwrap();
        run(root, &["publish", "--include", "secret.txt"], false);
        fs::write(root.join("client.html"), &hint).unwrap();
        run(root, &["check"], false);
        fs::write(root.join("client.html"), "no credentials").unwrap();
    }
    run(root, &["publish", "--include", "../config"], false);
}

#[test]
fn agent_codec_checks_signed_numbers_exact_lengths_and_repeated_rows() {
    let tmp = Temp::new("codec");
    let root = &tmp.0;
    run(root, &["init", "--example", "cards"], true);
    let first = run(
        root,
        &["codec", "--kind", "view", "--unpack", "010000000000010406"],
        true,
    );
    assert_eq!(
        first["value"]["rows"],
        json!([{"card":1},{"card":4},{"card":6}])
    );
    let value = first["value"].to_string();
    assert_eq!(
        run(root, &["codec", "--kind", "view", "--pack", &value], true),
        first
    );
    run(
        root,
        &[
            "codec",
            "--kind",
            "view",
            "--unpack",
            "01000000000001040605",
        ],
        false,
    );
    run(
        root,
        &["codec", "--pack", r#"{"card":1,"card":2,"round":1}"#],
        false,
    );
    run(
        root,
        &[
            "codec",
            "--kind",
            "view",
            "--pack",
            &value.replace(r#""card":1"#, r#""card":2,"card":1"#),
        ],
        false,
    );
    run(root, &["codec", "--unpack", "0107"], false);
    run(root, &["codec", "--unpack", "01"], false);
    run(root, &["codec", "--unpack", "abcdz0"], false);
    run(
        root,
        &["codec", "--pack", r#"{"round":1,"card":2,"seat":1}"#],
        false,
    );
    let path = root.join("robio.json");
    let mut m: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    m["command"] = json!(["missing-engine"]);
    m["layout"]["input"]["fields"] = json!([
        {"name":"velocity","type":"i16","count":2},
        {"name":"round","type":"u32"},
        {"name":"axis","type":"i8"},
        {"name":"position","type":"i32"}]);
    fs::write(&path, m.to_string()).unwrap();
    let obj = json!({"velocity":[-32768,32767],"round":4294967295u32,"axis":-1,"position":-2147483648i64});
    let packed = run(root, &["codec", "--pack", &obj.to_string()], true);
    assert_eq!(packed["hex"], "0080ff7fffffffffff00000080");
    assert_eq!(packed["value"], obj);
    let info = run(root, &["codec"], true);
    assert_eq!(info["layout"]["fields"][3]["offset"], 9);
    m["command"] = json!(["python3", "game.py"]);
    for invalid in [
        json!(null),
        json!({"fields":[{"name":"x","type":"u8"}],"repeat":[]}),
        json!({"fields":[{"name":"x","type":"u8"}],"maxRows":0}),
        json!({"fields":[{"name":"x","type":"u8"}],"maxRows":0,"repeat":[]}),
    ] {
        let mut bad = m.clone();
        bad["layout"]["input"] = invalid;
        fs::write(&path, bad.to_string()).unwrap();
        run(root, &["check"], false);
    }
    for invalid in [
        json!([{"name":"x","type":"u8","min":null}]),
        json!([{"name":"bad","type":"i8","max":128}]),
        json!([{"name":"bad","type":"u8","count":513}]),
        json!([{"name":"bad","type":"u32","min":100,"max":9}]),
        json!([{"name":"duplicate","type":"u16"},{"name":"duplicate","type":"u8"}]),
        json!([{"name":"rows","type":"i8"}]),
        json!([{"name":"x","type":"i32","offset":9}]),
    ] {
        m["layout"]["input"]["fields"] = invalid;
        fs::write(&path, m.to_string()).unwrap();
        run(root, &["check"], false);
    }
}

#[test]
fn shared_expectations_reject_conflicts_and_check_even_the_last_seat() {
    let tmp = Temp::new("shared-views");
    let root = &tmp.0;
    run(root, &["init", "--example", "cards"], true);
    let scenario = root.join("scenario.json");
    fs::write(&scenario, r#"[{"tick":0,"expectAll":[1,0,0,0,0,0,1,4,6]}]"#).unwrap();
    for args in [&["test"][..], &["test", "--wire"]] {
        let mismatch = run(root, args, false);
        assert_eq!(mismatch["code"], "view_mismatch");
        assert_eq!(mismatch["seat"], 1);
        assert_eq!(mismatch["actual"], json!([1, 0, 0, 0, 0, 0, 2, 3, 5]));
    }
    fs::write(&scenario, r#"[{"tick":0,"expectAll":[1],"expect":[null]}]"#).unwrap();
    let conflict = run(root, &["test"], false);
    assert!(
        conflict["message"]
            .as_str()
            .unwrap()
            .contains("choose expect or expectAll")
    );
}

#[test]
fn malformed_game_views_never_pass_even_without_an_expected_seat_assertion() {
    let tmp = Temp::new("malformed-views");
    let root = &tmp.0;
    run(root, &["init", "--example", "cards"], true);
    let path = root.join("game.py");
    let game = fs::read_to_string(&path)
        .unwrap()
        .replace("bytes([round_id,", "bytes([99 if i==1 else round_id,");
    fs::write(path, game).unwrap();
    fs::write(
        root.join("scenario.json"),
        r#"[{"tick":0,"expect":[[1,0,0,0,0,0,1,4,6]]}]"#,
    )
    .unwrap();
    let result = run(root, &["test"], false);
    assert!(result["message"].as_str().unwrap().contains("field round"));
}

#[test]
fn failed_release_does_not_expose_a_partial_game_or_create_an_identity() {
    let tmp = Temp::new("staged");
    let root = &tmp.0;
    run(root, &["init", "--example", "cards"], true);
    fs::write(
        root.join("scenario.json"),
        r#"[{"tick":0,"expect":[[42]]}]"#,
    )
    .unwrap();
    run(root, &["publish", "--out", "release"], false);
    assert!(!root.join("release").exists());
    assert!(!root.join(".robio").exists());
    assert!(!fs::read_dir(root).unwrap().any(|p| {
        p.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".robio-build-")
    }));
}

#[test]
fn simultaneous_exports_never_replace_an_existing_directory() {
    let tmp = Temp::new("race");
    let root = &tmp.0;
    run(root, &["init", "--example", "duel"], true);
    run(root, &["setup"], true);
    let starts = std::thread::scope(|scope| {
        let threads = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    Command::new(CLI)
                        .current_dir(root)
                        .env("ROBIO_HOME", root.join(".robio"))
                        .args(["publish", "--out", "release", "--json"])
                        .output()
                        .unwrap()
                        .status
                        .success()
                })
            })
            .collect::<Vec<_>>();
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|ok| *ok)
            .count()
    });
    assert_eq!(starts, 1);
    run(root, &["verify", "release"], true);
    fs::create_dir(root.join("empty")).unwrap();
    run(root, &["publish", "--out", "empty"], false);
    assert_eq!(fs::read_dir(root.join("empty")).unwrap().count(), 0);
}

#[test]
fn offline_guides_are_addressable_without_a_project() {
    let tmp = Temp::new("guides");
    assert_eq!(run(&tmp.0, &["docs"], true)["topic"], "integration");
    for topic in [
        "integration",
        "agent",
        "first-match",
        "troubleshooting",
        "schema",
        "catalog",
        "self-host",
        "layout",
        "live",
        "simulator",
    ] {
        let result = run(&tmp.0, &["docs", topic], true);
        assert_eq!(result["topic"], topic);
        assert!(result["text"].as_str().unwrap().len() > 128);
    }
}

#[test]
fn one_command_host_is_explicit_and_never_runs_an_existing_project_as_a_starter() {
    let tmp = Temp::new("host-new");
    let root = &tmp.0;
    let mut proc = Command::new(CLI)
        .current_dir(root)
        .args([
            "host",
            "squad",
            "--example",
            "heroes",
            "--port",
            "0",
            "--pool",
            "--teams",
            "2",
            "--invites",
            "room.json",
            "--json",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(proc.stdout.take().unwrap()).lines();
    let line = lines.next().unwrap().unwrap();
    let _ = Command::new("kill")
        .arg("-TERM")
        .arg(proc.id().to_string())
        .status();
    assert!(proc.wait().unwrap().success(), "{line}");
    let stopped: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(stopped["event"], "stopped");
    let ready: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(ready["directory"], "squad");
    assert_eq!(ready["seats"], 12);
    assert_eq!(ready["presence"], true);
    assert_eq!(ready["teams"], 2);
    assert!(root.join("squad/game.py").is_file());
    fs::write(root.join("squad/game.py"), "open('touched','w')").unwrap();
    run(
        root,
        &["host", "squad", "--example", "duel", "--port", "0"],
        false,
    );
    assert!(!root.join("squad/touched").exists());
    run(
        root,
        &["host", "two", "--example", "duel", "--developer", "invalid"],
        false,
    );
    assert!(!root.join("two").exists());
}

#[test]
fn declared_browser_assets_are_checked_signed_and_verified() {
    let tmp = Temp::new("public");
    let root = &tmp.0;
    run(root, &["init", "--example", "duel"], true);
    let path = root.join("robio.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["assets"] = json!(["assets/kit/client.mjs", "assets/config.json"]);
    fs::write(&path, manifest.to_string()).unwrap();
    let assets = root.join("assets");
    fs::create_dir_all(assets.join("kit")).unwrap();
    let script = assets.join("kit/client.mjs");
    let config = assets.join("config.json");
    fs::write(&script, "export const hello=1").unwrap();
    fs::write(assets.join("private.json"), "keep out").unwrap();
    run(root, &["doctor"], false);
    run(root, &["publish", "--dry-run"], false);
    fs::write(&config, r#"{"adminKey":"secret"}"#).unwrap();
    run(root, &["check"], false);
    fs::write(&config, "{}").unwrap();
    assert_eq!(run(root, &["check"], true)["assetCount"], 2);
    let preview = run(root, &["publish", "--dry-run"], true);
    assert!(preview["files"]["assets/config.json"].is_object());
    assert!(preview["files"]["assets/private.json"].is_null());
    let out = run(root, &["publish", "--out", "dist"], true);
    let args = [
        "verify",
        "dist",
        "--release-id",
        out["releaseId"].as_str().unwrap(),
    ];
    run(root, &args, true);
    assert!(!root.join("dist/assets/private.json").exists());
    fs::write(root.join("dist/assets/kit/client.mjs"), "changed").unwrap();
    run(root, &args, false);
    fs::remove_file(&config).unwrap();
    symlink("../robio.json", &config).unwrap();
    run(root, &["check"], false);
    fs::remove_file(&config).unwrap();
    fs::hard_link(root.join("robio.json"), &config).unwrap();
    run(root, &["check"], false);
    fs::remove_file(&config).unwrap();
    fs::File::create(&config)
        .unwrap()
        .set_len((8 << 20) + 1)
        .unwrap();
    run(root, &["check"], false);
    fs::write(&config, "{}").unwrap();
    fs::rename(assets.join("kit"), assets.join("actual")).unwrap();
    symlink("actual", assets.join("kit")).unwrap();
    run(root, &["check"], false);
    fs::remove_file(assets.join("kit")).unwrap();
    fs::rename(assets.join("actual"), assets.join("kit")).unwrap();
    fs::remove_file(root.join("client.html")).unwrap();
    run(root, &["check"], false);
}

#[test]
fn contracts_follow_wire_semantics_and_detect_stale_clients_before_publish() {
    let tmp = Temp::new("contract");
    let root = &tmp.0;
    let init = run(root, &["init", "--example", "cards"], true);
    let id = init["contractId"].as_str().unwrap();
    assert_eq!(id, "58db18bfdbb11eb49cff6ea3cfa2be15");
    let path = root.join("robio.json");
    let mut m: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(m["ruleset"], "cards");
    m["layout"]["input"]["fields"][0]["count"] = json!(1);
    m["requireContract"] = json!(true);
    fs::write(&path, m.to_string()).unwrap();
    assert_eq!(run(root, &["check"], true)["contractId"], id);
    assert_eq!(
        run(root, &["codec", "--kind", "view"], true)["contractId"],
        id
    );
    assert_eq!(run(root, &["test", "--wire"], true)["ok"], true);
    let original = run(root, &["publish", "--out", "first"], true);
    assert_eq!(original["contractId"], id);
    for invalid in [
        json!(""),
        json!("bad space"),
        json!("a".repeat(65)),
        json!(null),
    ] {
        let mut copy = m.clone();
        copy["ruleset"] = invalid;
        fs::write(&path, copy.to_string()).unwrap();
        run(root, &["codec"], false);
    }
    for (field, value) in [
        ("ruleset", json!("cards.v2")),
        ("seats", json!(4)),
        ("presence", json!(true)),
        ("tickHz", json!(30)),
    ] {
        let mut changed = m.clone();
        changed[field] = value;
        fs::write(&path, changed.to_string()).unwrap();
        assert_ne!(run(root, &["codec"], true)["contractId"], id);
        run(root, &["doctor"], false);
        run(root, &["check"], false);
        run(root, &["publish", "--out", "stale"], false);
        assert!(!root.join("stale").exists());
    }
    // The byte count is unchanged, but a range change still affects the ID.
    m["layout"]["input"]["fields"][1]["max"] = json!(7);
    fs::write(&path, m.to_string()).unwrap();
    let codec = run(root, &["codec"], true);
    let updated = codec["contractId"].as_str().unwrap();
    assert_ne!(updated, id);
    let page = root.join("client.html");
    fs::write(
        &page,
        fs::read_to_string(&page).unwrap().replace(id, updated),
    )
    .unwrap();
    assert_eq!(run(root, &["check"], true)["contractId"], updated);
    let changed = run(root, &["publish", "--out", "second"], true);
    assert_ne!(original["releaseId"], changed["releaseId"]);
    assert_eq!(changed["contractId"], updated);
}

fn assert_no_stage(root: &Path) {
    assert!(fs::read_dir(root).unwrap().all(|p| {
        !p.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".robio-build-")
    }));
}

#[test]
fn preflight_signs_only_the_checked_game_and_keeps_room_data_out() {
    let tmp = Temp::new("preflight export");
    let root = &tmp.0;
    run(root, &["integrate", "--example", "heroes"], true);
    let game = root.join("robio-game");
    fs::create_dir(game.join("assets")).unwrap();
    fs::write(game.join("assets/map.bin"), [0x55; 1024]).unwrap();
    fs::write(game.join("private-rule.txt"), b"arena-4").unwrap();
    let manifest = game.join("robio.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    config["requireContract"] = true.into();
    config["assets"] = json!(["assets/map.bin"]);
    fs::write(&manifest, config.to_string()).unwrap();
    let trial = run(
        root,
        &[
            "preflight",
            "--include",
            "private-rule.txt",
            "--max-down-kbps",
            "10000",
            "--max-p95-us",
            "2000000",
        ],
        true,
    );
    let next = trial["next"].as_array().unwrap();
    for (flag, arg) in [
        ("--max-p95-us", "2000000"),
        ("--max-down-kbps", "10000"),
        ("--include", "private-rule.txt"),
    ] {
        assert!(next.windows(2).any(|a| a[0] == flag && a[1] == arg));
    }
    assert_eq!(trial["package"]["temporarySigner"], true);
    assert_eq!(trial["host"]["assetCount"], 1);
    assert_eq!(trial["host"]["inputAcknowledged"], true);
    assert_eq!(trial["load"]["assertions"]["allInputsAcknowledged"], true);
    assert_eq!(trial["load"]["network"]["lossPct"], 5);
    assert_eq!(trial["scenario"]["participants"], 12);
    assert!(
        trial["scenario"]["checkpoint"]["comparedViews"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(!root.join(".robio").exists());
    let published = run(
        root,
        &[
            "preflight",
            "--include",
            "private-rule.txt",
            "--out",
            "release",
        ],
        true,
    );
    assert_eq!(published["package"]["temporarySigner"], false);
    assert!(root.join(".robio/identity.json").is_file());
    assert_eq!(published["host"]["accessRecords"], 4);
    assert_eq!(published["next"][1], "host");
    let mut play = published["playNext"].as_array().unwrap().clone();
    assert_eq!(play.remove(play.len() - 2), "--play");
    assert_eq!(Value::Array(play), published["next"]);
    let verified = run(
        root,
        &[
            "verify",
            "release",
            "--developer",
            published["developerId"].as_str().unwrap(),
            "--release-id",
            published["releaseId"].as_str().unwrap(),
        ],
        true,
    );
    assert_eq!(verified["contractId"], trial["contractId"]);
    assert_eq!(verified["files"], published["package"]["files"]);
    assert!(root.join("release/private-rule.txt").is_file());
    assert!(!root.join("release/room").exists());
    assert!(!root.join("release/match.rbj").exists());
    for field in [
        "roomKey",
        "adminKey",
        "robio1_",
        "invitesFile",
        "client.html",
        "certificatePem",
        "private_der",
    ] {
        assert!(!published.to_string().contains(field));
    }
    run(root, &["preflight", "--out", "release"], false);
    run(root, &["verify", "release"], true);
    assert_no_stage(root);
}

#[test]
fn preflight_reports_failed_check_and_never_installs_a_failed_build() {
    let tmp = Temp::new("preflight fail");
    let root = &tmp.0;
    run(root, &["init", "--example", "duel"], true);
    let failed = run(
        root,
        &["preflight", "--out", "rejected", "--max-down-kbps", "0"],
        false,
    );
    assert_eq!(failed["failedStage"], "load");
    assert_eq!(failed["load"]["violations"], json!(["max_down_kbps"]));
    assert!(failed.get("next").is_none());
    assert!(!root.join("rejected").exists());
    assert_no_stage(root);
    let scenario = root.join("scenario.json");
    fs::write(&scenario, r#"[{"tick":1,"expect":[[123,124,125]]}]"#).unwrap();
    let failed = run(root, &["preflight", "--out", "rejected"], false);
    assert_eq!(failed["failedStage"], "package");
    assert!(!failed.to_string().contains("123,124,125"));
    fs::remove_file(scenario).unwrap();
    let failed = run(root, &["preflight", "--out", "rejected"], false);
    assert_eq!(failed["failedStage"], "project");
    assert!(!root.join("rejected").exists());
    assert_no_stage(root);
}

#[test]
fn preflight_rejects_a_nondeterministic_private_view_even_when_expectations_pass() {
    let tmp = Temp::new("preflight trajectory");
    let root = &tmp.0;
    let manifest = json!({"protocol":1,"seats":2,"tickHz":0,"command":["python3","game.py"]});
    fs::write(root.join("robio.json"), manifest.to_string()).unwrap();
    fs::write(
        root.join("scenario.json"),
        r#"[{"tick":1,"inputs":[[1]],"expect":[[7]]}]"#,
    )
    .unwrap();
    let script = format!(
        "PROTOCOL=1\nSEATS=2\nimport os\ndef step(tick, commands):\n    return [bytes([7]),os.getpid().to_bytes(4,'little')]\n{}",
        include_str!("../examples/loop.py")
    );
    fs::write(root.join("game.py"), script).unwrap();
    let failed = run(root, &["preflight", "--out", "rejected"], false);
    assert_eq!(failed["failedStage"], "package");
    assert!(failed["message"].as_str().unwrap().contains("P009"));
    assert!(failed["message"].as_str().unwrap().contains("diverged"));
    assert!(!root.join("rejected").exists());
    assert_no_stage(root);
}

#[test]
fn preflight_supports_event_driven_native_clients_and_no_browser_bundle() {
    let tmp = Temp::new("preflight native");
    let root = &tmp.0;
    run(root, &["init", "--example", "cards"], true);
    fs::remove_file(root.join("client.html")).unwrap();
    let report = run(root, &["preflight"], true);
    assert_eq!(report["host"]["browserBundleVerified"], false);
    assert_eq!(report["host"]["tls"], true);
    assert_eq!(report["host"]["replayVerified"], true);
    assert!(report.get("load").is_none());
    let fail = run(root, &["preflight", "--max-p95-us", "10000"], false);
    assert_eq!(fail["failedStage"], "project");
    assert!(!root.join(".robio").exists());
    assert_no_stage(root);
}

#[test]
fn closing_an_agent_pipe_stops_an_idle_host_and_releases_the_durable_room() {
    let tmp = Temp::new("managed host");
    let root = &tmp.0;
    run(root, &["init", "--example", "cards"], true);
    for restart in [false, true] {
        let mut child = Command::new(CLI)
            .current_dir(root)
            .args([
                "host",
                "--state",
                "managed",
                "--port",
                "0",
                "--stop-on-eof",
                "--json",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(ready["event"], "ready");
        assert_eq!(ready["reopened"], restart);
        child.stdin.take();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(6);
        while child.try_wait().unwrap().is_none() {
            if std::time::Instant::now() > until {
                let _ = child.kill();
                let _ = child.wait();
                panic!("host ignored pipe closure")
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(child.wait().unwrap().success());
        line.clear();
        stdout.read_line(&mut line).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap()["event"],
            "stopped"
        );
    }
}

#[test]
fn a_game_changing_its_signed_contents_during_preflight_never_reaches_output() {
    let tmp = Temp::new("preflight mutation");
    let root = &tmp.0;
    run(root, &["init", "--example", "cards"], true);
    let script = root.join("game.py");
    let rules = fs::read_to_string(&script).unwrap();
    // The initial export scenario runs before signing. A later process
    // attempts to change the browser client after that scenario passed.
    fs::write(script,format!("from pathlib import Path\nif Path('robio-release.json').is_file():\n    Path('client.html').write_text('changed')\n{rules}")).unwrap();
    let original = fs::read(root.join("client.html")).unwrap();
    let failed = run(root, &["preflight", "--out", "rejected"], false);
    assert_eq!(failed["ok"], false);
    assert!(
        failed["message"].as_str().unwrap().contains("integrity"),
        "{}",
        failed["message"]
    );
    assert_eq!(fs::read(root.join("client.html")).unwrap(), original);
    assert!(!root.join("rejected").exists());
    assert_no_stage(root);
}

#[test]
fn agent_commands_preserve_budgets_and_host_with_long_temporary_paths() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = Temp::new("long agent paths");
    let root = &tmp.0;
    let temp = root.join("agent-shell-".repeat(12));
    fs::create_dir(&temp).unwrap();
    run(root, &["integrate", "--example", "heroes"], true);
    let command = |args: &[&str]| {
        let mut cmd = Command::new(CLI);
        cmd.current_dir(root)
            .env("TMPDIR", &temp)
            .env("ROBIO_HOME", root.join("profile"))
            .args(args);
        cmd
    };
    let execute = |args: &[&str]| {
        let r = command(args).output().unwrap();
        let result: Value = serde_json::from_slice(&r.stdout).unwrap();
        assert!(r.status.success(), "{}", result["message"]);
        result
    };
    fn next(v: &Value) -> Vec<&str> {
        v["next"].as_array().unwrap()[1..]
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect()
    }
    let trial = execute(&["preflight", "--max-down-kbps", "1000", "--json"]);
    assert!(!root.join("profile").exists());
    let package = execute(&next(&trial));
    assert!(package["releaseId"].is_string());
    let mut host = command(&next(&package))
        .arg("--stop-on-eof")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(host.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    let ready: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(ready["event"], "ready", "{}", ready["message"]);
    let invites = Path::new(ready["invitesFile"].as_str().unwrap());
    assert_eq!(invites.parent().unwrap(), temp.canonicalize().unwrap());
    let doc: Value = serde_json::from_slice(&fs::read(invites).unwrap()).unwrap();
    let op = Path::new(doc["adminSocket"].as_str().unwrap());
    assert!(op.is_absolute() && op.exists() && !op.starts_with(&temp));
    assert_eq!(
        fs::metadata(op.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        run(&temp, &["room", "status", invites.to_str().unwrap()], true)["connected"],
        0
    );
    host.stdin.take();
    let result = host.wait_with_output().unwrap();
    assert!(result.status.success());
    assert!(!op.parent().unwrap().exists());
}

#[test]
fn export_browser_transport_preserves_existing_clients_and_rejects_legacy_group_pages() {
    let temp = Temp::new("transport");
    let root = &temp.0;
    let init = run(root, &["integrate", "--example", "cards"], true);
    let export = run(root, &["transport", "--out", "browser.js"], true);
    assert_eq!(init["contractId"], export["contractId"]);
    let source = fs::read_to_string(root.join("browser.js")).unwrap();
    assert!(source.contains("// robio:drop-in-v1"));
    assert_eq!(
        source,
        fs::read_to_string(root.join("robio-game/transport.js")).unwrap()
    );
    let page = root.join("robio-game/client.html");
    let old = fs::read_to_string(&page)
        .unwrap()
        .replace("// robio:drop-in-v1", "");
    fs::write(&page, &old).unwrap();
    run(
        root,
        &["transport", "--out", "robio-game/client.html"],
        false,
    );
    assert_eq!(old, fs::read_to_string(page).unwrap());
    let err = run(
        root,
        &[
            "host",
            "robio-game",
            "--drop-in",
            "--state",
            "room",
            "--cert",
            "unused.pem",
            "--key",
            "unused.key",
        ],
        false,
    );
    assert!(
        err["message"].as_str().unwrap().contains("robio transport"),
        "{err}"
    );
    assert!(!root.join("room").exists());
}

#[test]
fn beta_report_excludes_paths_and_raw_diagnostics() {
    let tmp = Temp::new("secret-local-name");
    let root = &tmp.0;
    fs::write(root.join("Simulation.swift"), "not executed").unwrap();
    assert_eq!(run(root, &["inspect"], true)["signals"], json!(["Swift"]));
    let safe = run(root, &["doctor", "--report"], true);
    assert_eq!(safe["projectLoaded"], false);
    assert!(safe["issues"].is_number());
    assert!(safe.get("project").is_none());
    fs::write(root.join("robio.json"), r#"{"secret-local-name":true}"#).unwrap();
    let raw = run(root, &["doctor"], false);
    assert_eq!(raw["next"], json!(["robio", "docs", "troubleshooting"]));
    for args in [
        &["doctor", "--report"][..],
        &["doctor", "secret-local-name", "--report"][..],
    ] {
        let report = run(root, args, false);
        assert!(!report.to_string().contains("secret-local-name"));
        assert!(report.get("message").is_none());
        assert!(report.get("next").is_none());
    }
}

#[test]
fn new_game_capacity_preserves_code_and_protects_user_scenarios() {
    let tmp = Temp::new("capacity");
    let root = &tmp.0;
    let created = run(root, &["new", "arena", "--template", "fps-python"], true);
    assert_eq!(created["stage"], "starter");
    assert_eq!(created["seats"], 12);
    let dir = root.join("arena");
    assert_eq!(
        fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
        run(root, &["docs", "new-game"], true)["text"]
    );
    run(root, &["new", "arena"], false);
    run(
        root,
        &["new", "cards", "--template", "cards", "--players", "8"],
        false,
    );
    for bad in ["1", "129"] {
        run(root, &["new", "bad", "--players", bad], false);
        assert!(!root.join("bad").exists());
    }
    let worker = dir.join("game.py");
    let custom = format!("{}\n# custom logic\n", fs::read_to_string(&worker).unwrap());
    fs::write(&worker, &custom).unwrap();
    let page = dir.join("client.html");
    fs::write(
        &page,
        fs::read_to_string(&page)
            .unwrap()
            .replace("CROSSLINE", "MY GAME"),
    )
    .unwrap();
    for n in [2, 7, 12, 16, 128] {
        let result = run(&dir, &["resize", "--players", &n.to_string()], true);
        assert_eq!(result["seats"], n);
        assert_eq!(
            result["contractId"],
            run(&dir, &["check"], true)["contractId"]
        );
        let direct = run(&dir, &["test"], true);
        let wire = run(&dir, &["test", "--wire"], true);
        assert_eq!(direct["checks"], n * 2);
        assert_eq!(direct["viewHash"], wire["viewHash"]);
        assert_eq!(wire["wire"]["participants"], n);
    }
    assert_eq!(fs::read_to_string(worker).unwrap(), custom);
    assert!(fs::read_to_string(&page).unwrap().contains("MY GAME"));
    let scenario = dir.join("scenario.json");
    fs::write(&scenario, "[]").unwrap();
    run(&dir, &["resize", "--players", "10"], false);
    assert_eq!(run(&dir, &["check"], true)["seats"], 128);
    let result = run(
        &dir,
        &["resize", "--players", "10", "--reset-scenario"],
        true,
    );
    assert_eq!(
        fs::read_to_string(dir.join(result["scenarioBackup"].as_str().unwrap())).unwrap(),
        "[]"
    );
    assert_eq!(
        run(&dir, &["preflight"], true)["scenario"]["directMatchesWire"],
        true
    );
    let saved = dir.join("saved.html");
    fs::rename(&page, &saved).unwrap();
    symlink(&saved, &page).unwrap();
    run(&dir, &["resize", "--players", "4"], false);
    assert!(page.is_symlink());
}

#[test]
fn play_and_start_reject_unintended_projects_and_interfaces() {
    let tmp = Temp::new("private");
    let root = &tmp.0;
    run(root, &["new", "arena", "--players", "8"], true);
    run(
        root,
        &["play", "arena", "--lan", "--bind", "203.0.113.3"],
        false,
    );
    run(root, &["play", "arena", "--bind", "127.0.0.1"], false);
    let mismatch = run(root, &["start", "arena", "--example", "cards"], false);
    assert!(
        mismatch["message"]
            .as_str()
            .unwrap()
            .contains("different project")
    );
    assert_eq!(run(root, &["check", "arena"], true)["seats"], 8);
}

#[test]
fn custom_game_roster_fields_and_new_assertions_scale_together() {
    let tmp = Temp::new("dynamic");
    let root = &tmp.0;
    run(
        root,
        &[
            "new",
            "custom",
            "--template",
            "fps-python",
            "--players",
            "12",
        ],
        true,
    );
    run(
        root,
        &[
            "new",
            "reference",
            "--template",
            "fps-python",
            "--players",
            "6",
        ],
        true,
    );
    let dir = root.join("custom");
    let spec = dir.join("robio.json");
    let mut m: Value = serde_json::from_slice(&fs::read(&spec).unwrap()).unwrap();
    let before = run(&dir, &["check"], true)["contractId"].clone();
    m["layout"]["view"]["fields"][0]["perSeat"] = json!(11);
    fs::write(&spec, m.to_string()).unwrap();
    assert!(
        run(&dir, &["check"], false)["message"]
            .as_str()
            .unwrap()
            .contains("perSeat")
    );
    m["layout"]["view"]["fields"][0]["perSeat"] = json!(10);
    m["layout"]["view"]["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"ammo","type":"u8","count":12,"perSeat":1}));
    fs::write(&spec, m.to_string()).unwrap();
    let page = dir.join("client.html");
    let contract = run(&dir, &["codec"], true)["contractId"].clone();
    fs::write(
        &page,
        fs::read_to_string(&page)
            .unwrap()
            .replace(before.as_str().unwrap(), contract.as_str().unwrap()),
    )
    .unwrap();
    let worker = dir.join("game.py");
    fs::write(
        &worker,
        fs::read_to_string(&worker).unwrap().replace(
            "return [view]*SEATS",
            "return [view+bytes([9]*SEATS)]*SEATS",
        ),
    )
    .unwrap();
    let path = root.join("reference/scenario.json");
    let mut fixture: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let resize = [
        "resize",
        "--players",
        "6",
        "--scenario",
        "../reference/scenario.json",
    ];
    run(&dir, &resize, false);
    assert_eq!(fs::read_to_string(&spec).unwrap(), m.to_string());
    for case in fixture.as_array_mut().unwrap() {
        case["expectAll"]
            .as_array_mut()
            .unwrap()
            .extend(vec![json!(9); 6]);
    }
    fs::write(&path, fixture.to_string()).unwrap();
    run(&dir, &resize, true);
    // The legacy client still divides by twelve. A consistent server and
    // updated marker alone used to hide this stale browser decoder.
    let stale = run(&dir, &["test", "--wire"], false);
    assert!(
        stale["message"]
            .as_str()
            .unwrap()
            .contains("P004: browser controls unverified"),
        "{stale}"
    );
    fs::write(
        &page,
        fs::read_to_string(&page)
            .unwrap()
            .replace("(bytes.length-33)/12", "(bytes.length-33)/13"),
    )
    .unwrap();
    assert_eq!(run(&dir, &["test", "--wire"], true)["checks"], 12);
}

#[test]
fn cloud_check_rehearses_locally_and_rejects_oversize_rooms_before_approval() {
    let tmp = Temp::new("cloud");
    let root = &tmp.0;
    run(root, &["new", "arena", "--players", "12"], true);
    let preview = run(
        root,
        &[
            "deploy",
            "arena",
            "--check",
            "--endpoint",
            "https://127.0.0.1:1",
        ],
        true,
    );
    assert_eq!(preview["seats"], 12);
    assert_eq!(preview["checked"], true);
    assert_eq!(preview["uploaded"], false);
    assert_eq!(preview["billed"], false);
    assert!(preview["bytes"].as_u64().unwrap() > 0);
    run(root, &["resize", "arena", "--players", "18"], true);
    let blocked = run(
        root,
        &[
            "deploy",
            "arena",
            "--no-open",
            "--endpoint",
            "https://127.0.0.1:1",
        ],
        false,
    );
    assert!(blocked["message"].as_str().unwrap().contains("2–16 seats"));
    let local = run(root, &["preflight", "arena"], true);
    assert_eq!(local["uploaded"], false);
}
