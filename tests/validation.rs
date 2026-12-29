// SPDX-License-Identifier: MPL-2.0
//! Exercise real packages with no project-provided pass callback.
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};

struct Project(PathBuf);
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Project {
    fn new(label: &str, template: &str) -> Result<Self> {
        let dir =
            std::env::temp_dir().join(format!("robio-validation-{label}-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let project = Self(dir);
        project.run(&["new", "game", "--template", template], true)?;
        Ok(project)
    }
    fn run(&self, args: &[&str], pass: bool) -> Result<Value> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_robio"));
        if !args.contains(&"loadout") && !args.contains(&"wasm-build") {
            cmd.env("ROBIO_HOME", self.0.join("identity"));
        }
        let out = cmd.current_dir(&self.0).args(args).arg("--json").output()?;
        let data: Value = serde_json::from_slice(&out.stdout)?;
        ensure!(
            out.status.success() == pass && data["ok"] == pass,
            "{args:?} {} {}",
            data["message"],
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(data)
    }
}

#[test]
fn missing_gameplay_is_not_a_pass() -> Result<()> {
    let p = Project::new("missing", "duel")?;
    fs::write(
        p.0.join("game/verification.json"),
        r#"{"ok":true,"verified":true}"#,
    )?;
    let v = p.run(&["validate", "game"], false)?;
    assert_eq!(v["verified"], false);
    assert_eq!(v["code"], "coverage_missing");
    assert!(
        v["missing"]
            .as_array()
            .unwrap()
            .contains(&json!("gameplaySpecification"))
    );
    Ok(())
}

#[test]
#[ignore = "requires Python, Chromium and local sockets"]
fn legacy_python_fps_rejoins_before_the_expected_draw() -> Result<()> {
    let p = Project::new("python", "fps-python")?;
    let r = p.run(&["validate", "game"], true)?;
    assert_eq!(r["gameplay"], "fps");
    assert_eq!(r["checks"]["crossplay"]["finished"], true);
    assert_eq!(r["checks"]["completion"]["tick"], 1800);
    assert_eq!(r["checks"]["pair"]["resumedInputs"], 2);
    Ok(())
}

#[cfg(feature = "wasm")]
#[test]
#[ignore = "requires Chromium and local sockets"]
fn signed_bundle_requires_fresh_complete_evidence() -> Result<()> {
    let p = Project::new("bundle", "fps")?;
    p.run(&["setup"], true)?;
    let a = p.run(
        &[
            "deploy",
            "game",
            "--out",
            "bundle",
            "--site",
            "https://game.example",
            "--room",
            "https://room.example:12400",
        ],
        true,
    )?;
    assert_eq!(a["verified"], true);
    let run = || p.run(&["validate", "bundle", "--bundle"], false);
    let manifest = p.0.join("bundle/hosting.json");
    let mut edited = a.clone();
    edited["validation"] = json!({"ok":true,"verified":true,"checks":{}});
    fs::write(&manifest, edited.to_string())?;
    let fresh = p.run(&["validate", "bundle", "--bundle"], true)?;
    assert_eq!(fresh["identity"], a["validation"]["identity"]);
    assert_fps_evidence(&fresh, "browser-native");
    for file in [
        "public/index.html",
        "server/robio.json",
        "server/game.wasm",
        "server/robio-release.json",
    ] {
        let path = p.0.join("bundle").join(file);
        let bytes = fs::read(&path)?;
        fs::write(&path, b"stale")?;
        assert_eq!(run()?["assertion"], "E2E001");
        fs::write(&path, bytes)?;
    }
    for field in ["releaseId", "contractId", "room", "site", "developerId"] {
        let mut stale = a.clone();
        stale[field] = json!("https://stale.example");
        fs::write(&manifest, stale.to_string())?;
        assert_eq!(run()?["assertion"], "E2E001");
    }
    fs::write(&manifest, a.to_string())?;
    fs::create_dir(p.0.join("bundle/public/assets"))?;
    fs::write(p.0.join("bundle/public/assets/unlisted.js"), "")?;
    assert_eq!(run()?["assertion"], "E2E001");
    Ok(())
}

#[cfg(feature = "wasm")]
#[test]
#[ignore = "requires Chromium and local sockets"]
fn broken_clients_and_performance_fail_closed() -> Result<()> {
    let p = Project::new("broken", "fps")?;
    let budget = p.run(&["validate", "game", "--max-p95-us", "0"], false)?;
    assert_eq!(budget["assertion"], "E2E006", "{budget}");
    let path = p.0.join("game/client.html");
    let original = fs::read_to_string(&path)?;
    for (old, new, diagnostic) in [
        // Only the mixed match drives a keyboard on seat one.
        (
            "keys.add(e.code);",
            "if(seat!==1 || e.code!=='Space')keys.add(e.code);",
            "E2E009",
        ),
        ("shooting=e.pointerId", "shooting=null", "touch shot"),
        ("+me.hp+\" HP", "+100+\" HP", "opponent HUD"),
        (
            "...joinAttempt, ...(ticket || [])",
            "...joinAttempt, ...[]",
            "E2E005",
        ),
        ("const intent=[bits,", "const intent=[0,", "FPS003"),
    ] {
        let broken = original.replace(old, new);
        assert_ne!(broken, original, "{old}");
        fs::write(&path, broken)?;
        let fail = p.run(&["deploy", "game", "--check", "--no-optimize"], false)?;
        assert!(
            fail["message"].as_str().unwrap().contains(diagnostic),
            "{fail}"
        );
    }
    Ok(())
}

#[cfg(feature = "wasm")]
#[test]
#[ignore = "requires Chromium, local sockets and managed WASM compiler"]
fn private_game_and_custom_transition() -> Result<()> {
    let p = Project::new("range", "loadout")?;
    let report = p.run(&["validate", "game", "--max-p95-us", "1000000"], true)?;
    assert_eq!(report["checks"]["maxP95Us"], 16666);
    assert!(report["checks"]["privacy"]["comparisons"].as_u64().unwrap() > 0);
    let root = p.0.join("game");
    // Change the view contract. Each player now sees their opponent's
    // selection, with their own ammo remaining private.
    let mut m: Value = serde_json::from_slice(&fs::read(root.join("robio.json"))?)?;
    m["layout"]["view"]["fields"][0]["name"] = json!("signal");
    m["validation"] = json!({"action":"KeyQ","field":"signal","before":1,"after":2,
        "outputId":"signal","touchId":"select","privateFields":["ammo"]});
    fs::write(root.join("robio.json"), m.to_string())?;
    let source = root.join("game.rs");
    fs::write(
        &source,
        fs::read_to_string(&source)?
            .replace("f_owner: id as u8", "f_signal: players[id ^ 1].weapon"),
    )?;
    let id = p.run(&["codec", "game"], true)?;
    let page = root.join("client.html");
    let html = fs::read_to_string(&page)?
        .replace(
            report["identity"]["contractId"].as_str().unwrap(),
            id["contractId"].as_str().unwrap(),
        )
        .replace("view[0] !== seat || ", "")
        .replace("<footer>", "<div id=signal></div><footer>")
        .replace(
            "<button data-code=\"KeyQ\"",
            "<button id=select data-code=\"KeyQ\"",
        )
        .replace(
            "function draw(view) {",
            "function draw(view) { document.querySelector('#signal').textContent=view[0];",
        );
    fs::write(&page, html)?;
    let file = root.join("scenario.json");
    let mut cases: Value = serde_json::from_slice(&fs::read(&file)?)?;
    for case in cases.as_array_mut().unwrap() {
        case["expect"][0][0] = json!(1);
        case["expect"][1][0] = json!(2);
    }
    fs::write(file, cases.to_string())?;
    p.run(&["wasm-build", "game"], true)?;
    let custom = p.run(&["validate", "game"], true)?;
    assert_eq!(custom["verified"], true);
    assert_eq!(custom["checks"]["crossplay"]["mode"], "browser-native");
    assert_eq!(custom["checks"]["crossplay"]["finished"], false);
    assert_eq!(custom["checks"]["pair"]["touch"]["rendered"], true);
    Ok(())
}

#[cfg(feature = "wasm")]
#[test]
#[ignore = "requires local sockets"]
fn native_only_cannot_grant_browser_coverage() -> Result<()> {
    let p = Project::new("native", "fps")?;
    fs::remove_file(p.0.join("game/client.html"))?;
    assert_eq!(
        p.run(&["validate", "game"], false)?["code"],
        "coverage_missing"
    );
    let check = p.run(&["deploy", "game", "--native", "--check"], true)?;
    assert_eq!(check["uploaded"], false);
    let report = &check["validation"];
    assert_eq!(report["verified"], true);
    assert_eq!(report["identity"]["assets"], json!({}));
    assert!(report["checks"]["pair"].is_null());
    let native = &report["checks"]["crossplay"];
    assert_eq!(native["mode"], "native-native");
    assert_eq!(native["finished"], true);
    assert_eq!(native["viewsVerified"], 2);
    fs::remove_file(p.0.join("game/scenario.json"))?;
    assert_eq!(
        p.run(&["validate", "game", "--native"], false)?["code"],
        "coverage_missing"
    );
    Ok(())
}

#[cfg(feature = "wasm")]
fn assert_fps_evidence(fresh: &Value, mode: &str) {
    assert_eq!(fresh["verified"], true);
    assert_eq!(fresh["missing"], json!([]));
    let checks = &fresh["checks"];
    assert_eq!(checks["completion"]["tick"], 5400);
    if mode == "browser-native" {
        assert_eq!(checks["pair"]["resumedInputs"], 2);
        assert_eq!(checks["pair"]["touch"]["rendered"], true);
        assert_eq!(checks["pair"]["desktop"]["rendered"], true);
    } else {
        assert!(checks["pair"].is_null());
    }
    assert_eq!(fresh["policy"], "robio-e2e-v2");
    let mixed = &checks["crossplay"];
    assert_eq!(mixed["mode"], mode);
    assert!(
        mixed["snapshotsCompared"]
            .as_u64()
            .is_some_and(|n| n >= 2 && n % 2 == 0)
    );
    assert_eq!(mixed["finished"], true);
    assert_eq!(mixed["rotated"], true);
    for field in [
        "distinctSeats",
        "effects",
        "resumed",
        "resumedInputs",
        "viewsVerified",
    ] {
        assert_eq!(mixed[field], 2);
    }
    assert_eq!(checks["recovery"]["replayVerified"], true);
    assert!(checks["retries"].as_u64().unwrap() > 0);
    assert_eq!(checks["maxP95Us"], 16666);
    assert_eq!(checks["maxAckMs"], 634);
    assert_eq!(checks["performance"]["ackMs"]["count"], 1440);
}

#[cfg(feature = "wasm")]
#[test]
#[ignore = "mandatory release rehearsal with Chromium, sockets and competing CPU work"]
fn crossplay_under_cpu_contention() -> Result<()> {
    use std::{
        hint::black_box,
        sync::atomic::{AtomicBool, Ordering},
        thread,
        time::{Duration, Instant},
    };
    // Join every competitor on success, error or panic. Bound resource use on
    // large builders. No retries, simulated frames or changes to verifier limits.
    struct Stop<'a>(&'a AtomicBool);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let game = Project::new("contention", "fps")?;
    let count = thread::available_parallelism()?.get().min(8);
    let stop = AtomicBool::new(false);
    let until = Instant::now() + Duration::from_secs(180);
    thread::scope(|scope| {
        let _stop = Stop(&stop);
        for _ in 0..count {
            scope.spawn(|| {
                let mut value = 1u64;
                while !stop.load(Ordering::Acquire) && Instant::now() < until {
                    for _ in 0..4096 {
                        value = black_box(value.wrapping_mul(31).rotate_right(3));
                    }
                }
            });
        }
        for (native, mode) in [(true, "native-native"), (false, "browser-native")] {
            let mut args = vec!["deploy", "game", "--check"];
            if native {
                args.push("--native");
            }
            let result = game.run(&args, true)?;
            assert_eq!(result["uploaded"], false);
            assert_eq!(result["billed"], false);
            assert_fps_evidence(&result["validation"], mode);
        }
        ensure!(
            Instant::now() < until,
            "contention ended before verification"
        );
        Ok(())
    })
}
