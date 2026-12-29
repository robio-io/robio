// SPDX-License-Identifier: MPL-2.0
use serde_json::Value;
use std::{
    io::{BufRead, BufReader},
    net::TcpStream,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tungstenite::{Bytes, Message, WebSocket};
const ROBIO: &str = env!("CARGO_BIN_EXE_robio");
type Socket = WebSocket<TcpStream>;
struct Room {
    dir: PathBuf,
    process: Child,
    url: String,
    key: Vec<u8>,
    protocol: u8,
}

impl Room {
    fn create(example: &str) -> Self {
        Self::with_network(example, "base", &[])
    }
    fn with_network(example: &str, id: &str, network: &[&str]) -> Self {
        let dir =
            std::env::temp_dir().join(format!("robio-live-{}-{example}-{id}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let init = || {
            Command::new(ROBIO)
                .args(["init", "--json", "--example", example])
                .arg(&dir)
                .output()
                .unwrap()
        };
        assert!(init().status.success());
        assert!(!init().status.success());
        assert!(
            Command::new(ROBIO)
                .arg("check")
                .arg(&dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        let scenario = Command::new(ROBIO)
            .arg("test")
            .arg(&dir)
            .arg("--json")
            .output()
            .unwrap();
        assert!(scenario.status.success(), "{scenario:?}");
        Self::start(dir, network)
    }

    fn start(dir: PathBuf, network: &[&str]) -> Self {
        let mut process = Command::new(ROBIO)
            .args(["dev", "--json"])
            .args(network)
            .arg(&dir)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(process.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(ready["event"], "ready", "{line}");
        let hex = ready["roomKey"].as_str().unwrap();
        let key = (0..32)
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        Self {
            dir,
            process,
            url: ready["url"].as_str().unwrap().to_owned(),
            key,
            protocol: ready["protocol"].as_u64().unwrap() as u8,
        }
    }
    fn connect(&self, resume: &[u8]) -> Socket {
        let stream = TcpStream::connect(
            self.url
                .trim_start_matches("ws://")
                .trim_end_matches("/play"),
        )
        .unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut ws = tungstenite::client(&self.url, stream).unwrap().0;
        ws.send(Message::binary(
            [&[1, self.protocol][..], &self.key, resume].concat(),
        ))
        .unwrap();
        ws
    }
}
impl Drop for Room {
    fn drop(&mut self) {
        if matches!(self.process.try_wait(), Ok(None)) {
            let _ = Command::new("kill")
                .arg("-TERM")
                .arg(self.process.id().to_string())
                .status();
            let _ = self.process.wait();
        }
        if self.dir.exists() {
            std::fs::remove_dir_all(&self.dir).unwrap();
        }
    }
}
fn recv(s: &mut Socket) -> Bytes {
    let Message::Binary(bytes) = s.read().unwrap() else {
        panic!("expected binary")
    };
    bytes
}
fn input(s: &mut Socket, seq: u32, data: &[u8]) {
    s.send(Message::binary(
        [&[5u8][..], &seq.to_le_bytes(), data].concat(),
    ))
    .unwrap();
}
fn apply(s: &mut Socket, view: &mut Vec<u8>) -> u32 {
    snapshot(s, view).1
}
fn snapshot(s: &mut Socket, view: &mut Vec<u8>) -> (u32, u32) {
    let bytes = recv(s);
    if bytes[0] == 3 {
        *view = bytes[9..].to_vec();
    } else {
        assert_eq!(bytes[0], 4);
        let mut at = 9 + view.len().div_ceil(8);
        for (i, b) in view.iter_mut().enumerate() {
            if bytes[9 + i / 8] & (1 << (i % 8)) != 0 {
                *b = bytes[at];
                at += 1;
            }
        }
        assert_eq!(at, bytes.len());
    }
    (
        u32::from_le_bytes(bytes[1..5].try_into().unwrap()),
        u32::from_le_bytes(bytes[5..9].try_into().unwrap()),
    )
}

#[test]
fn card_privacy_retry_resumption_and_old_epoch_rejection() {
    let room = Room::create("cards");
    let mut a = room.connect(&[]);
    let hello = recv(&mut a);
    let ticket = [&hello[2..3], &hello[5..]].concat();
    let mut av = Vec::new();
    assert_eq!(apply(&mut a, &mut av), 0);
    assert_eq!(av, [1, 0, 0, 0, 0, 0, 1, 4, 6]);
    let mut b = room.connect(&[]);
    assert_eq!(recv(&mut b)[2], 1);
    let mut bv = Vec::new();
    apply(&mut b, &mut bv);
    assert_eq!(bv, [1, 0, 0, 0, 0, 0, 2, 3, 5]);
    assert_eq!(recv(&mut room.connect(&[]))[..], [7]);
    input(&mut a, 1, &[1, 6]);
    assert_eq!(apply(&mut a, &mut av), 1);
    assert_eq!(av, [1, 0, 0, 0, 0, 6, 1, 4]);
    // B receives no notification or hidden value on A's bid.
    input(&mut b, 1, &[1, 3]);
    assert_eq!(apply(&mut b, &mut bv), 1);
    assert_eq!(bv, [2, 1, 0, 6, 3, 0, 2, 5]);
    let mut replacement = room.connect(&ticket);
    let new = recv(&mut replacement);
    assert_eq!(new[2], 0);
    assert_ne!(new[5..], hello[5..]);
    assert_eq!(apply(&mut replacement, &mut av), 1);
    assert_eq!(av, [2, 1, 0, 6, 3, 0, 1, 4]);
    assert_eq!(recv(&mut room.connect(&ticket))[..], [8]);
    let _ = a.send(Message::binary(vec![5, 2, 0, 0, 0, 2, 4]));
    input(&mut replacement, 1, &[2, 4]);
    assert_eq!(apply(&mut replacement, &mut av), 1);
    assert_eq!(av[5], 0);
    input(&mut replacement, 2, &[2, 1]);
    assert_eq!(apply(&mut replacement, &mut av), 2);
    assert_eq!(av[5], 1);
    drop(replacement);
    input(&mut b, 2, &[2, 5]);
    apply(&mut b, &mut bv);
    let mut again = room.connect(&[&new[2..3], &new[5..]].concat());
    recv(&mut again);
    assert_eq!(apply(&mut again, &mut av), 2);
    assert_eq!(av, [3, 1, 1, 1, 5, 0, 4]);
    input(&mut again, 3, &[3, 4]);
    apply(&mut again, &mut av);
    input(&mut b, 3, &[3, 2]);
    apply(&mut b, &mut bv);
    apply(&mut again, &mut av);
    assert_eq!(av, bv);
    assert_eq!(av, [4, 2, 1, 4, 2, 0]);
}

fn join_duel(room: &Room) -> (Socket, Vec<u8>, u32) {
    let mut ws = room.connect(&[]);
    let hello = recv(&mut ws);
    assert_eq!(&hello[..2], &[2, 2]);
    assert_eq!(hello.len(), 31);
    let mut view = Vec::new();
    let (tick, _) = snapshot(&mut ws, &mut view);
    assert_eq!(view.len(), 33);
    (ws, view, tick)
}

fn until(ws: &mut Socket, view: &mut Vec<u8>, condition: impl Fn(u32, &[u8]) -> bool) {
    for _ in 0..100 {
        let ack = apply(ws, view);
        if condition(ack, view) {
            return;
        }
    }
    panic!("condition not reached, last view {view:?}");
}

#[test]
fn independent_fps_accepts_two_clients_and_sends_compact_damage_updates() {
    let room = Room::create("duel");
    let (mut a, mut state, _) = join_duel(&room);
    let (mut b, mut other, _) = join_duel(&room);
    assert_eq!(state, other);
    input(&mut a, 1, &[16, 1, 0, 1, 0]);
    until(&mut a, &mut state, |ack, _| ack == 1);
    until(&mut b, &mut other, |_, v| v[16] == 50);
    assert_eq!(&state[..24], &other[..24]);
    assert_eq!(state[28], 2);
    assert_eq!(other[28], 0);
    until(&mut a, &mut state, |_, v| v[9] == 0);
    input(&mut a, 2, &[16, 1, 0, 1, 0]);
    until(&mut a, &mut state, |ack, _| ack == 2);
    assert_eq!(state[16], 0);
    assert_eq!(state[7], 1);
    until(&mut a, &mut state, |_, v| v[16] == 100);
    assert_eq!(state[22], 2);
    input(&mut a, 3, &[16, 1, 0, 1, 0]);
    until(&mut a, &mut state, |ack, _| ack == 3);
    assert_eq!(state[28], 3);
    assert_eq!(state[16], 100);
}

#[test]
fn live_fractional_edge_under_delay_jitter_and_loss() {
    for (label, cap, inside, hit) in [
        ("in", "500", true, true),
        ("out", "500", false, false),
        ("off", "0", true, false),
    ] {
        let room = Room::with_network(
            "duel",
            label,
            &[
                "--rtt-ms",
                "100",
                "--jitter-ms",
                "20",
                "--max-rewind-ms",
                cap,
                "--loss-pct",
                "5",
                "--reorder-pct",
                "10",
            ],
        );
        let (mut a, mut state, initial) = join_duel(&room);
        let (mut b, _, _) = join_duel(&room);
        for seq in 1..=4 {
            input(&mut b, seq, &[32, 1, 0, 1, 0]);
        }
        // Opponent strafes from y=500 to y=532. The ray grazes at 530.
        // Choose adjacent delivered samples, including any missing ticks.
        let (mut left, mut y) = (initial, 500u32);
        let mut fired = false;
        for _ in 0..50 {
            let (right, _) = snapshot(&mut a, &mut state);
            let next = u32::from(u16::from_le_bytes(state[12..14].try_into().unwrap()));
            if next > 530 {
                let edge = (530 - y) * 256 / (next - y);
                let weight = if inside { edge - 1 } else { edge + 2 };
                let mut msg = vec![6, 1, 0, 0, 0];
                msg.extend(left.to_le_bytes());
                msg.extend([(right - left) as u8, weight as u8, 16, 1, 0, 1, 0]);
                a.send(Message::binary(msg)).unwrap();
                fired = true;
                break;
            }
            (left, y) = (right, next);
        }
        assert!(fired);
        until(&mut a, &mut state, |ack, _| ack == 1);
        assert_eq!(state[28], if hit { 2 } else { 1 }, "{label} {state:?}");
        assert_eq!(state[16], if hit { 50 } else { 100 });
        assert_eq!(i16::from_le_bytes(state[31..33].try_into().unwrap()), -200);
        let margin = i16::from_le_bytes(state[29..31].try_into().unwrap());
        if cap != "0" {
            assert!((1..=25).contains(&margin.abs()));
            assert_eq!(margin > 0, inside);
        }
        let age = u16::from_le_bytes(state[26..28].try_into().unwrap());
        assert_eq!(age == 0, cap == "0");
        assert!(age <= 15 * 256);
    }
}

#[test]
fn live_retries_and_resume_replace_queued_inputs() {
    let room = Room::with_network("duel", "retry", &["--loss-pct", "100", "--rtt-ms", "300"]);
    let mut ws = room.connect(&[]);
    let welcome = recv(&mut ws);
    let mut state = Vec::new();
    apply(&mut ws, &mut state);
    input(&mut ws, 1, &[1, 1, 0, 1, 0]);
    input(&mut ws, 1, &[1, 1, 0, 1, 0]);
    until(&mut ws, &mut state, |ack, _| ack == 1);
    assert_eq!(state[0], 208);
    input(&mut ws, 2, &[1, 1, 0, 1, 0]);
    let mut another = room.connect(&[&welcome[2..3], &welcome[5..21]].concat());
    recv(&mut another);
    assert_eq!(apply(&mut another, &mut state), 1);
    input(&mut another, 2, &[2, 1, 0, 1, 0]);
    until(&mut another, &mut state, |ack, _| ack == 2);
    assert_eq!(state[0], 200);
}

#[test]
#[ignore = "local throughput probe, run in release mode"]
fn hundred_seat_echo() {
    let dir = std::env::temp_dir().join(format!("robio-echo-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(
        dir.join("robio.json"),
        r#"{"protocol":1,"command":["python3","echo.py"],"tickHz":60,"seats":100}"#,
    )
    .unwrap();
    std::fs::write(dir.join("echo.py"),format!("views=[bytes(64)]*100\ndef step(tick,commands):\n    for i,c in enumerate(commands):\n        if c: views[i]=c.ljust(64, bytes(1))\n    return views\n{}",include_str!("../examples/loop.py").replace("assert seats == capacity","assert seats == 100"))).unwrap();
    let room = Room::start(dir, &[]);
    let mut clients: Vec<_> = (0..100)
        .map(|i| {
            let mut ws = room.connect(&[]);
            assert_eq!(recv(&mut ws)[2], i);
            let mut view = Vec::new();
            apply(&mut ws, &mut view);
            (ws, view)
        })
        .collect();
    let start = std::time::Instant::now();
    for seq in 1..=120 {
        for (id, (ws, _)) in clients.iter_mut().enumerate() {
            input(ws, seq, &[id as u8, seq as u8]);
        }
        for (id, (ws, view)) in clients.iter_mut().enumerate() {
            assert_eq!(apply(ws, view), seq);
            assert_eq!(view[..2], [id as u8, seq as u8]);
        }
    }
    eprintln!("12000 individual acknowledgements in {:?}", start.elapsed());
}

#[test]
fn invalid_projects_and_broken_game_commits_fail_closed() {
    let dir = std::env::temp_dir().join(format!("robio-invalid-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let run = |cmd: &str| {
        let result = Command::new(ROBIO)
            .args([cmd, "--json"])
            .arg(&dir)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let manifest = dir.join("robio.json");
    std::fs::write(
        &manifest,
        r#"{"protocol":1,"seats":0,"tickHz":60,"command":["python3"]}"#,
    )
    .unwrap();
    assert_eq!(run("check")["code"], "invalid_project");
    std::fs::write(
        &manifest,
        r#"{"protocol":1,"seats":2,"tickHz":60,"command":["python3","broken.py"]}"#,
    )
    .unwrap();
    assert!(
        run("check")["message"]
            .as_str()
            .unwrap()
            .contains("command[1]")
    );
    for body in [
        "import sys; sys.exit(1)",
        "import socket; s=socket.socket(fileno=0); s.recv(9); s.sendall(bytes([1,0,7,255,255]))",
        "import time; time.sleep(30)",
    ] {
        std::fs::write(dir.join("broken.py"), body).unwrap();
        let result = run("dev");
        assert_eq!(result["code"], "runtime_failed");
        assert!(result["message"].as_str().unwrap().contains("tick 0"));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn team_starters_pass_scenarios_and_admit_twelve_seats() {
    for (id, mode) in ["slayer", "ctf", "payload"].iter().enumerate() {
        let room = Room::create(mode);
        let mut clients = Vec::new();
        for seat in 0..12 {
            let mut client = room.connect(&[]);
            assert_eq!(recv(&mut client)[..5], [2, 2, seat, 12, 30]);
            let baseline = recv(&mut client);
            assert_eq!(baseline.len(), 186);
            assert_eq!(baseline[9 + 144], id as u8);
            clients.push(client);
        }
        assert_eq!(recv(&mut room.connect(&[]))[..], [7]);
    }
}

#[test]
#[ignore = "paced 100-player room with real sockets"]
fn hundred_seat_royale() {
    let room = Room::with_network(
        "royale",
        "paced",
        &[
            "--rtt-ms",
            "120",
            "--jitter-ms",
            "20",
            "--loss-pct",
            "5",
            "--reorder-pct",
            "10",
        ],
    );
    let mut clients: Vec<_> = (0..100)
        .map(|id| {
            let mut ws = room.connect(&[]);
            assert_eq!(recv(&mut ws)[..5], [2, 2, id, 100, 30]);
            let mut view = Vec::new();
            let (tick, ack) = snapshot(&mut ws, &mut view);
            assert_eq!(ack, 0);
            (ws, view, tick)
        })
        .collect();
    assert_eq!(recv(&mut room.connect(&[]))[..], [7]);
    // Each client receives private updates even before its first input.
    for (ws, _, _) in &mut clients {
        for seq in 1..=12 {
            input(ws, seq, &[10, 45, 0]);
        }
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    for (i, (ws, view, last)) in clients.iter_mut().enumerate() {
        loop {
            assert!(std::time::Instant::now() < deadline);
            let (tick, ack) = snapshot(ws, view);
            assert!(tick > *last);
            *last = tick;
            assert!(view.len() >= 19 && (view.len() - 19).is_multiple_of(6));
            let x = i32::from(u16::from_le_bytes([view[12], view[13]]));
            let y = i32::from(u16::from_le_bytes([view[14], view[15]]));
            for actor in view[19..].as_chunks::<6>().0 {
                let dx = i32::from(u16::from_le_bytes([actor[1], actor[2]])) - x;
                let dy = i32::from(u16::from_le_bytes([actor[3], actor[4]])) - y;
                assert!(
                    actor[0] as usize != i
                        && actor[5] > 0
                        && view[16] > 0
                        && dx * dx + dy * dy <= 800 * 800
                );
            }
            if ack == 12 {
                break;
            }
        }
    }
}

fn stop_room(room: &mut Room) -> Value {
    assert!(
        Command::new("kill")
            .arg("-TERM")
            .arg(room.process.id().to_string())
            .status()
            .unwrap()
            .success()
    );
    let mut line = String::new();
    BufReader::new(room.process.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(room.process.wait().unwrap().success(), "{line}");
    serde_json::from_str(&line).unwrap()
}
fn replay_room(room: &Room, file: &str, ok: bool) -> Value {
    let out = Command::new(ROBIO)
        .arg("replay")
        .arg(file)
        .arg("--project")
        .arg(&room.dir)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.success(), ok, "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn journal_survives_worker_crash_recovers_without_duplicate_bid_and_detects_corruption() {
    let dir = std::env::temp_dir().join(format!("robio-journal-{}", std::process::id()));
    assert!(
        Command::new(ROBIO)
            .arg("init")
            .arg(&dir)
            .args(["--example", "cards"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let rules = dir.join("game.py");
    let game = std::fs::read_to_string(&rules).unwrap();
    let crash = r#"
    import os
    if tick == 2 and not os.path.exists("once"):
        open("once","w").close()
        os._exit(37)
    global round_id"#;
    std::fs::write(&rules, game.replace("    global round_id", crash)).unwrap();
    let path = dir.join("room.rbj");
    let file = path.to_str().unwrap();
    let mut room = Room::start(dir.clone(), &["--journal", file]);
    let mut a = room.connect(&[]);
    assert_eq!(recv(&mut a)[2], 0);
    let mut va = vec![];
    apply(&mut a, &mut va);
    let mut b = room.connect(&[]);
    assert_eq!(recv(&mut b)[2], 1);
    let mut vb = vec![];
    apply(&mut b, &mut vb);
    input(&mut a, 1, &[1, 6]);
    assert_eq!(apply(&mut a, &mut va), 1);
    assert_eq!(va[5], 6);
    input(&mut b, 1, &[1, 5]);
    assert_eq!(apply(&mut b, &mut vb), 1);
    assert_eq!(apply(&mut a, &mut va), 1);
    assert_eq!(va[..5], [2, 1, 0, 6, 5]);
    assert_eq!(replay_room(&room, file, false)["code"], "invalid_journal");
    let stopped = stop_room(&mut room);
    assert_eq!(stopped["workerRestarts"], 1);
    assert_eq!(stopped["ticks"], 2);
    let result = replay_room(&room, file, true);
    assert_eq!(stopped["journalHash"], result["journalHash"]);
    assert_eq!(result["acks"], serde_json::json!([1, 1]));
    let mut restored = Room::start(dir.clone(), &["--resume-from", file]);
    assert_ne!(restored.key, room.key);
    let mut c = restored.connect(&[]);
    recv(&mut c);
    let mut vc = vec![];
    assert_eq!(snapshot(&mut c, &mut vc), (2, 1));
    assert_eq!(vc, va);
    input(&mut c, 2, &[2, 1]);
    assert_eq!(apply(&mut c, &mut vc), 2);
    stop_room(&mut restored);
    assert_eq!(
        replay_room(&room, file, true)["acks"],
        serde_json::json!([2, 1])
    );
    let original = std::fs::read(&path).unwrap();
    let mut damaged = original.clone();
    // Damage a request byte after the format 3 header and record length.
    assert_eq!(&damaged[..5], b"RBJL\x03");
    damaged[24 + 4 + 5] ^= 1;
    std::fs::write(&path, damaged).unwrap();
    assert!(
        replay_room(&room, file, false)["message"]
            .as_str()
            .unwrap()
            .contains("checksum mismatch")
    );
    std::fs::write(&path, &original[..original.len() - 1]).unwrap();
    replay_room(&room, file, false);
    let repaired = dir.join("prefix.rbj");
    let output = Command::new(ROBIO)
        .arg("replay")
        .arg(file)
        .arg("--project")
        .arg(&dir)
        .arg("--repair-to")
        .arg(&repaired)
        .arg("--json")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        replay_room(&room, repaired.to_str().unwrap(), true)["ticks"],
        2
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        original[..original.len() - 1]
    );
    std::fs::write(&path, original).unwrap();
    std::fs::write(&rules, game.replace("[1, 4, 6]", "[1, 4, 9]")).unwrap();
    assert!(
        replay_room(&room, file, false)["message"]
            .as_str()
            .unwrap()
            .contains("invalid game view")
    );
    // A well-formed but different view must still fail the journal digest.
    std::fs::write(&rules, game.replace("[1, 4, 6]", "[1, 4, 5]")).unwrap();
    assert!(
        replay_room(&room, file, false)["message"]
            .as_str()
            .unwrap()
            .contains("view mismatch")
    );
}

#[test]
fn journal_keeps_live_v2_timing_under_loss() {
    let dir = std::env::temp_dir().join(format!("robio-journal-v2-{}", std::process::id()));
    assert!(
        Command::new(ROBIO)
            .arg("init")
            .arg(&dir)
            .args(["--example", "duel"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let path = dir.join("duel.rbj");
    let file = path.to_str().unwrap();
    let mut room = Room::start(
        dir,
        &[
            "--journal",
            file,
            "--rtt-ms",
            "120",
            "--loss-pct",
            "10",
            "--jitter-ms",
            "15",
        ],
    );
    let mut a = room.connect(&[]);
    recv(&mut a);
    let mut view = Vec::new();
    let (tick, _) = snapshot(&mut a, &mut view);
    let mut order = vec![6, 1, 0, 0, 0];
    order.extend(tick.to_le_bytes());
    order.extend([0, 0, 16, 1, 0, 1, 0]);
    a.send(Message::binary(order)).unwrap();
    while apply(&mut a, &mut view) < 1 {}
    let stopped = stop_room(&mut room);
    let report = replay_room(&room, file, true);
    assert_eq!(report["journalHash"], stopped["journalHash"]);
    assert_eq!(report["acks"], serde_json::json!([1, 0]));
}

#[test]
fn invalid_declared_input_disconnects_only_the_sender_before_the_game_sees_it() {
    let room = Room::with_network("cards", "layout", &[]);
    let mut a = room.connect(&[]);
    let hello = recv(&mut a);
    let ticket = [&hello[2..3], &hello[5..]].concat();
    recv(&mut a);
    let mut b = room.connect(&[]);
    recv(&mut b);
    recv(&mut b);
    input(&mut a, 1, &[1, 7]);
    assert!(a.read().is_err());
    input(&mut b, 1, &[1, 5]);
    assert_eq!(recv(&mut b)[5], 1);
    let mut resumed = room.connect(&ticket);
    recv(&mut resumed);
    let mut view = Vec::new();
    assert_eq!(snapshot(&mut resumed, &mut view), (1, 0));
    assert_eq!(view, [1, 0, 0, 0, 0, 0, 1, 4, 6]);
}

#[test]
fn native_presence_wakes_idle_games_and_replays_disconnects_and_resumes() {
    let dir = std::env::temp_dir().join(format!("robio-ready-{}", std::process::id()));
    let build = Command::new("python3")
        .arg("examples/ready/build.py")
        .arg(&dir)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let check = |wire: bool| {
        let mut command = Command::new(ROBIO);
        command.arg("test").arg(&dir).arg("--json");
        if wire {
            command.arg("--wire");
        }
        let result = command.output().unwrap();
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    assert_eq!(check(false)["viewHash"], check(true)["viewHash"]);
    let path = dir.join("lobby.rbj");
    let file = path.to_str().unwrap();
    let mut room = Room::start(dir.clone(), &["--journal", file]);
    let mut a = room.connect(&[]);
    recv(&mut a);
    let mut va = vec![];
    assert_eq!(snapshot(&mut a, &mut va), (0, 0));
    assert_eq!(va, [0, 0]);
    assert_eq!(snapshot(&mut a, &mut va), (1, 0));
    assert_eq!(va, [1, 0]);
    let mut b = room.connect(&[]);
    let hello = recv(&mut b);
    let ticket = [&hello[2..3], &hello[5..]].concat();
    assert_eq!(snapshot(&mut a, &mut va), (2, 0));
    assert_eq!(va, [3, 0]);
    input(&mut a, 1, &[1]);
    assert_eq!(snapshot(&mut a, &mut va), (3, 1));
    assert_eq!(va, [3, 1]);
    input(&mut b, 1, &[1]);
    assert_eq!(snapshot(&mut a, &mut va), (4, 1));
    assert_eq!(va, [3, 3]);
    drop(b);
    assert_eq!(snapshot(&mut a, &mut va), (5, 1));
    assert_eq!(va, [1, 1]);
    let mut b = room.connect(&ticket);
    assert_eq!(recv(&mut b)[2], 1);
    assert_eq!(snapshot(&mut a, &mut va), (6, 1));
    assert_eq!(va, [3, 1]);
    let stopped = stop_room(&mut room);
    assert_eq!(stopped["ticks"], 6);
    let replay = replay_room(&room, file, true);
    assert_eq!(replay["journalHash"], stopped["journalHash"]);
    assert_eq!(replay["acks"], serde_json::json!([1, 1]));
    let mut restored = Room::start(dir.clone(), &["--resume-from", file]);
    let mut a = restored.connect(&[]);
    recv(&mut a);
    assert_eq!(snapshot(&mut a, &mut va), (7, 1));
    assert_eq!(va, [0, 0]);
    assert_eq!(snapshot(&mut a, &mut va), (8, 1));
    assert_eq!(va, [1, 0]);
    stop_room(&mut restored);
    let manifest = dir.join("robio.json");
    let text = std::fs::read_to_string(&manifest)
        .unwrap()
        .replace("true", "false");
    std::fs::write(manifest, text).unwrap();
    replay_room(&restored, file, false);
}

#[test]
fn presence_spans_partial_bytes_and_the_full_v2_seat_limit() {
    for n in [1u8, 9, 127, 128] {
        let dir = std::env::temp_dir().join(format!("robio-presence-{n}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let manifest = serde_json::json!({"command":["python3","game.py"],"protocol":2,"seats":n,"tickHz":30,"presence":true});
        std::fs::write(dir.join("robio.json"), manifest.to_string()).unwrap();
        std::fs::write(
            dir.join("game.py"),
            r#"
import socket,struct
s=socket.socket(fileno=0)
r=s.makefile("rb")
while h:=r.read(5):
    tick,n=struct.unpack("<IB",h)
    size=(n+7)//8
    mask=r.read(size)
    for i in range(n):
        length,=struct.unpack("<H",r.read(2))
        assert r.read(3)==bytes(3)
        assert r.read(length)==(b"x" if tick and not i else b"")
    s.sendall((struct.pack("<H",size)+mask)*n)
"#,
        )
        .unwrap();
        let size = usize::from(n).div_ceil(8);
        let mask = (u128::MAX >> (128 - n)).to_le_bytes();
        let cases = serde_json::json!([
            {"tick":0,"expect":[vec![0u8;size]]},
            {"tick":1,"inputs":[[120]],"expect":[&mask[..size]]}
        ]);
        std::fs::write(dir.join("scenario.json"), cases.to_string()).unwrap();
        let mut hash = Value::Null;
        for wire in [false, true] {
            let mut command = Command::new(ROBIO);
            command.arg("test").arg(&dir).arg("--json");
            if wire {
                command.arg("--wire");
            }
            let out = command.output().unwrap();
            assert!(out.status.success(), "{out:?}");
            let result: Value = serde_json::from_slice(&out.stdout).unwrap();
            if wire {
                assert_eq!(result["viewHash"], hash);
            }
            hash = result["viewHash"].clone();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn journals_refuse_incompatible_contracts_before_launch_and_read_legacy_records() {
    let dir = std::env::temp_dir().join(format!("robio-contract-{}", std::process::id()));
    let init = Command::new(ROBIO)
        .arg("init")
        .arg(&dir)
        .args(["--example", "cards", "--json"])
        .output()
        .unwrap();
    assert!(init.status.success());
    let id: Value = serde_json::from_slice(&init.stdout).unwrap();
    let path = dir.join("new.rbj");
    let file = path.to_str().unwrap();
    let mut room = Room::start(dir.clone(), &["--journal", file]);
    stop_room(&mut room);
    assert_eq!(
        replay_room(&room, file, true)["contractId"],
        id["contractId"]
    );
    let manifest = dir.join("robio.json");
    let mut m: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    m["ruleset"] = serde_json::json!("cards-v2");
    std::fs::write(&manifest, m.to_string()).unwrap();
    let script = dir.join("game.py");
    let old = std::fs::read(&script).unwrap();
    std::fs::write(&script, "open('executed','w')").unwrap();
    assert!(
        replay_room(&room, file, false)["message"]
            .as_str()
            .unwrap()
            .contains("original game contract")
    );
    assert!(
        !Command::new(ROBIO)
            .arg("dev")
            .arg(&dir)
            .args(["--resume-from", file, "--json"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!dir.join("executed").exists());
    std::fs::write(&script, old).unwrap();
    // A real, committed tick zero from the previous format.
    let fixture = "52424a4c010102000900000000000000020000000036bebe41c208416093757cf4249b7d505d9e08e50024f5e6bb4dbcd5e3a9b37aa5ad1f5e5f93e1b653efcadade42902522f927c57ce2d8085c6cf96909e4509e";
    let data: Vec<u8> = (0..fixture.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&fixture[i..i + 2], 16).unwrap())
        .collect();
    std::fs::write(&path, &data).unwrap();
    replay_room(&room, file, false);
    m.as_object_mut().unwrap().remove("ruleset");
    std::fs::write(&manifest, m.to_string()).unwrap();
    let replay = replay_room(&room, file, true);
    assert!(replay["contractId"].is_null());
    assert_eq!(replay["ticks"], 0);
}

#[cfg(feature = "wasm")]
#[path = "live/lan.rs"]
mod lan;
