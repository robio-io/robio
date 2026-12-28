// SPDX-License-Identifier: MPL-2.0
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};

struct Project(PathBuf);
impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
impl Project {
    fn new(id: &str, n: usize, hz: usize) -> Self {
        let root = std::env::temp_dir().join(format!("robio-load-{id}-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let manifest = json!({"protocol":2,"seats":n,"tickHz":hz,"command":["python3","game.py"]});
        fs::write(root.join("robio.json"), manifest.to_string()).unwrap();
        let inputs: Vec<_> = (0..n).map(|i| vec![i; 512]).collect();
        fs::write(
            root.join("scenario.json"),
            json!([{"tick":1,"inputs":inputs}]).to_string(),
        )
        .unwrap();
        fs::write(
            root.join("game.py"),
            format!(
                "PROTOCOL=2\nSEATS={n}\n{}\n{}",
                r#"
def step(tick,commands,timing):
    result = []
    for i,cmd in enumerate(commands):
        assert not cmd or cmd == bytes([i])*512
        if SEATS==128 or i%3==0:
            view = bytes([i,tick%256])+bytes(8190)
        elif i%3==1:
            view = bytes([i,tick%256])*4096
        else:
            view = bytes([i])*(1+tick%8192)
        result.append(view)
    return result
"#,
                include_str!("../examples/loop.py")
            ),
        )
        .unwrap();
        Self(root)
    }
    fn load(&self, flags: &[&str], ok: bool) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_robio"))
            .arg("load")
            .arg(&self.0)
            .args(flags)
            .arg("--json")
            .output()
            .unwrap();
        let data: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.success(), ok, "{data}");
        assert_eq!(data["ok"], ok);
        data
    }
}

#[test]
fn supports_128_hz_without_raising_the_limit_further() {
    let p = Project::new("fast", 2, 128);
    let a = p.load(&["--ticks", "256"], true);
    assert_eq!(a["tickHz"], 128);
    assert_eq!(a["performance"]["ackMs"]["count"], 512);
    let invalid = Project::new("too-fast", 2, 129);
    invalid.load(&["--ticks", "1"], false);
}

