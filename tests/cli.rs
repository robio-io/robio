// SPDX-License-Identifier: MPL-2.0
use serde_json::Value;
use std::process::Command;

fn run(seed: &str, expected_exit: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_robio"))
        .args(["simulate", "--example", "duel", "--seed", seed, "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(expected_exit), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1);
    serde_json::from_str(&stdout).unwrap()
}

#[test]
fn same_seed_same_duel() {
    let report = run("42", 0);
    assert_eq!(report, run("42", 0));
    assert_eq!(report["ok"], true);
    assert_eq!(report["participants"], 2);
    assert_eq!(report["ticks"], 180);
    assert_eq!(report["tickHz"], 60);
    assert_eq!(report["snapshotHz"], 20);
    // Golden digest of the entire authoritative trajectory, not just tick 180.
    assert_eq!(
        report["stateHash"],
        "0097c51ffc220aa78b5b383e70ffc4267e01b066a0300a37280ab74a2be7ac72"
    );
    for check in [
        "wallCollision",
        "turned",
        "jumped",
        "landed",
        "moved",
        "thirdClientRejected",
        "stateWriteRejected",
        "bothViewsVerified",
    ] {
        assert_eq!(report["assertions"][check], true, "{check}");
    }
    let traffic = &report["traffic"];
    assert_eq!(traffic["snapshotFrames"], 122);
    assert_eq!(traffic["deltaFrames"], 120);
    assert_eq!(traffic["snapshotPayloadBytes"], 1246);
    assert_eq!(traffic["fullSnapshotPayloadBytes"], 4514);
    assert_eq!(traffic["inputPayloadBytes"], 1009);
    assert_ne!(report["stateHash"], run("43", 0)["stateHash"]);
}

#[test]
fn invalid_seed_is_a_machine_readable_usage_error() {
    let report = run("oops", 2);
    assert_eq!(report["ok"], false);
    assert_eq!(report["code"], "invalid_arguments");
}

fn scenario(args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_robio"))
        .args(["simulate", "--example", "duel", "--seed", "42", "--json"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn jittered_wall_correction_is_reproducible_and_client_only() {
    let network = ["--rtt-ms", "100", "--jitter-ms", "20"];
    let control = scenario(&network);
    let args = [network.as_slice(), &["--wall-error-mm", "100"]].concat();
    let report = scenario(&args);
    assert_eq!(report, scenario(&args));
    assert_eq!(report["stateHash"], control["stateHash"]);
    assert_eq!(report["viewHash"], control["viewHash"]);
    assert_eq!(report["clients"][0]["maxCorrectionMm"], 100);
    assert_eq!(report["clients"][0]["corrections"], 1);
    assert_eq!(control["clients"][0]["corrections"], 0);
    assert_eq!(report["clients"][1], control["clients"][1]);
    assert!(report["ticks"].as_u64().unwrap() > 180);
    for client in report["clients"].as_array().unwrap() {
        assert_eq!(client["acknowledgedInputs"], 180);
        assert!(client["peakPendingInputs"].as_u64().unwrap() > 3);
        assert!(client["replayedInputs"].as_u64().unwrap() > 0);
        // Three discontinuities for B (two eliminations and one respawn)
        // each suppress two intermediate samples on A's remote timeline.
        let skipped = if client["seat"] == 0 { 6 } else { 0 };
        assert_eq!(
            client["interpolatedFrames"],
            report["ticks"].as_u64().unwrap() * 2 / 3 - skipped
        );
        assert_eq!(client["bufferUnderruns"], 0);
    }
}

#[test]
fn short_buffer_holds_and_recovers_without_changing_simulation() {
    let control = scenario(&["--rtt-ms", "100"]);
    let starved = scenario(&["--rtt-ms", "100", "--interpolation-ms", "0"]);
    assert_eq!(control["stateHash"], starved["stateHash"]);
    assert_eq!(control["viewHash"], starved["viewHash"]);
    assert_eq!(control["ticks"], 183);
    for i in 0..2 {
        let client = &control["clients"][i];
        assert_eq!(client["maxAckTicks"], 8);
        assert_eq!(client["maxUplinkTicks"], 3);
        assert_eq!(client["maxDownlinkTicks"], 3);
        assert_eq!(client["corrections"], 0);
        assert_eq!(client["bufferUnderruns"], 0);
        assert!(starved["clients"][i]["bufferUnderruns"].as_u64().unwrap() > 0);
        assert_eq!(starved["clients"][i]["interpolatedFrames"], 0);
    }
}

#[test]
fn high_jitter_drains_all_queues() {
    let report = scenario(&["--rtt-ms", "1000", "--jitter-ms", "500"]);
    assert_eq!(report["network"]["interpolationTicks"], 63);
    for i in 0..2 {
        assert_eq!(report["clients"][i]["bufferUnderruns"], 0);
        assert_eq!(report["clients"][i]["acknowledgedInputs"], 180);
    }
}

#[test]
fn rejects_out_of_range_network_options_before_launch() {
    for (flag, value) in [
        ("--rtt-ms", "1001"),
        ("--uplink-pct", "101"),
        ("--loss-pct", "101"),
        ("--reorder-pct", "101"),
        ("--disconnect-tick", "0"),
        ("--jitter-ms", "501"),
        ("--interpolation-ms", "2001"),
        ("--wall-error-mm", "1001"),
        ("--max-rewind-ms", "501"),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_robio"))
            .args(["simulate", "--example", "duel", "--json", flag, value])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["code"], "invalid_arguments");
    }
}

#[test]
fn close_calls_under_latency_and_jitter() {
    for (rtt, jitter) in [("0", "0"), ("40", "5"), ("100", "20"), ("120", "10")] {
        let profile = ["--rtt-ms", rtt, "--jitter-ms", jitter];
        let report = scenario(&profile);
        let round = &report["round"];
        let actions = &round["actions"];
        assert_eq!(actions[0]["result"], "Hit");
        assert_eq!(actions[0]["marginMm"], 1.0);
        assert!(actions[0]["currentMarginMm"].as_f64().unwrap() < 0.0);
        assert_eq!(actions[1]["result"], "Miss");
        assert_eq!(actions[1]["marginMm"], -1.0);
        assert_eq!(actions[1]["targetHp"], 50);
        assert_eq!(actions[4]["result"], "Duplicate");
        assert_eq!(round["events"][0]["kind"], "elimination");
        assert_eq!(round["events"][1]["kind"], "respawn");
        assert_eq!(round["events"][1]["hp"], 100);
        assert_eq!(
            round["events"][1]["tick"].as_u64().unwrap(),
            round["events"][0]["tick"].as_u64().unwrap() + 12
        );
        assert_eq!(round["events"][2]["kind"], "elimination");
        assert_eq!(round["events"].as_array().unwrap().len(), 3);
        assert_eq!(round["score"], serde_json::json!([2, 0]));
        assert_eq!(round["health"], serde_json::json!([50, 0]));
        assert_eq!(round["winner"], 0);
        assert_eq!(round["reason"], "scoreLimit");
        assert_eq!(round["generations"], serde_json::json!([1, 2]));
        assert_eq!(report["assertions"]["bothViewsVerified"], true);

        let off = scenario(&[profile.as_slice(), &["--max-rewind-ms", "0"]].concat());
        let first = &off["round"]["actions"][0];
        assert_eq!(first["tick"], actions[0]["tick"]);
        assert_eq!(first["requestedTick"], actions[0]["requestedTick"]);
        assert_eq!(first["result"], "Miss");
        assert_eq!(first["marginMm"], actions[0]["currentMarginMm"]);
        assert_eq!(first["clamped"], true);
        assert_eq!(off["round"]["health"][0], 100);
    }
}

#[test]
fn one_ms_cap_change_under_identical_jitter_crosses_the_edge() {
    for (cap, margin, verdict) in [
        ("232", -3.0, "Miss"),
        ("233", 0.0, "Hit"),
        ("234", 1.0, "Hit"),
    ] {
        let report = scenario(&[
            "--rtt-ms",
            "100",
            "--jitter-ms",
            "20",
            "--max-rewind-ms",
            cap,
        ]);
        let first = &report["round"]["actions"][0];
        assert_eq!(first["tick"], 36);
        assert_eq!(first["requestedTick"], 22);
        assert_eq!(first["marginMm"], margin);
        assert_eq!(first["result"], verdict);
    }
}

#[test]
fn stale_client_view_cannot_tag_the_respawned_player() {
    let report = scenario(&[
        "--rtt-ms",
        "100",
        "--jitter-ms",
        "20",
        "--interpolation-ms",
        "2000",
    ]);
    let round = &report["round"];
    assert_eq!(round["reason"], "timeLimit");
    assert_eq!(round["score"], serde_json::json!([1, 0]));
    assert_eq!(round["health"][1], 100);
    assert_eq!(round["actions"][5]["result"], "StaleLife");
    assert_eq!(round["actions"][6]["result"], "StaleLife");
    assert_eq!(report["assertions"]["actionReceiptsVerified"], true);
    assert_eq!(report["traffic"]["receiptBytes"], 21);
}

#[test]
fn impaired_links_converge_and_resume_at_action_boundaries() {
    for (loss, reorder, cut, rtt, jitter) in [
        ("1", "0", "1", "20", "0"),
        ("3", "15", "30", "60", "10"),
        ("5", "35", "48", "120", "30"),
        ("0", "50", "135", "0", "0"),
        ("100", "100", "180", "1000", "500"),
    ] {
        let v = scenario(&[
            "--loss-pct",
            loss,
            "--reorder-pct",
            reorder,
            "--disconnect-tick",
            cut,
            "--rtt-ms",
            rtt,
            "--jitter-ms",
            jitter,
        ]);
        assert_eq!(v["assertions"]["seatResumed"], true);
        assert_eq!(v["round"]["actions"].as_array().unwrap().len(), 7);
        assert_eq!(v["round"]["actions"][4]["result"], "Duplicate");
        for c in v["clients"].as_array().unwrap() {
            assert_eq!(c["acknowledgedInputs"], 180);
            assert_eq!(c["lostInputs"], c["inputRetries"]);
            if loss == "100" {
                assert_eq!(c["inputRetries"], 60);
            }
            if reorder == "50" {
                assert!(c["staleSnapshots"].as_u64().unwrap() > 0);
            }
        }
    }
}

#[test]
fn trace_matches_both_clients_and_identifies_first_bad_field() {
    let file = std::env::temp_dir().join(format!("robio-{}-test.trace", std::process::id()));
    let args = [
        "--loss-pct",
        "10",
        "--reorder-pct",
        "25",
        "--disconnect-tick",
        "87",
        "--rtt-ms",
        "100",
        "--jitter-ms",
        "20",
    ];
    let original = scenario(&[args.as_slice(), &["--record", file.to_str().unwrap()]].concat());
    assert_eq!(original, scenario(&args));
    let replay = |success| {
        let r = Command::new(env!("CARGO_BIN_EXE_robio"))
            .arg("replay")
            .arg(&file)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(r.status.success(), success, "{r:?}");
        serde_json::from_slice::<Value>(&r.stdout).unwrap()
    };
    let result = replay(true);
    assert_eq!(result["stateHash"], original["stateHash"]);
    assert_eq!(result["round"], original["round"]);
    for i in 0..2 {
        assert_eq!(
            result["clientViewHashes"][i],
            original["clients"][i]["viewHash"]
        );
    }
    let mut trace: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    trace["batches"][10]["steps"][1]["state"][6] = serde_json::json!(99);
    std::fs::write(&file, trace.to_string()).unwrap();
    let diff = replay(false);
    assert_eq!(diff["tick"], 32);
    assert_eq!(diff["component"], "B.x");
    trace["batches"][3]["up"][0]["transit"]["due"] = serde_json::json!(0);
    std::fs::write(&file, trace.to_string()).unwrap();
    assert_eq!(replay(false)["component"], "uplink");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn asymmetric_delays_move_latency_in_one_direction() {
    let v = scenario(&["--rtt-ms", "100", "--uplink-pct", "100"]);
    assert_eq!(v["clients"][0]["maxUplinkTicks"], 6);
    assert_eq!(v["clients"][0]["maxDownlinkTicks"], 0);
    let v = scenario(&["--rtt-ms", "100", "--uplink-pct", "0"]);
    assert_eq!(v["clients"][0]["maxUplinkTicks"], 0);
    assert_eq!(v["clients"][0]["maxDownlinkTicks"], 6);
}
