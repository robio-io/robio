// SPDX-License-Identifier: MPL-2.0
use serde_json::{Value, json};
use std::process::Command;

fn report(args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_robio"))
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn verify(run: &Value) {
    let clients = run["clients"].as_array().unwrap();
    assert_eq!(clients.len(), 12);
    for (i, c) in clients.iter().enumerate() {
        assert_eq!(c["team"], i % 2);
        assert_eq!(c["seat"], i);
        assert_eq!(c["acknowledgedInputs"], run["inputTicks"]);
    }
    for key in [
        "inputBytes",
        "snapshotBytes",
        "webSocketHeaderBytes",
        "fullFrames",
        "deltaFrames",
        "fullEquivalentBytes",
    ] {
        let sum: u64 = clients
            .iter()
            .map(|c| c["traffic"][key].as_u64().unwrap())
            .sum();
        assert_eq!(run["traffic"][key], sum);
    }
    let t = &run["traffic"];
    let full = t["fullFrames"].as_u64().unwrap();
    let delta = t["deltaFrames"].as_u64().unwrap();
    assert_eq!(full, 12);
    assert!(delta > 0);
    let bytes = if run["example"] == "heroes" { 243 } else { 186 };
    assert_eq!(t["fullEquivalentBytes"], bytes * (full + delta));
    assert!(t["snapshotSavingsPct"].as_f64().unwrap() > 0.);
    let seconds = run["ticks"].as_f64().unwrap() / 30.;
    assert!(
        (t["downKbps"].as_f64().unwrap() - t["snapshotBytes"].as_f64().unwrap() * 0.008 / seconds)
            .abs()
            < 1e-6
    );
    assert!(run["performance"]["stepUs"]["p95"].as_f64().unwrap() > 0.);
    assert_eq!(
        run["assertions"],
        json!({"allInputsAcknowledged":true,"allDeliveredViewsVerified":true,"trafficVerified":true})
    );
}

#[test]
fn team_rounds_complete_under_impairment() {
    for mode in ["slayer", "ctf", "payload"] {
        let r = report(&[
            "simulate",
            "--example",
            mode,
            "--seed",
            "42",
            "--rtt-ms",
            "120",
            "--jitter-ms",
            "20",
            "--loss-pct",
            "5",
            "--reorder-pct",
            "10",
        ]);
        verify(&r);
        let round = &r["round"];
        assert_ne!(round["result"], "inProgress");
        assert!(round["hits"].as_u64().unwrap() > 0);
        match mode {
            "slayer" => {
                assert_eq!(round["score"], round["eliminations"]);
                assert!(round["score"].as_array().unwrap().iter().any(|s| s == 30));
            }
            "ctf" => {
                assert_eq!(round["score"], json!([2, 0]));
                assert_eq!(round["pickups"], 3);
                assert_eq!(round["drops"], 1);
                assert_eq!(round["returns"], 1);
            }
            _ => {
                assert_eq!(round["cartProgress"], 600);
                assert!(round["contestedTicks"].as_u64().unwrap() > 0);
                assert_eq!(round["result"], "blue");
            }
        }
    }
}

#[test]
fn benchmark_measures_three_profiles_for_each_mode() {
    let r = report(&["benchmark", "--ticks", "30"]);
    let runs = r["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 9);
    for (i, run) in runs.iter().enumerate() {
        verify(run);
        assert_eq!(run["example"], ["slayer", "ctf", "payload"][i / 3]);
        assert_eq!(run["profile"], ["clean", "jitter", "impaired"][i % 3]);
        assert_eq!(run["inputTicks"], 30);
        if i % 3 == 0 {
            assert_eq!(run["ticks"], 30);
            assert_eq!(run["performance"]["snapshotHzPerClient"], 30.0);
            assert_eq!(run["traffic"]["deltaFrames"], 30 * 12);
            assert_eq!(run["traffic"]["webSocketHeaderBytes"], 30 * 12 * 8 + 12 * 4);
        } else {
            assert!(run["performance"]["ackMs"]["p95"].as_f64().unwrap() > 60.);
        }
    }
}

#[test]
fn protected_snapshots_recover_and_repeat_when_every_first_attempt_is_lost() {
    let args = [
        "simulate",
        "--example",
        "payload",
        "--ticks",
        "80",
        "--rtt-ms",
        "1000",
        "--jitter-ms",
        "500",
        "--loss-pct",
        "100",
        "--reorder-pct",
        "100",
    ];
    let a = report(&args);
    let b = report(&args);
    verify(&a);
    for key in ["stateHash", "traffic", "clients", "round"] {
        assert_eq!(a[key], b[key]);
    }
    for c in a["clients"].as_array().unwrap() {
        assert_eq!(c["link"]["inputRetries"], 80);
        assert!(c["link"]["snapshotRetries"].as_u64().unwrap() > 0);
    }
}

#[test]
fn team_rules() {
    assert!(
        Command::new("python3")
            .arg("tests/team_rules.py")
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn hero_benchmarks_exercise_all_roles_and_modes() {
    let result = report(&["benchmark", "--example", "heroes", "--ticks", "300"]);
    let runs = result["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 9);
    for (i, r) in runs.iter().enumerate() {
        verify(r);
        assert_eq!(r["mode"], ["slayer", "ctf", "payload"][i / 3]);
        assert!((151..=181).contains(&r["heroes"]["startTick"].as_u64().unwrap()));
        for role in ["warden", "medic", "striker"] {
            assert!(r["heroes"]["casts"][role].as_u64().unwrap() > 0);
        }
    }
}