#[test]
fn custom_views_drain_at_extreme_loss_and_track_cost() {
    let p = Project::new("mixed", 3, 30);
    let flags = [
        "--ticks",
        "75",
        "--rtt-ms",
        "1000",
        "--loss-pct",
        "100",
        "--reorder-pct",
        "100",
        "--jitter-ms",
        "500",
    ];
    let a = p.load(&flags, true);
    let b = p.load(&flags, true);
    assert_eq!(a["trajectoryHash"], b["trajectoryHash"]);
    assert_eq!(a["traffic"], b["traffic"]);
    assert_eq!(a["performance"]["ackMs"]["count"], 225);
    assert!(a["traffic"]["fullFrames"].as_u64().unwrap() > 3);
    assert!(a["traffic"]["sparseFrames"].as_u64().unwrap() > 0);
    for c in a["clients"].as_array().unwrap() {
        assert_eq!(c["acknowledgedInputs"], 75);
        assert!(c["lastViewTick"].as_u64().unwrap() >= 75);
    }
    let budget = p.load(
        &["--ticks", "10", "--max-p95-us", "0", "--max-down-kbps", "0"],
        false,
    );
    assert_eq!(budget["violations"], json!(["max_p95_us", "max_down_kbps"]));
    assert_eq!(budget["code"], "budget_exceeded");
    let memory = p.load(&["--ticks", "63", "--max-worker-rss-mib", "0"], false);
    assert_eq!(memory["violations"], json!(["max_worker_rss_mib"]));
    let worker = &memory["workerUsage"];
    assert!(worker["samples"].as_u64().unwrap() >= 3);
    assert_eq!(worker["missedSamples"], 0);
    assert!(
        worker["sampledMaxResidentBytes"].as_u64().unwrap()
            >= worker["residentBytes"].as_u64().unwrap()
    );
    assert!(worker["cpuMicros"].is_u64());
    fs::write(p.0.join("scenario.json"), r#"[{"tick":1},{"tick":1}]"#).unwrap();
    assert_eq!(p.load(&[], false)["code"], "load_failed");
}

#[test]
fn sparse_idle_periods_and_low_tick_rate() {
    let p = Project::new("idle", 1, 1);
    fs::write(p.0.join("scenario.json"), r#"[{"tick":3}]"#).unwrap();
    let a = p.load(&["--loss-pct", "100", "--rtt-ms", "1000"], true);
    assert_eq!(a["traffic"]["inputBytes"], 0);
    assert!(a["performance"]["ackMs"].is_null());
    assert!(a["clients"][0]["lastViewTick"].as_u64().unwrap() >= 3);
}

#[test]
#[ignore = "128 real socket pairs, 128 Hz and maximum payloads"]
fn full_capacity_sparse_updates() {
    let p = Project::new("capacity", 128, 128);
    let a = p.load(
        &[
            "--ticks",
            "600",
            "--rtt-ms",
            "1000",
            "--uplink-pct",
            "0",
            "--loss-pct",
            "5",
            "--reorder-pct",
            "10",
        ],
        true,
    );
    assert_eq!(a["performance"]["ackMs"]["count"], 76800);
    assert!(a["traffic"]["snapshotBytes"].as_u64().unwrap() < 2_100_000);
}

#[test]
fn idle_updates_are_private_and_preserve_receipts_transitions_and_wire_checks() {
    let p = Project::new("observer", 2, 10);
    let manifest = json!({"protocol":2,"seats":2,"tickHz":10,"command":["python3","game.py"],
        "layout":{"view":{"fields":[{"name":"alive","type":"u8"},{"name":"result","type":"u8"},{"name":"time","type":"u16"}]},
        "idleSnapshots":{"everyTicks":10,"whenAny":[{"field":"alive","equals":0},{"field":"result","notEquals":0}]}}});
    fs::write(p.0.join("robio.json"), manifest.to_string()).unwrap();
    fs::write(
        p.0.join("game.py"),
        format!(
            "PROTOCOL=2\nSEATS=2\n{}\n{}",
            r#"
def step(tick,commands,timing):
    return [struct.pack("<BBH",not 2<=tick<13,tick==7,tick),struct.pack("<BBH",1,0,tick)]
"#,
            include_str!("../examples/loop.py")
        ),
    )
    .unwrap();
    let cases = json!([{"tick":5,"inputs":[[1]],"expect":[[0,0,5,0]]},
        {"tick":7,"expect":[[0,1,7,0]]},{"tick":20,"expectAll":[1,0,20,0]}]);
    fs::write(p.0.join("scenario.json"), cases.to_string()).unwrap();
    let clean = p.load(&[], true);
    // First seat skips 3,4,6,9,11,12. ACK 5, result 7, its removal 8,
    // staggered heartbeat 10 and return to active play 13 must all arrive.
    for (id, skip) in [6, 0].into_iter().enumerate() {
        let seat = &clean["clients"][id];
        assert_eq!(seat["link"]["idleSnapshotsSkipped"], skip);
        let traffic = &seat["traffic"];
        assert_eq!(
            traffic["fullFrames"].as_u64().unwrap() + traffic["deltaFrames"].as_u64().unwrap(),
            21 - skip
        );
        assert_eq!(seat["lastViewTick"], 20);
    }
    let run = |wire: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_robio"));
        command.arg("test").arg(&p.0).arg("--json");
        if wire {
            command.arg("--wire");
        }
        let out = command.output().unwrap();
        let data: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(out.status.success(), "{data}");
        data
    };
    let wire = run(true);
    assert_eq!(wire["viewHash"], run(false)["viewHash"]);
    assert_eq!(
        wire["wire"]["traffic"]["snapshotBytes"],
        clean["traffic"]["snapshotBytes"]
    );
    let impaired = p.load(
        &[
            "--rtt-ms",
            "1000",
            "--jitter-ms",
            "500",
            "--loss-pct",
            "100",
            "--reorder-pct",
            "100",
        ],
        true,
    );
    assert_eq!(impaired["clients"][0]["acknowledgedInputs"], 1);
    assert_eq!(impaired["assertions"]["allDeliveredViewsVerified"], true);
    assert!(
        impaired["clients"][0]["link"]["idleSnapshotsSkipped"]
            .as_u64()
            .unwrap()
            > 0
    );
}

#[test]
fn paced_acknowledgements_keep_the_same_trajectory() {
    let p = Project::new("clock", 2, 60);
    let fast = p.load(&["--ticks", "12"], true);
    let paced = p.load(&["--ticks", "12", "--paced"], true);
    assert_eq!(fast["trajectoryHash"], paced["trajectoryHash"]);
    assert!(fast["performance"]["wallAckMs"].is_null());
    assert!(paced["performance"]["wallSeconds"].as_f64().unwrap() >= 0.199);
    assert!(paced["performance"]["wallAckMs"]["p95"].as_f64().unwrap() > 0.);
    for phase in ["wakeLate", "receive", "exchange", "publish"] {
        assert!(paced["performance"]["phasesUs"][phase]["max"].is_number());
    }
    let missed: u64 = ["receive", "exchange", "publish"]
        .iter()
        .map(|p| {
            paced["performance"]["largestPhaseOnMiss"][p]
                .as_u64()
                .unwrap()
        })
        .sum();
    assert_eq!(paced["performance"]["overBudgetTicks"], missed);
    assert_eq!(paced["performance"]["ackMs"]["count"], 24);
}
