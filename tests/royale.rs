// SPDX-License-Identifier: MPL-2.0
use serde_json::Value;
use std::process::Command;

fn run(args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_robio"))
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let r: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(r["ok"], true);
    r
}

fn check(run: &Value) {
    assert_eq!(run["participants"], 100);
    let clients = run["clients"].as_array().unwrap();
    assert_eq!(clients.len(), 100);
    for (seat, player) in clients.iter().enumerate() {
        assert_eq!(player["seat"], seat);
        assert_eq!(player["acknowledgedInputs"], player["submittedInputs"]);
        assert!(player["submittedInputs"].as_u64().unwrap() <= run["inputTicks"].as_u64().unwrap());
    }
    let commands: u64 = clients
        .iter()
        .map(|c| c["submittedInputs"].as_u64().unwrap())
        .sum();
    let skipped: u64 = clients
        .iter()
        .map(|c| c["link"]["idleSnapshotsSkipped"].as_u64().unwrap())
        .sum();
    assert_eq!(run["idleSnapshots"]["skipped"], skipped);
    assert_eq!(run["idleSnapshots"]["submittedInputs"], commands);
    assert_eq!(
        commands + run["idleSnapshots"]["avoidedInputs"].as_u64().unwrap(),
        100 * run["inputTicks"].as_u64().unwrap()
    );
    assert!(commands > 0);
    for key in [
        "inputBytes",
        "snapshotBytes",
        "webSocketHeaderBytes",
        "fullFrames",
        "deltaFrames",
    ] {
        let sum: u64 = clients
            .iter()
            .map(|c| c["traffic"][key].as_u64().unwrap())
            .sum();
        assert_eq!(sum, run["traffic"][key].as_u64().unwrap());
    }
    assert_eq!(run["assertions"]["interestVerified"], true);
    assert_eq!(run["assertions"]["allDeliveredViewsVerified"], true);
    assert_eq!(run["interest"]["policy"], "grid");
    assert!(run["interest"]["excludedPct"].as_f64().unwrap() > 0.);
    assert!(run["performance"]["stepUs"]["p95"].as_f64().unwrap() > 0.);
}

#[test]
fn paired_100_socket_benchmarks_verify_the_same_world() {
    let matrix = run(&["benchmark", "--example", "royale", "--ticks", "115"]);
    let runs = matrix["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 3);
    for (profile, r) in ["clean", "jitter", "impaired"].iter().zip(runs) {
        check(r);
        assert_eq!(r["profile"], *profile);
        assert_eq!(r["broadcast"]["interest"]["policy"], "broadcast");
        assert_eq!(r["broadcast"]["interest"]["maxVisible"], 99);
        assert_eq!(r["broadcast"]["stateHash"], r["stateHash"]);
        assert_eq!(r["broadcast"]["inputHash"], r["inputHash"]);
        assert_eq!(r["assertions"]["sameWorldAsBroadcast"], true);
        assert_eq!(r["assertions"]["sameActiveWorldAsContinuous"], true);
        assert_eq!(r["activeStateHash"], r["continuous"]["activeStateHash"]);
        assert_eq!(r["inputTicks"], r["continuous"]["inputTicks"]);
        for (run, framed) in [
            (r, &r["idleSnapshots"]["framedBytes"]),
            (&r["continuous"], &r["continuous"]["framedBytes"]),
        ] {
            let sum: u64 = ["inputBytes", "snapshotBytes", "webSocketHeaderBytes"]
                .iter()
                .map(|key| run["traffic"][*key].as_u64().unwrap())
                .sum();
            assert_eq!(framed.as_u64(), Some(sum));
        }
        assert!(r["interest"]["entries"].as_u64().unwrap() > 0);
        assert!(r["interest"]["exits"].as_u64().unwrap() > 0);
        let ratio = r["traffic"]["snapshotBytes"].as_f64().unwrap()
            / r["broadcast"]["traffic"]["snapshotBytes"].as_f64().unwrap();
        assert!(ratio < 1.);
        assert!(
            (r["interest"]["bandwidthSavingsPct"].as_f64().unwrap() - 100. * (1. - ratio)).abs()
                < 1e-6
        );
        assert!(r["traffic"]["peakOneSecondDownKbps"].as_f64().unwrap() > 0.);
    }
}

#[test]
fn last_survivor_under_asymmetric_loss_and_reordering() {
    let r = run(&[
        "simulate",
        "--example",
        "battle-royale",
        "--seed",
        "42",
        "--rtt-ms",
        "150",
        "--uplink-pct",
        "60",
        "--jitter-ms",
        "35",
        "--loss-pct",
        "5",
        "--reorder-pct",
        "10",
    ]);
    check(&r);
    assert!(r["idleSnapshots"]["avoidedInputs"].as_u64().unwrap() > 100);
    assert!(r["idleSnapshots"]["skipped"].as_u64().unwrap() > 100);
    assert_eq!(r["round"]["alive"], 1);
    let winner = r["round"]["winnerSeat"].as_u64().unwrap() as usize;
    assert_eq!(r["clients"][winner]["submittedInputs"], r["inputTicks"]);
    assert_eq!(r["round"]["result"], "winner");
    assert!(r["round"]["winnerSeat"].as_u64().unwrap() < 100);
    assert_eq!(r["round"]["eliminations"], 99);
    assert!(r["round"]["stormEliminations"].as_u64().unwrap() > 0);
    assert!(r["round"]["hits"].as_u64().unwrap() > 0);
}

#[test]
fn private_snapshots_recover_deterministically_under_total_first_attempt_loss() {
    let args = [
        "simulate",
        "--example",
        "royale",
        "--seed",
        "71",
        "--ticks",
        "40",
        "--rtt-ms",
        "1000",
        "--jitter-ms",
        "500",
        "--reorder-pct",
        "100",
        "--loss-pct",
        "100",
    ];
    let a = run(&args);
    let b = run(&args);
    check(&a);
    for key in [
        "traffic",
        "clients",
        "round",
        "stateHash",
        "inputHash",
        "interest",
    ] {
        assert_eq!(a[key], b[key]);
    }
    assert!(
        a["clients"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["link"]["inputRetries"] == 40)
    );
}

#[test]
fn royale_rules() {
    assert!(
        Command::new("python3")
            .arg("tests/royale_rules.py")
            .status()
            .unwrap()
            .success()
    );
}
