// SPDX-License-Identifier: MPL-2.0
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, StreamOwned,
    pki_types::{CertificateDer, pem::PemObject},
};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tungstenite::{Message, WebSocket, client::IntoClientRequest};
const CLI: &str = env!("CARGO_BIN_EXE_robio");
type Tls = StreamOwned<ClientConnection, TcpStream>;
struct Room {
    child: Child,
    root: PathBuf,
    ready: Value,
    bundle: Value,
    tls: Arc<ClientConfig>,
}
impl Drop for Room {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            if std::thread::panicking()
                && let Ok(out) = Command::new(CLI)
                    .args(["room", "status"])
                    .arg(self.root.join("private.json"))
                    .arg("--json")
                    .output()
                && let Ok(v) = serde_json::from_slice::<Value>(&out.stdout)
            {
                let first = v["seats"]
                    .as_array()
                    .and_then(|a| a.iter().find(|s| s["connected"] == false));
                eprintln!(
                    "failed room tick={} late={} discardedUs={} peak={} connected={} first offline={first:?}",
                    v["tick"], v["lateLoops"], v["discardedWallUs"], v["maxStepUs"], v["connected"]
                );
            }
            let _ = Command::new("kill")
                .arg("-TERM")
                .arg(self.child.id().to_string())
                .status();
        }
        let _ = self.child.wait();
        fs::remove_dir_all(&self.root).unwrap();
    }
}
impl Room {
    fn start(name: &str, ttl: u32) -> Self {
        Self::configured(name, ttl, "cards", &[])
    }
    fn configured(name: &str, ttl: u32, example: &str, extra: &[&str]) -> Self {
        let root = std::env::temp_dir().join(format!("robio-tls-{}-{name}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let init = Command::new(CLI)
            .arg("init")
            .arg(&root)
            .args(["--example", example])
            .output()
            .unwrap();
        assert!(init.status.success());
        if name == "strict" {
            let path = root.join("robio.json");
            let mut m: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            m["requireContract"] = serde_json::json!(true);
            fs::write(path, m.to_string()).unwrap();
        }
        if name == "assets" {
            let file = root.join("robio.json");
            let mut manifest: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            manifest["assets"] = serde_json::json!([
                "assets/foo.js",
                "assets/nested/theme.css",
                "assets/logic.wasm"
            ]);
            fs::write(file, manifest.to_string()).unwrap();
            fs::create_dir_all(root.join("assets/nested")).unwrap();
            fs::write(root.join("assets/foo.js"), "const original=true").unwrap();
            fs::write(root.join("assets/nested/theme.css"), "body{color:red}").unwrap();
            fs::write(root.join("assets/logic.wasm"), "placeholder").unwrap();
            fs::write(root.join("assets/secret.json"), "not for clients").unwrap();
        }
        if name.starts_with("stall-") {
            let path = root.join("game.py");
            let seconds = if name == "stall-brief" { "0.6" } else { "1.7" };
            let rules = fs::read_to_string(&path).unwrap().replace(
                "        assert seats == capacity",
                &format!("        assert seats == capacity\n        if tick == 5: __import__('time').sleep({seconds})"),
            );
            fs::write(path, rules).unwrap();
        }
        let path = root.join("private.json");
        let mut command = Command::new(CLI);
        if name.starts_with("durable-") {
            command
                .arg("host")
                .arg("--journal")
                .arg(root.join("match.rbj"));
        } else {
            command.arg("host");
        }
        if name == "stall-timeout" {
            let log = root.join("termination.json");
            fs::write(&log, []).unwrap();
            command.arg("--termination-log").arg(log);
        }
        let mut child = command
            .arg(&root)
            .args([
                "--json",
                "--port",
                "0",
                "--invite-ttl-secs",
                &ttl.to_string(),
                "--invites",
            ])
            .arg(&path)
            .args(extra)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(ready["event"], "ready", "{line}");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let bundle: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for seat in bundle["invites"].as_array().unwrap() {
            assert!(!line.contains(seat["roomKey"].as_str().unwrap()));
        }
        let mut roots = RootCertStore::empty();
        let cert = CertificateDer::from_pem_slice(
            bundle["developmentCertificatePem"]
                .as_str()
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
        roots.add(cert).unwrap();
        let tls = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        Self {
            child,
            root,
            ready,
            bundle,
            tls: Arc::new(tls),
        }
    }
    fn tcp(&self) -> TcpStream {
        let tcp = TcpStream::connect(
            self.ready["origin"]
                .as_str()
                .unwrap()
                .trim_start_matches("https://"),
        )
        .unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        tcp
    }
    fn stream(&self) -> Tls {
        StreamOwned::new(
            ClientConnection::new(self.tls.clone(), "127.0.0.1".try_into().unwrap()).unwrap(),
            self.tcp(),
        )
    }
    fn get(&self, path: &str) -> String {
        let mut s = self.stream();
        let host = self.ready["origin"]
            .as_str()
            .unwrap()
            .trim_start_matches("https://");
        write!(s, "GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut body = String::new();
        s.read_to_string(&mut body).unwrap();
        body
    }
    fn join(&self, id: usize, resume: &[u8]) -> WebSocket<Tls> {
        let mut req = self.ready["url"]
            .as_str()
            .unwrap()
            .into_client_request()
            .unwrap();
        req.headers_mut().insert(
            "Origin",
            self.ready["origin"].as_str().unwrap().parse().unwrap(),
        );
        let mut ws = tungstenite::client(req, self.stream()).unwrap().0;
        let secret = self.bundle["invites"][id]["roomKey"].as_str().unwrap();
        let mut msg = vec![1, self.ready["protocol"].as_u64().unwrap() as u8];
        for n in (0..32).step_by(2) {
            msg.push(u8::from_str_radix(&secret[n..n + 2], 16).unwrap());
        }
        msg.extend(resume);
        ws.send(Message::binary(msg)).unwrap();
        ws
    }
}
fn recv(ws: &mut WebSocket<Tls>) -> Vec<u8> {
    let Message::Binary(data) = ws.read().unwrap() else {
        panic!("binary expected")
    };
    data.to_vec()
}

#[test]
fn private_tls_joins_serve_one_page_and_rotate_seat_tickets() {
    let room = Room::start("rotate", 900);
    let _slow = room.tcp();
    let html = room.get("/");
    assert!(
        html.starts_with("HTTP/1.1 200")
            && html.contains("Content-Security-Policy:")
            && html.contains("wss://")
    );
    for path in [
        "/private.json",
        "/game.py",
        "/../robio.json",
        "/client.html",
    ] {
        assert!(room.get(path).starts_with("HTTP/1.1 404"));
    }
    let mut wrong = room.ready["url"]
        .as_str()
        .unwrap()
        .into_client_request()
        .unwrap();
    wrong
        .headers_mut()
        .insert("Origin", "https://unrelated.invalid".parse().unwrap());
    assert!(tungstenite::client(wrong, room.stream()).is_err());
    let mut b = room.join(1, &[]);
    let hello = recv(&mut b);
    assert_eq!(&hello[..5], &[2, 1, 1, 2, 0]);
    let ticket = [&hello[2..3], &hello[5..]].concat();
    assert_eq!(&recv(&mut b)[15..], &[2, 3, 5]);
    assert_eq!(recv(&mut room.join(1, &[])), [7]);
    assert!(room.join(0, &ticket).read().is_err());
    let mut a = room.join(0, &[]);
    assert_eq!(recv(&mut a)[2], 0);
    assert_eq!(&recv(&mut a)[15..], &[1, 4, 6]);
    b.send(Message::binary(vec![5, 1, 0, 0, 0, 1, 5])).unwrap();
    assert_eq!(recv(&mut b)[5], 1);
    let mut fresh = room.join(1, &ticket);
    assert_ne!(&recv(&mut fresh)[5..], &ticket[1..]);
    assert_eq!(recv(&mut fresh)[5], 1);
    assert_eq!(recv(&mut room.join(1, &ticket)), [8]);
    let link = Command::new(CLI)
        .arg("invite")
        .arg(room.root.join("private.json"))
        .args(["--seat", "1", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&link.stdout).unwrap()["client"],
        room.bundle["invites"][1]["client"]
    );
}

#[test]
fn unclaimed_links_expire_without_evicting_joined_players() {
    let room = Room::start("expiry", 2);
    let mut a = room.join(0, &[]);
    let hello = recv(&mut a);
    let ticket = [&hello[2..3], &hello[5..]].concat();
    recv(&mut a);
    std::thread::sleep(Duration::from_millis(2100));
    assert!(room.join(1, &[]).read().is_err());
    assert_eq!(recv(&mut room.join(0, &ticket))[2], 0);
}

fn operator(room: &Room, action: &str, seat: Option<usize>, expected: bool) -> Value {
    let mut cmd = Command::new(CLI);
    cmd.args(["room", action])
        .arg(room.root.join("private.json"))
        .arg("--json");
    if let Some(id) = seat {
        cmd.args(["--seat", &id.to_string()]);
    }
    let out = cmd.output().unwrap();
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["ok"], expected, "{data}");
    assert_eq!(out.status.success(), expected);
    data
}

#[test]
fn operator_reassigns_one_seat_preserving_commits_and_other_sockets() {
    let mut room = Room::start("operator", 900);
    let mut a = room.join(0, &[]);
    let hello = recv(&mut a);
    let ticket = [&hello[2..3], &hello[5..]].concat();
    recv(&mut a);
    let mut b = room.join(1, &[]);
    recv(&mut b);
    recv(&mut b);
    a.send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4])).unwrap();
    assert_eq!(recv(&mut a)[5], 1);
    let summary = operator(&room, "status", None, true);
    assert_eq!(summary["connected"], 2);
    assert_eq!(summary["recentStepUs"]["count"], 1);
    assert_eq!(summary["traffic"]["inputBytes"], 7);
    assert!(summary["journalUsage"].is_null());
    assert_eq!(summary["seats"][0]["ack"], 1);
    assert_eq!(summary["seats"][0]["inputQueue"], Value::Null);
    assert!(!summary.to_string().contains("Key"));
    operator(&room, "revoke", None, false);
    operator(&room, "reissue", Some(2), false);
    operator(&room, "revoke", Some(0), true);
    assert!(a.read().is_err());
    assert!(room.join(0, &ticket).read().is_err());
    let status = operator(&room, "status", None, true);
    assert_eq!(status["connected"], 1);
    assert_eq!(status["seats"][0]["revoked"], true);
    let fresh = operator(&room, "reissue", Some(0), true);
    assert_ne!(fresh["roomKey"], room.bundle["invites"][0]["roomKey"]);
    assert!(fresh.get("adminKey").is_none());
    assert!(room.join(0, &[]).read().is_err());
    room.bundle["invites"][0] = fresh;
    let mut new = room.join(0, &[]);
    assert_eq!(recv(&mut new)[2], 0);
    assert_eq!(recv(&mut new)[5], 1);
    b.send(Message::binary(vec![5, 1, 0, 0, 0, 1, 5])).unwrap();
    assert_eq!(recv(&mut b)[5], 1);
    assert_eq!(recv(&mut new)[5], 1);
    assert_eq!(operator(&room, "status", None, true)["connected"], 2);
}

struct Guest(Child);
impl Drop for Guest {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(self.0.id().to_string())
            .status();
        let _ = self.0.wait();
    }
}

#[test]
fn trusted_single_seat_file_connects_through_pinned_lan_endpoint_and_resumes() {
    let room = Room::start("pinned", 900);
    let file = room.root.join("invitation.robio-seat.json");
    let result = Command::new(CLI)
        .arg("invite")
        .arg(room.root.join("private.json"))
        .args(["--seat", "1", "--out"])
        .arg(&file)
        .arg("--json")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut doc: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert!(doc.get("adminKey").is_none() && doc.get("invites").is_none());
    let pin = doc["certificateSha256"].clone();
    doc["certificateSha256"] = "bad".into();
    fs::write(&file, doc.to_string()).unwrap();
    let refused = Command::new(CLI)
        .arg("join")
        .arg(&file)
        .arg("--json")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stdout).contains("fingerprint mismatch"));
    doc["certificateSha256"] = pin;
    fs::write(&file, doc.to_string()).unwrap();
    let mut guest = Guest(
        Command::new(CLI)
            .env("ROBIO_HOME", room.root.join("relay-home"))
            .arg("join")
            .arg(&file)
            .arg("--json")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    BufReader::new(guest.0.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    let ready: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(ready["event"], "ready", "{line}");
    assert_eq!(ready["seat"], 1);
    assert!(!line.contains(room.bundle["invites"][1]["roomKey"].as_str().unwrap()));
    let (http, fragment) = ready["client"].as_str().unwrap().split_once("/#").unwrap();
    let addr = http.strip_prefix("http://").unwrap();
    let secret = fragment.split_once(':').unwrap().1;
    let connect = |ticket: &[u8]| {
        let s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        let mut ws = tungstenite::client(format!("ws://{addr}/play"), s)
            .unwrap()
            .0;
        let mut msg = vec![1, 1];
        for n in (0..32).step_by(2) {
            msg.push(u8::from_str_radix(&secret[n..n + 2], 16).unwrap());
        }
        msg.extend(ticket);
        msg.push(1);
        ws.send(Message::binary(msg)).unwrap();
        ws
    };
    let mut s = TcpStream::connect(addr).unwrap();
    write!(s, "GET / HTTP/1.1\r\nHost: {addr}\r\n\r\n").unwrap();
    let mut html = String::new();
    s.read_to_string(&mut html).unwrap();
    assert!(html.contains("Blind Three"));
    let mut ws = connect(&[]);
    let hello = ws.read().unwrap().into_data();
    assert_eq!(&hello[..5], &[2, 1, 1, 2, 0]);
    assert_eq!(hello.len(), 22);
    let ticket = [&hello[2..3], &hello[5..21]].concat();
    assert_eq!(&ws.read().unwrap().into_data()[15..], &[2, 3, 5]);
    ws.send(Message::binary(vec![5, 1, 0, 0, 0, 1, 5])).unwrap();
    assert_eq!(ws.read().unwrap().into_data()[5], 1);
    ws.close(None).unwrap();
    drop(ws);
    let mut fresh = connect(&ticket);
    assert_eq!(fresh.read().unwrap().into_data()[2], 1);
    assert_eq!(fresh.read().unwrap().into_data()[5], 1);
}

struct Pilot {
    ws: WebSocket<Tls>,
    ticket: [u8; 17],
    state: Vec<u8>,
    seq: u32,
    ack: u32,
    tick: u32,
    updates: u64,
    bytes: u64,
    peaks: u32,
    throttled: u32,
    waiting: bool,
    finished: bool,
    idle: u32,
}

impl Pilot {
    fn join(room: &Room, id: usize, last: Option<&Self>) -> Self {
        let resume = last.map_or_else(Vec::new, |p| p.ticket.to_vec());
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).unwrap();
        let flags = if room.ready["finishWhen"].is_null() {
            3
        } else {
            11
        };
        let start = || checked_socket(room, id, flags, nonce, &resume);
        let mut ws = start();
        let hello = recv(&mut ws);
        assert_eq!(hello.len(), 48);
        assert_eq!(&hello[..3], &[2, 2, id as u8]);
        assert_eq!(hello[31], flags);
        if last.is_some() {
            // Deliberately lose the first resume Welcome in each active room.
            drop(ws);
            ws = start();
            assert_eq!(recv(&mut ws), hello);
        }
        confirm_ticket(&mut ws, &hello);
        let mut ticket = [0; 17];
        ticket[0] = id as u8;
        ticket[1..].copy_from_slice(&hello[5..21]);
        let frame = recv(&mut ws);
        assert_eq!(frame[0], 3);
        let ack = u32::from_le_bytes(frame[5..9].try_into().unwrap());
        let tick = u32::from_le_bytes(frame[1..5].try_into().unwrap());
        ws.get_ref().sock.set_nonblocking(true).unwrap();
        let mut p = Self {
            ws,
            ticket,
            state: frame[9..].to_vec(),
            seq: ack,
            ack,
            tick,
            updates: 0,
            bytes: frame.len() as u64,
            peaks: 0,
            waiting: false,
            finished: false,
            idle: last.map_or(0, |p| p.idle),
            throttled: 0,
        };
        if let Some(last) = last {
            assert_ne!(last.ticket, ticket);
            assert!(ack >= last.ack && tick >= last.tick);
            p.updates = last.updates;
            p.peaks = last.peaks;
            p.throttled = last.throttled;
            p.bytes += last.bytes;
        }
        p
    }
    fn drain(&mut self, heroes: bool) {
        loop {
            let data = match self.ws.read() {
                Ok(Message::Binary(data)) => data,
                Ok(Message::Ping(_)) => {
                    self.ws.flush().unwrap();
                    continue;
                }
                Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    break;
                }
                err => panic!(
                    "disconnect at tick {} for seat {} with {} unacked, peak {}: {err:?}",
                    self.tick,
                    self.ticket[0],
                    self.seq - self.ack,
                    self.peaks
                ),
            };
            let tick = u32::from_le_bytes(data[1..5].try_into().unwrap());
            let ack = u32::from_le_bytes(data[5..9].try_into().unwrap());
            if data[0] == 18 {
                assert!(!heroes && data.len() == 9 && self.state[3] != 0);
                assert_eq!((tick, ack), (self.tick, self.ack));
                // The server never commits inputs queued beyond the result.
                self.finished = true;
                continue;
            }
            assert!(!self.finished && tick > self.tick && ack >= self.ack && ack <= self.seq);
            self.tick = tick;
            self.ack = ack;
            self.updates += 1;
            self.bytes += data.len() as u64;
            match data[0] {
                3 => self.state = data[9..].to_vec(),
                4 => {
                    let mut cur = 9 + self.state.len().div_ceil(8);
                    for (i, b) in self.state.iter_mut().enumerate() {
                        if (data[9 + i / 8] >> (i % 8)) & 1 == 1 {
                            *b = data[cur];
                            cur += 1;
                        }
                    }
                    assert_eq!(cur, data.len());
                }
                9 => {
                    let (fields, rest) = data[9..].as_chunks::<3>();
                    assert!(rest.is_empty());
                    for &[a, b, c] in fields {
                        self.state[u16::from_le_bytes([a, b]) as usize] = c;
                    }
                }
                _ => panic!("unexpected update"),
            }
            let v = &self.state;
            if heroes {
                assert_eq!(v.len(), 234);
                assert!(v[177] <= 2 && v[144] <= 2 && v[183..195].iter().all(|&r| r <= 2));
            } else {
                let (others, rest) = v[19..].as_chunks::<6>();
                assert!(rest.is_empty() && others.len() < 100);
                let mut seen = 1u128 << self.ticket[0];
                let word = |s: &[u8]| i32::from(u16::from_le_bytes([s[0], s[1]]));
                for rec in others {
                    assert!(rec[0] < 100 && rec[5] > 0 && v[16] > 0);
                    assert_eq!(seen & (1u128 << rec[0]), 0);
                    seen |= 1u128 << rec[0];
                    let dx = word(&rec[1..]) - word(&v[12..]);
                    let dy = word(&rec[3..]) - word(&v[14..]);
                    assert!(dx * dx + dy * dy <= 800 * 800);
                }
            }
        }
    }
    fn submit(&mut self, heroes: bool, mode: u8) {
        if self.finished {
            self.idle += 1;
            return;
        }
        // Same ACK-gated hysteresis as the browser at 30 Hz.
        let outstanding = self.seq - self.ack;
        if outstanding >= 32 || (self.waiting && outstanding > 16) {
            self.throttled += 1;
            self.waiting = true;
            return;
        }
        self.waiting = false;
        self.submit_raw(heroes, mode);
    }
    fn submit_raw(&mut self, heroes: bool, mode: u8) {
        let id = self.ticket[0];
        self.seq += 1;
        self.peaks = self.peaks.max(self.seq - self.ack);
        let mut bytes = vec![5];
        bytes.extend(self.seq.to_le_bytes());
        if heroes {
            let offset = 120 + 2 * usize::from(id);
            let lobby = self.state[177] != 1;
            let walk = if self.seq % 60 < 30 { 1 } else { 2 };
            bytes.extend([
                if lobby { 0 } else { walk | 144 },
                self.state[offset],
                self.state[offset + 1],
                id / 2 % 3,
                mode,
                lobby.into(),
            ]);
        } else {
            let v = &self.state;
            let x = u16::from_le_bytes([v[12], v[13]]);
            let y = u16::from_le_bytes([v[14], v[15]]);
            bytes.extend([
                (if x < 3000 { 8 } else { 4 }) | (if y < 3000 { 2 } else { 1 }) | 16,
                id,
                0,
            ]);
        }
        self.ws.send(Message::binary(bytes)).unwrap();
    }
}

#[test]
#[ignore = "paced TLS rooms. Set ROBIO_SOAK_SECONDS and ROBIO_SOAK_ROOMS for longer runs"]
fn concurrent_paced_tls_rooms() {
    let limit = |var: &str, default: u32, max: u32| {
        std::env::var(var)
            .ok()
            .map_or(default, |s| s.parse::<u32>().unwrap().clamp(1, max))
    };
    let seconds = limit("ROBIO_SOAK_SECONDS", 8, 7200);
    let rooms = limit("ROBIO_SOAK_ROOMS", 2, 8);
    std::thread::scope(|scope| {
        for i in 0..rooms {
            scope.spawn(move || run_paced_room(i, seconds));
        }
    });
}
fn run_paced_room(i: u32, seconds: u32) {
    use std::time::Instant;
    let durable = std::env::var("ROBIO_SOAK_HEROES").is_ok_and(|s| s == "1");
    let heroes = durable || i % 2 == 1;
    let n = if heroes { 12 } else { 100 };
    let example = if heroes { "heroes" } else { "royale" };
    let prefix = if durable { "durable" } else { "paced" };
    let monitored = std::env::var("ROBIO_SOAK_BUDGETS").is_ok_and(|s| s == "1");
    let mut flags = vec![
        "--rtt-ms",
        "120",
        "--jitter-ms",
        "20",
        "--loss-pct",
        "5",
        "--reorder-pct",
        "10",
    ];
    if monitored {
        flags.extend([
            "--worker-rss-mib",
            "256",
            "--worker-cpu-pct",
            "100",
            "--worker-processes",
            "1",
            "--worker-step-ms",
            "500",
        ]);
    }
    let mut room = Room::configured(&format!("{prefix}-{i}"), 900, example, &flags);
    let mut pilots: Vec<_> = (0..n).map(|id| Pilot::join(&room, id, None)).collect();
    let begin = Instant::now();
    let mut next = begin;
    let mut submitted = 0;
    let mut resumed = false;
    let duration = Duration::from_secs(seconds.into());
    let mut played = false;
    let mode = (if durable { i } else { i / 2 } % 3) as u8;
    // A completed game releases its worker and monitor. Sample while active.
    let mut active_group = Value::Null;
    let mut next_sample = Duration::from_secs(1);
    let mut next_progress = Duration::from_secs(300);
    loop {
        if begin.elapsed() >= next_progress {
            eprintln!(
                "room={i} elapsed_s={} scheduled={submitted} observed_tick={} client0_ack={} throttled={}",
                begin.elapsed().as_secs(),
                pilots[0].tick,
                pilots[0].ack,
                pilots[0].throttled
            );
            next_progress += Duration::from_secs(300);
        }
        if monitored && !heroes && !pilots[0].finished && begin.elapsed() >= next_sample {
            let sample = operator(&room, "status", None, true);
            if sample["matchFinished"] == false {
                active_group = sample["workerGroupUsage"].clone();
            }
            next_sample += Duration::from_secs(1);
        }
        let active = begin.elapsed() < duration;
        let send = active && Instant::now() >= next;
        if send {
            next = (next + Duration::from_nanos(1_000_000_000 / 30)).max(Instant::now());
            submitted += 1;
        }
        for p in &mut pilots {
            p.drain(heroes);
            if heroes && p.state[177] == 1 {
                played = true;
                assert_eq!(p.state[144], mode);
            }
            if send {
                p.submit(heroes, mode);
            }
        }
        if !resumed && begin.elapsed() >= duration / 2 {
            resumed = true;
            pilots[0] = Pilot::join(&room, 0, Some(&pilots[0]));
        }
        if !active
            && pilots
                .iter()
                .all(|p| p.finished || (p.ack == p.seq && (heroes || p.state[3] == 0)))
        {
            break;
        }
        assert!(
            begin.elapsed() < duration + Duration::from_secs(5),
            "ACK deadline"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(pilots.iter().all(|p| {
        let attempts = submitted - p.idle;
        let minimum = if p.finished {
            attempts * 2 / 3
        } else {
            seconds * 20
        };
        attempts - p.throttled >= minimum && p.peaks <= 32
    }));
    assert!(!heroes || seconds < 8 || played);
    let status = operator(&room, "status", None, true);
    if status["matchFinished"] == true {
        assert!(
            !heroes
                && pilots
                    .iter()
                    .all(|p| p.finished && p.state[3] == pilots[0].state[3])
        );
        assert!(status["workerGroupUsage"].is_null());
    }
    if monitored {
        assert_eq!(status["workerRestarts"], 0);
        assert!(status["lastWorkerLimit"].is_null());
        let (group, minimum) = if status["matchFinished"] == true {
            (&active_group, 1)
        } else {
            (&status["workerGroupUsage"], seconds)
        };
        assert_eq!(group["peakProcesses"], 1);
        assert!(group["samples"].as_u64().unwrap() >= u64::from(minimum));
        eprintln!(
            "room={i} workerGroupUsage={group} p95Us={}",
            status["recentStepUs"]["p95"]
        );
    }
    assert_eq!(status["connected"], n);
    assert_eq!(status["seats"][0]["resumes"], 1);
    assert_eq!(status["seats"][1]["resumes"], 0);
    assert_eq!(
        status["seats"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["recoveredWelcomes"].as_u64().unwrap())
            .sum::<u64>(),
        1
    );
    assert!(pilots.iter().all(|p| p.updates > 0 && p.ack > 0));
    eprintln!(
        "room={i} game={example} seats={n} duration={seconds}s scheduled={submitted} postResult={} throttled={} snapshots={} bytes={} maxPending={} lateLoops={}",
        pilots.iter().map(|p| p.idle).sum::<u32>(),
        pilots.iter().map(|p| p.throttled).sum::<u32>(),
        pilots.iter().map(|p| p.updates).sum::<u64>(),
        pilots.iter().map(|p| p.bytes).sum::<u64>(),
        pilots.iter().map(|p| p.peaks).max().unwrap(),
        status["lateLoops"]
    );
    if durable {
        eprintln!(
            "room={i} recentStepUs={} peakStepUs={} discardedWallUs={} journalBytes={} rejects={} timeouts={}",
            status["recentStepUs"],
            status["maxStepUs"],
            status["discardedWallUs"],
            status["journalUsage"]["bytes"],
            status["seats"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["rejectedClients"].as_u64().unwrap())
                .sum::<u64>(),
            status["seats"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["idleTimeouts"].as_u64().unwrap())
                .sum::<u64>()
        );
        assert_eq!(status["journalUsage"]["maxTicks"], 1000000);
        assert_eq!(
            status["journalUsage"]["remainingTicks"].as_u64().unwrap()
                + status["tick"].as_u64().unwrap(),
            1000000
        );
        let last_round = u16::from_le_bytes(pilots[0].state[179..181].try_into().unwrap());
        if seconds > 150 {
            assert!(last_round >= 2);
        }
        assert!(
            Command::new("kill")
                .arg("-TERM")
                .arg(room.child.id().to_string())
                .status()
                .unwrap()
                .success()
        );
        let mut line = String::new();
        BufReader::new(room.child.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(room.child.wait().unwrap().success());
        let stopped: Value = serde_json::from_str(&line).unwrap();
        let replay = Command::new(CLI)
            .arg("replay")
            .arg(room.root.join("match.rbj"))
            .arg("--project")
            .arg(&room.root)
            .arg("--json")
            .output()
            .unwrap();
        assert!(replay.status.success(), "{replay:?}");
        let info: Value = serde_json::from_slice(&replay.stdout).unwrap();
        assert_eq!(info["ticks"], stopped["ticks"]);
        assert_eq!(info["journalHash"], stopped["journalHash"]);
        assert_eq!(info["acks"][0], pilots[0].ack);
        eprintln!(
            "room={i} rounds={last_round} verified_ticks={} journal_bytes={}",
            info["ticks"], info["bytes"]
        );
    }
}

#[test]
fn heartbeat_expires_only_silent_transport_and_preserves_its_resume_token() {
    let room = Room::configured("heartbeat", 900, "cards", &["--idle-timeout-secs", "4"]);
    let mut silent = room.join(0, &[]);
    let welcome = recv(&mut silent);
    recv(&mut silent);
    let ticket = [&welcome[2..3], &welcome[5..]].concat();
    let mut active = room.join(1, &[]);
    recv(&mut active);
    recv(&mut active);
    assert!(matches!(active.read().unwrap(), Message::Ping(_)));
    active.flush().unwrap();
    std::thread::sleep(Duration::from_millis(2300));
    let state = operator(&room, "status", None, true);
    assert_eq!(state["connected"], 1, "{state}");
    assert_eq!(state["seats"][0]["idleTimeouts"], 1);
    assert_eq!(state["seats"][1]["connected"], true);
    assert_eq!(recv(&mut room.join(0, &ticket))[2], 0);
}

fn allocate(root: &std::path::Path, n: u8) -> Value {
    let out = Command::new(CLI)
        .arg("match")
        .arg(root.join("private.json"))
        .args(["--players", &n.to_string(), "--json"])
        .output()
        .unwrap();
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.success(), data["ok"] == true);
    assert!(!data.to_string().contains("roomKey"));
    data
}
fn invitation(command: &Value, expected: bool) -> Value {
    let out = Command::new(CLI)
        .args(
            command
                .as_array()
                .unwrap()
                .iter()
                .skip(1)
                .map(|s| s.as_str().unwrap()),
        )
        .arg("--json")
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["ok"], expected, "{result}");
    result
}

#[test]
fn concurrent_parties_are_reserved_in_one_team_or_declined_in_full() {
    let room = Room::configured("pool", 900, "heroes", &["--pool", "--teams", "2"]);
    assert_eq!(room.bundle["invites"], serde_json::json!([]));
    assert_eq!(room.ready["teams"], 2);
    assert_eq!(allocate(&room.root, 7)["ok"], false);
    let first = allocate(&room.root, 3);
    assert_eq!(first["seats"], serde_json::json!([0, 2, 4]));
    let results = std::thread::scope(|scope| {
        let handles = (0..6)
            .map(|_| scope.spawn(|| allocate(&room.root, 2)))
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Vec<_>>()
    });
    let mut ids = std::collections::BTreeSet::from([0u64, 2, 4]);
    for result in results.iter().filter(|r| r["ok"] == true) {
        let seats = result["seats"].as_array().unwrap();
        assert_eq!(seats.len(), 2);
        for seat in seats {
            let id = seat.as_u64().unwrap();
            assert!(ids.insert(id));
            assert_eq!(id % 2, result["team"].as_u64().unwrap());
        }
    }
    assert_eq!(ids.len(), 11);
    assert_eq!(allocate(&room.root, 1)["seats"], serde_json::json!([10]));
    assert_eq!(allocate(&room.root, 1)["ok"], false);
    let status = operator(&room, "status", None, true);
    assert!(!status.to_string().contains("roomKey"));
    assert_eq!(status["seats"][0]["reservation"], first["reservation"]);
    assert_eq!(invitation(&first["commands"][1], true)["seat"], 2);
}

#[test]
fn expired_reservations_cannot_reveal_replacements_or_steal_claimed_seats() {
    let mut room = Room::configured("expiry-pool", 2, "cards", &["--pool"]);
    let both = allocate(&room.root, 2);
    let commands = &both["commands"];
    room.bundle["invites"] = serde_json::json!([
        invitation(&commands[0], true),
        invitation(&commands[1], true)
    ]);
    let mut a = room.join(0, &[]);
    let welcome = recv(&mut a);
    let ticket = [&welcome[2..3], &welcome[5..]].concat();
    drop(a);
    std::thread::sleep(Duration::from_millis(2100));
    assert_eq!(allocate(&room.root, 2)["ok"], false);
    let next = allocate(&room.root, 1);
    assert_eq!(next["seats"], serde_json::json!([1]));
    invitation(&commands[1], false);
    assert!(room.join(1, &[]).read().is_err());
    room.bundle["invites"][1] = invitation(&next["commands"][0], true);
    assert_eq!(recv(&mut room.join(1, &[]))[2], 1);
    assert_eq!(recv(&mut room.join(0, &ticket))[2], 0);
    operator(&room, "revoke", Some(0), true);
    assert_eq!(allocate(&room.root, 1)["ok"], false);
    operator(&room, "reissue", Some(0), true);
    std::thread::sleep(Duration::from_millis(2100));
    assert_eq!(allocate(&room.root, 1)["ok"], false);
}
#[test]
fn ordinary_rooms_do_not_offer_seats_to_party_requests() {
    let room = Room::start("pool-disabled", 900);
    assert_eq!(allocate(&room.root, 1)["ok"], false);
    assert_eq!(recv(&mut room.join(0, &[]))[2], 0);
}

#[test]
fn ordered_room_selection_falls_back_only_after_confirmed_capacity_failure() {
    let a = Room::configured("dispatch-a", 900, "cards", &["--pool"]);
    let b = Room::configured("dispatch-b", 900, "cards", &["--pool"]);
    let first = a.root.join("private.json");
    let second = b.root.join("private.json");
    let book = |start: &std::path::Path, count: &str, expected: bool| {
        let result = Command::new(CLI)
            .arg("match")
            .arg(start)
            .arg(&second)
            .args(["--players", count, "--json"])
            .output()
            .unwrap();
        assert_eq!(result.status.success(), expected);
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let broken = book(&a.root.join("missing"), "1", false);
    assert_eq!(broken["code"], "match_failed");
    let solo = book(&first, "1", true);
    assert_eq!(solo["roomsChecked"], 1);
    assert_eq!(solo["room"], serde_json::json!(first));
    let pair = book(&first, "2", true);
    assert_eq!(pair["room"], serde_json::json!(second));
    assert_eq!(pair["roomsChecked"], 2);
    assert_eq!(
        invitation(&pair["commands"][1], true)["url"],
        b.ready["url"]
    );
    assert_eq!(book(&first, "2", false)["code"], "no_capacity");
    assert_eq!(book(&first, "1", true)["seats"], serde_json::json!([1]));
    assert_eq!(book(&first, "1", false)["code"], "no_capacity");
}

#[test]
fn brief_stall_drains_while_inputs_continue_at_tick_rate() {
    let room = Room::configured("stall-brief", 900, "heroes", &["--worker-step-ms", "1000"]);
    let mut player = Pilot::join(&room, 0, None);
    let start = std::time::Instant::now();
    let period = Duration::from_nanos(1_000_000_000 / 30);
    for i in 0..135 {
        std::thread::sleep(
            (start + period * i).saturating_duration_since(std::time::Instant::now()),
        );
        player.drain(true);
        player.submit(true, 2);
    }
    assert!(player.peaks >= 12);
    assert!(player.seq - player.ack <= 5);
    assert_eq!(player.throttled, 0);
    let info = operator(&room, "status", None, true);
    assert!(info["recoveredWallUs"].as_u64().unwrap() >= 450_000);
    assert_eq!(info["discardedWallUs"], 0);
    assert_eq!(info["workerRestarts"], 0);
}

#[test]
fn long_stall_still_stops_the_room_with_only_typed_diagnostics() {
    let mut room = Room::configured(
        "stall-timeout",
        900,
        "heroes",
        &["--worker-step-ms", "1000"],
    );
    let _player = Pilot::join(&room, 0, None);
    let start = std::time::Instant::now();
    while room.child.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(6));
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(room.child.wait().unwrap().code(), Some(1));
    let log = fs::read(room.root.join("termination.json")).unwrap();
    let report: Value = serde_json::from_slice(&log).unwrap();
    let elapsed = report["workerLimit"]["observed"].as_u64().unwrap();
    assert!(elapsed >= 950);
    assert_eq!(
        report,
        serde_json::json!({
            "code": "host_failed",
            "workerLimit": {"reason": "worker_step_ms", "limit": 1000, "observed": elapsed}
        })
    );
}

#[test]
fn bounded_clients_drain_a_game_stall_and_excess_inputs_are_isolated() {
    let room = Room::configured("stall-queue", 900, "heroes", &[]);
    let mut paced = Pilot::join(&room, 0, None);
    let mut excess = Pilot::join(&room, 1, None);
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        paced.drain(true);
        if start.elapsed() < Duration::from_millis(1600) {
            paced.submit(true, 0);
            excess.submit_raw(true, 0);
        } else if paced.ack == paced.seq && paced.tick >= 42 {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(paced.seq, paced.ack);
    assert!(paced.throttled > 0);
    let info = operator(&room, "status", None, true);
    assert!(info["discardedWallUs"].as_u64().unwrap() > 1000000);
    assert_eq!(info["seats"][0]["connected"], true);
    let queue = &info["seats"][0]["inputQueue"];
    assert_eq!(queue["depth"], 0);
    assert_eq!(queue["scheduledTicks"], 0);
    assert!(queue["peakDepth"].as_u64().unwrap() > 1);
    assert!(queue["maxWaitTicks"].as_u64().unwrap() > 0);
    let waits = queue["waitHistogram"].as_array().unwrap();
    assert_eq!(
        waits.iter().map(|n| n.as_u64().unwrap()).sum::<u64>(),
        u64::from(paced.ack)
    );
    assert_eq!(info["seats"][1]["queueRejections"], 1);
    assert_eq!(info["seats"][1]["connected"], false);
    paced.submit(true, 0);
    assert_eq!(paced.seq, paced.ack + 1);
}

#[test]
fn browser_assets_are_an_immutable_explicit_set_even_after_replacement() {
    let room = Room::start("assets", 900);
    assert_eq!(room.ready["assetCount"], 3);
    let page = room.get("/");
    assert!(page.contains("script-src 'unsafe-inline' 'self' 'wasm-unsafe-eval'"));
    assert!(page.contains("worker-src 'none'"));
    let js = room.root.join("assets/foo.js");
    fs::remove_file(&js).unwrap();
    std::os::unix::fs::symlink(room.root.join("private.json"), js).unwrap();
    let response = room.get("/assets/foo.js?v=2");
    assert!(response.contains("Content-Type: text/javascript"));
    assert!(response.ends_with("const original=true"));
    assert!(
        room.get("/assets/nested/theme.css")
            .contains("Content-Type: text/css")
    );
    assert!(
        room.get("/assets/logic.wasm")
            .contains("Content-Type: application/wasm")
    );
    for path in [
        "/assets/secret.json",
        "/assets/../game.py",
        "/assets/%2e%2e/robio.json",
        "/assets/FOO.js",
        "/assets//foo.js",
        "/assets/nested/",
        "//assets/foo.js",
        "/private.json",
        "/assets/foo.js/../secret.json",
    ] {
        assert!(room.get(path).starts_with("HTTP/1.1 404"), "{path}");
    }
}

#[test]
fn strict_admission_preserves_claims_and_resume_tickets_on_contract_mismatch() {
    let room = Room::start("strict", 900);
    let bytes = |v: &Value| -> Vec<u8> {
        let text = v.as_str().unwrap();
        (0..32)
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    };
    let contract = bytes(&room.ready["contractId"]);
    assert_eq!(room.bundle["contractId"], room.ready["contractId"]);
    let mut wrong = contract.clone();
    wrong[0] ^= 1;
    let join = |protocol: u8, id: &[u8], sparse: u8, ticket: &[u8]| {
        let mut ws = tungstenite::client(room.ready["url"].as_str().unwrap(), room.stream())
            .unwrap()
            .0;
        let mut msg = vec![11, protocol];
        msg.extend(bytes(&room.bundle["invites"][0]["roomKey"]));
        msg.push(sparse);
        msg.extend(id);
        msg.extend(ticket);
        ws.send(Message::binary(msg)).unwrap();
        ws
    };
    assert_eq!(recv(&mut room.join(0, &[])), [10]);
    assert_eq!(recv(&mut room.join(0, &[1])), [10]);
    assert_eq!(recv(&mut join(2, &contract, 1, &[])), [10]);
    assert_eq!(recv(&mut join(1, &wrong, 1, &[])), [10]);
    let status = operator(&room, "status", None, true);
    assert_eq!(status["seats"][0]["claimed"], false);
    assert_eq!(status["requireContract"], true);
    let mut socket = join(1, &contract, 0, &[]);
    let hello = recv(&mut socket);
    assert_eq!(hello.len(), 38);
    assert_eq!(hello[21], 0);
    assert_eq!(&hello[22..], &contract);
    let ticket = [&hello[2..3], &hello[5..21]].concat();
    assert_eq!(recv(&mut socket)[0], 3);
    assert_eq!(recv(&mut join(1, &wrong, 1, &ticket)), [10]);
    assert_eq!(recv(&mut room.join(0, &ticket)), [10]);
    socket
        .send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4]))
        .unwrap();
    assert_eq!(recv(&mut socket)[5], 1);
    let mut resumed = join(1, &contract, 1, &ticket);
    let hello = recv(&mut resumed);
    assert_eq!(hello[21], 1);
    assert_eq!(&hello[22..], &contract);
    assert_eq!(recv(&mut resumed)[5], 1);
    assert_eq!(recv(&mut join(1, &contract, 1, &ticket)), [8]);
}

#[test]
fn pool_contract_is_checked_before_claiming_any_seat() {
    let a = Room::configured("mode-a", 900, "slayer", &["--pool", "--teams", "2"]);
    let b = Room::configured("mode-b", 900, "ctf", &["--pool", "--teams", "2"]);
    let book = |args: &[&str], expected: bool| {
        let result = Command::new(CLI)
            .arg("match")
            .arg(a.root.join("private.json"))
            .arg(b.root.join("private.json"))
            .args(["--players", "6", "--json"])
            .args(args)
            .output()
            .unwrap();
        let data: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(result.status.success(), expected, "{data}");
        data
    };
    assert_eq!(
        book(&["--contract-id", "wrong"], false)["code"],
        "match_failed"
    );
    assert_eq!(
        book(
            &["--contract-id", "00000000000000000000000000000000"],
            false
        )["code"],
        "contract_mismatch"
    );
    let ctf = book(
        &["--contract-id", b.ready["contractId"].as_str().unwrap()],
        true,
    );
    assert_eq!(ctf["roomsChecked"], 2);
    assert_eq!(ctf["contractId"], b.ready["contractId"]);
    assert_eq!(ctf["team"], 0);
    for t in 0..2 {
        let slayer = book(&[], true);
        assert_eq!(slayer["contractId"], a.ready["contractId"]);
        assert_eq!(slayer["team"], t);
    }
    assert_eq!(book(&[], false)["code"], "no_capacity");
    assert_eq!(allocate(&b.root, 6)["team"], 1);
}

fn retry_book(rooms: &[&Room], size: u8, id: &str, extra: &[&str]) -> Value {
    let result = Command::new(CLI)
        .arg("match")
        .args(rooms.iter().map(|r| r.root.join("private.json")))
        .args(["--players", &size.to_string(), "--request-id", id, "--json"])
        .args(extra)
        .output()
        .unwrap();
    let data: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(result.status.success(), data["ok"] == true, "{data}");
    for secret in ["adminSocket", "adminKey", "roomKey"] {
        assert!(!data.to_string().contains(secret));
    }
    data
}
fn release_party(room: &Room, booking: &Value) -> Value {
    let result = Command::new(CLI)
        .args(["room", "release"])
        .arg(room.root.join("private.json"))
        .args([
            "--reservation",
            booking["reservation"].as_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    let data: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(result.status.success(), "{data}");
    data
}

#[test]
fn retry_lost_operator_reply_and_concurrent_duplicates_claim_only_one_party() {
    use std::os::unix::net::UnixStream;
    let room = Room::configured(
        "lost-reservation",
        900,
        "heroes",
        &["--pool", "--teams", "2"],
    );
    let key = room.bundle["adminKey"].as_str().unwrap().as_bytes();
    let send = |request_id: &str| {
        let mut client = UnixStream::connect(room.bundle["adminSocket"].as_str().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client.write_all(key).unwrap();
        client.write_all(&[7, 3]).unwrap();
        client
            .write_all(room.ready["contractId"].as_str().unwrap().as_bytes())
            .unwrap();
        client
            .write_all(&blake3::hash(request_id.as_bytes()).as_bytes()[..16])
            .unwrap();
        client
            .write_all(&blake3::hash(key).as_bytes()[..16])
            .unwrap();
        client
    };
    // A write can complete before accept. Wait for the opening brace so we
    // know the operator has decided, then discard the entire useful reply.
    let mut client = send("party-123");
    let mut prefix = [0];
    client.read_exact(&mut prefix).unwrap();
    assert_eq!(prefix, [b'{']);
    drop(client);
    let status = operator(&room, "status", None, true);
    let id = &status["seats"][0]["reservation"];
    assert!(id.is_string());
    let results = std::thread::scope(|scope| {
        let jobs = (0..8)
            .map(|_| scope.spawn(|| retry_book(&[&room], 3, "party-123", &[])))
            .collect::<Vec<_>>();
        jobs.into_iter()
            .map(|job| job.join().unwrap())
            .collect::<Vec<_>>()
    });
    for result in &results {
        assert_eq!(result, &results[0]);
        assert_eq!(&result["reservation"], id);
        assert_eq!(result["seats"], serde_json::json!([0, 2, 4]));
    }
    assert_eq!(
        retry_book(&[&room], 2, "party-123", &[])["code"],
        "request_conflict"
    );
    assert_eq!(
        retry_book(
            &[&room],
            3,
            "party-123",
            &["--contract-id", "00000000000000000000000000000000"]
        )["code"],
        "request_conflict"
    );
    for invalid in ["", "party/1", &"x".repeat(65)] {
        assert_eq!(retry_book(&[&room], 3, invalid, &[])["ok"], false);
    }
    assert_eq!(
        retry_book(&[&room, &room], 3, "party-123", &[])["ok"],
        false
    );
    let current = operator(&room, "status", None, true);
    assert_eq!(current["matchRequests"], 1);
    assert_eq!(
        current["seats"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["available"] == true)
            .count(),
        9
    );
    // Also lose the connection before any acknowledgement. Either the
    // original request or the retry may be first to reach the room.
    drop(send("early-drop"));
    let accepted = retry_book(&[&room], 3, "early-drop", &[]);
    assert_eq!(accepted["seats"], serde_json::json!([1, 3, 5]));
    assert_eq!(retry_book(&[&room], 3, "early-drop", &[]), accepted);
    let after = operator(&room, "status", None, true);
    assert_eq!(after["matchRequests"], 2);
    assert_eq!(
        after["seats"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["available"] == true)
            .count(),
        6
    );
}

#[test]
fn retries_keep_original_fallback_even_after_an_earlier_pool_reopens() {
    let a = Room::configured("retry-a", 900, "cards", &["--pool"]);
    let b = Room::configured("retry-b", 900, "cards", &["--pool"]);
    let busy = allocate(&a.root, 2);
    let accepted = retry_book(&[&a, &b], 2, "fallback", &[]);
    assert_eq!(
        accepted["room"],
        serde_json::json!(b.root.join("private.json"))
    );
    assert_eq!(retry_book(&[&a, &b], 1, "wait", &[])["code"], "no_capacity");
    assert_eq!(
        release_party(&a, &busy)["released"],
        serde_json::json!([0, 1])
    );
    assert_eq!(retry_book(&[&a, &b], 2, "fallback", &[]), accepted);
    assert_eq!(retry_book(&[&a, &b], 1, "wait", &[])["code"], "no_capacity");
    assert_eq!(
        retry_book(&[&a], 2, "fallback", &[])["code"],
        "request_conflict"
    );
    assert_eq!(
        retry_book(&[&b, &a], 2, "fallback", &[])["code"],
        "request_conflict"
    );
    assert_eq!(
        release_party(&b, &accepted)["released"],
        serde_json::json!([0, 1])
    );
    assert_eq!(
        retry_book(&[&a, &b], 2, "fallback", &[])["code"],
        "reservation_stale"
    );
    let next = retry_book(&[&a, &b], 2, "next", &[]);
    assert_eq!(next["roomsChecked"], 1);
    assert_ne!(next["reservation"], busy["reservation"]);
    assert_eq!(release_party(&a, &busy)["released"], serde_json::json!([]));
    assert_eq!(allocate(&a.root, 1)["code"], "no_capacity");
}

#[test]
fn party_release_preserves_a_disconnected_player_and_invalidates_only_unused_links() {
    let mut room = Room::configured("partial-release", 900, "cards", &["--pool"]);
    let booking = retry_book(&[&room], 2, "partial", &[]);
    room.bundle["invites"] = serde_json::json!([
        invitation(&booking["commands"][0], true),
        invitation(&booking["commands"][1], true)
    ]);
    let mut first = room.join(0, &[]);
    let welcome = recv(&mut first);
    let ticket = [&welcome[2..3], &welcome[5..]].concat();
    recv(&mut first);
    drop(first);
    let release = release_party(&room, &booking);
    assert_eq!(release["retained"], serde_json::json!([0]));
    assert_eq!(release["released"], serde_json::json!([1]));
    assert_eq!(
        retry_book(&[&room], 2, "partial", &[])["code"],
        "reservation_stale"
    );
    let next = allocate(&room.root, 1);
    assert_eq!(next["seats"], serde_json::json!([1]));
    assert_eq!(
        release_party(&room, &booking)["released"],
        serde_json::json!([])
    );
    invitation(&booking["commands"][1], false);
    assert!(room.join(1, &[]).read().is_err());
    let mut resumed = room.join(0, &ticket);
    assert_eq!(recv(&mut resumed)[2], 0);
    room.bundle["invites"][1] = invitation(&next["commands"][0], true);
    assert_eq!(recv(&mut room.join(1, &[]))[2], 1);
}

#[test]
fn retry_after_ttl_cannot_allocate_a_second_time_or_obtain_replacement_links() {
    let room = Room::configured("expired-request", 1, "cards", &["--pool"]);
    let first = retry_book(&[&room], 1, "expired", &[]);
    std::thread::sleep(Duration::from_millis(1100));
    let new = retry_book(&[&room], 1, "fresh", &[]);
    assert_eq!(new["seats"], first["seats"]);
    assert_eq!(
        retry_book(&[&room], 1, "expired", &[])["code"],
        "reservation_stale"
    );
    invitation(&first["commands"][0], false);
    assert_eq!(allocate(&room.root, 1)["seats"], serde_json::json!([1]));
}

#[test]
fn party_directory_is_private_atomic_and_concurrent_writers_share_one_allocation() {
    let room = Room::configured("export-party", 900, "heroes", &["--pool", "--teams", "2"]);
    let out = room.root.join("go team");
    let export = || {
        let output = Command::new(CLI)
            .arg("match")
            .arg(room.root.join("private.json"))
            .args(["--players", "3", "--json", "--out"])
            .arg(&out)
            .output()
            .unwrap();
        let data: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), data["ok"] == true);
        for needle in [
            "roomKey",
            "adminKey",
            "adminSocket",
            "developmentCertificatePem",
            "#join:",
            "\"links\"",
        ] {
            assert!(!data.to_string().contains(needle));
        }
        data
    };
    let results = std::thread::scope(|scope| {
        let jobs = (0..6).map(|_| scope.spawn(export)).collect::<Vec<_>>();
        jobs.into_iter()
            .map(|job| job.join().unwrap())
            .collect::<Vec<_>>()
    });
    let wins = results
        .iter()
        .filter(|v| v["ok"] == true)
        .collect::<Vec<_>>();
    assert_eq!(wins.len(), 1);
    let party = wins[0];
    assert_eq!(party["seats"], serde_json::json!([0, 2, 4]));
    assert_eq!(fs::read_dir(&out).unwrap().count(), 3);
    assert_eq!(out.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    let replay = retry_book(&[&room], 3, party["requestId"].as_str().unwrap(), &[]);
    assert_eq!(replay["reservation"], party["reservation"]);
    let mut records = Vec::new();
    for (index, seat) in party["files"].as_array().unwrap().iter().enumerate() {
        let path = PathBuf::from(seat["file"].as_str().unwrap());
        assert_eq!(path.parent().unwrap(), out.canonicalize().unwrap());
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(doc["seat"], index * 2);
        let expected = invitation(&replay["commands"][index], true);
        let hex = doc["key"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| format!("{:02x}", n.as_u64().unwrap()))
            .collect::<String>();
        assert_eq!(expected["roomKey"], hex);
        assert!(!party.to_string().contains(&hex));
        records.push((path, doc));
    }
    assert_eq!(export()["ok"], false);
    for (path, doc) in records {
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
            doc
        );
    }
    assert!(fs::read_dir(&room.root).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".robio-build-")
    }));
    let status = operator(&room, "status", None, true);
    assert_eq!(status["matchRequests"], 1);
    assert_eq!(
        status["seats"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["available"] == true)
            .count(),
        9
    );
    assert_eq!(release_party(&room, party)["released"], party["seats"]);
    fs::rename(&out, room.root.join("old")).unwrap();
    assert_eq!(export()["code"], "reservation_stale");
    assert!(!out.exists());
}

#[test]
fn full_royale_party_exports_100_unique_files_and_refuses_claimed_reexport() {
    let mut room = Room::configured("party-royale", 900, "royale", &["--pool"]);
    let export = |root: &std::path::Path, dir: &str| {
        let output = Command::new(CLI)
            .arg("match")
            .arg(root.join("private.json"))
            .args([
                "--players",
                "100",
                "--request-id",
                "big-party",
                "--json",
                "--out",
            ])
            .arg(root.join(dir))
            .output()
            .unwrap();
        let data: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), data["ok"] == true);
        data
    };
    let result = export(&room.root, "attendees");
    assert_eq!(result["ok"], true, "{result}");
    let files = result["files"].as_array().unwrap();
    assert_eq!(files.len(), 100);
    let mut keys = std::collections::BTreeSet::new();
    for (id, seat) in files.iter().enumerate() {
        let doc: Value =
            serde_json::from_slice(&fs::read(seat["file"].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(doc["seat"], id);
        assert_eq!(doc["certificateSha256"], room.ready["certificateSha256"]);
        assert!(keys.insert(doc["key"].to_string()));
    }
    let retry = retry_book(&[&room], 100, "big-party", &[]);
    room.bundle["invites"] = serde_json::json!([invitation(&retry["commands"][0], true)]);
    let mut active = room.join(0, &[]);
    assert_eq!(recv(&mut active)[2], 0);
    assert_eq!(export(&room.root, "reprint")["ok"], false);
    assert!(!room.root.join("reprint").exists());
    let cancellation = release_party(&room, &result);
    assert_eq!(cancellation["retained"], serde_json::json!([0]));
    assert_eq!(cancellation["released"].as_array().unwrap().len(), 99);
}

fn ticket_attempt(room: &Room, id: usize, flags: u8, nonce: u8, resume: &[u8]) -> WebSocket<Tls> {
    checked_socket(room, id, flags, [nonce; 16], resume)
}
fn checked_socket(
    room: &Room,
    id: usize,
    flags: u8,
    nonce: [u8; 16],
    resume: &[u8],
) -> WebSocket<Tls> {
    let bytes = |value: &Value| {
        let hex = value.as_str().unwrap();
        (0..32)
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect::<Vec<_>>()
    };
    let mut ws = tungstenite::client(room.ready["url"].as_str().unwrap(), room.stream())
        .unwrap()
        .0;
    let mut frame = vec![11, room.ready["protocol"].as_u64().unwrap() as u8];
    frame.extend(bytes(&room.bundle["invites"][id]["roomKey"]));
    frame.push(flags);
    frame.extend(bytes(&room.ready["contractId"]));
    frame.extend(nonce);
    frame.extend(resume);
    ws.send(Message::binary(frame)).unwrap();
    ws
}
fn confirm_ticket(client: &mut WebSocket<Tls>, welcome: &[u8]) {
    client
        .send(Message::binary([&[12][..], &welcome[5..21]].concat()))
        .unwrap();
}

#[test]
fn lost_welcome_on_join_and_resume_recovers_only_the_exact_pending_request() {
    let room = Room::start("lost-welcome", 900);
    let mut first = ticket_attempt(&room, 0, 3, 1, &[]);
    let initial = recv(&mut first);
    assert_eq!(initial.len(), 38);
    assert_eq!(initial[21], 3);
    let state = operator(&room, "status", None, true);
    assert_eq!(state["connected"], 0);
    assert_eq!(state["seats"][0]["claimed"], true);
    assert_eq!(state["seats"][0]["awaitingConfirmation"], true);
    assert_eq!(state["seats"][0]["snapshotBytes"], 0);
    drop(first);
    assert_eq!(recv(&mut ticket_attempt(&room, 0, 2, 1, &[])), [7]);
    assert_eq!(recv(&mut ticket_attempt(&room, 0, 3, 2, &[])), [7]);
    let mut retry = ticket_attempt(&room, 0, 3, 1, &[]);
    assert_eq!(recv(&mut retry), initial);
    confirm_ticket(&mut retry, &initial);
    assert_eq!(recv(&mut retry)[0], 3);
    assert_eq!(recv(&mut ticket_attempt(&room, 0, 3, 1, &[])), [7]);
    retry
        .send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4]))
        .unwrap();
    assert_eq!(recv(&mut retry)[5], 1);
    let ticket = [&[0][..], &initial[5..21]].concat();
    let mut resuming = ticket_attempt(&room, 0, 2, 3, &ticket);
    let rotated = recv(&mut resuming);
    assert_ne!(&rotated[5..21], &ticket[1..]);
    drop(resuming);
    let mut wrong = ticket.clone();
    wrong[5] ^= 1;
    assert_eq!(recv(&mut ticket_attempt(&room, 0, 2, 3, &wrong)), [8]);
    assert_eq!(recv(&mut ticket_attempt(&room, 0, 2, 4, &ticket)), [8]);
    assert_eq!(recv(&mut room.join(0, &ticket)), [8]);
    let mut recovered = ticket_attempt(&room, 0, 2, 3, &ticket);
    assert_eq!(recv(&mut recovered), rotated);
    confirm_ticket(&mut recovered, &rotated);
    let baseline = recv(&mut recovered);
    assert_eq!(baseline[0], 3);
    assert_eq!(baseline[5], 1);
    assert_eq!(recv(&mut ticket_attempt(&room, 0, 2, 3, &ticket)), [8]);
    let state = operator(&room, "status", None, true);
    assert_eq!(state["connected"], 1);
    assert_eq!(state["seats"][0]["recoveredWelcomes"], 2);
    assert_eq!(state["seats"][0]["awaitingConfirmation"], false);
    assert_eq!(state["seats"][0]["inputBytes"], 7);
}

#[test]
fn ticket_confirmation_gates_simulation_and_input_and_honors_revocation() {
    let mut room = Room::configured("welcome-gate", 900, "heroes", &[]);
    let mut a = ticket_attempt(&room, 0, 3, 9, &[]);
    let initial = recv(&mut a);
    assert_eq!(initial.len(), 48);
    let mut incorrect = initial.clone();
    incorrect[9] ^= 1;
    confirm_ticket(&mut a, &incorrect);
    assert!(a.read().is_err());
    let mut b = ticket_attempt(&room, 0, 3, 9, &[]);
    assert_eq!(recv(&mut b), initial);
    b.send(Message::binary(vec![5, 1, 0, 0, 0, 0, 1, 0, 0, 0, 1]))
        .unwrap();
    assert!(b.read().is_err());
    let state = operator(&room, "status", None, true);
    assert_eq!(state["tick"], 0);
    assert_eq!(state["connected"], 0);
    assert_eq!(state["seats"][0]["rejectedClients"], 2);
    assert_eq!(state["seats"][0]["snapshotBytes"], 0);
    let mut c = ticket_attempt(&room, 0, 3, 9, &[]);
    assert_eq!(recv(&mut c), initial);
    operator(&room, "revoke", Some(0), true);
    assert!(c.read().is_err());
    assert!(ticket_attempt(&room, 0, 3, 9, &[]).read().is_err());
    let new = operator(&room, "reissue", Some(0), true);
    room.bundle["invites"][0] = new;
    let mut fresh = ticket_attempt(&room, 0, 3, 9, &[]);
    let hello = recv(&mut fresh);
    assert_ne!(hello, initial);
    confirm_ticket(&mut fresh, &hello);
    assert_eq!(recv(&mut fresh)[0], 3);
    let next = recv(&mut fresh);
    assert_eq!(next[1], 1);
}

#[test]
fn ticket_confirmation_crosses_expiration_without_opening_unclaimed_seats() {
    let room = Room::start("ticket-expiry", 2);
    let mut first = ticket_attempt(&room, 0, 2, 1, &[]);
    let welcome = recv(&mut first);
    drop(first);
    std::thread::sleep(Duration::from_millis(2100));
    assert_eq!(recv(&mut ticket_attempt(&room, 1, 2, 1, &[])), [8]);
    assert_eq!(recv(&mut ticket_attempt(&room, 0, 2, 2, &[])), [8]);
    let mut recovered = ticket_attempt(&room, 0, 2, 1, &[]);
    assert_eq!(recv(&mut recovered), welcome);
    confirm_ticket(&mut recovered, &welcome);
    assert_eq!(recv(&mut recovered)[0], 3);
    let state = operator(&room, "status", None, true);
    assert_eq!(state["seats"][1]["claimed"], false);
}

#[test]
fn lost_confirmation_resumes_with_saved_ticket_at_the_latest_live_baseline() {
    let room = Room::configured("missed-confirm", 900, "heroes", &[]);
    let mut active = room.join(0, &[]);
    recv(&mut active);
    recv(&mut active);
    let mut first = ticket_attempt(&room, 1, 3, 13, &[]);
    let welcome = recv(&mut first);
    let ticket = [&[1][..], &welcome[5..21]].concat();
    drop(first);
    let mut after_loss = ticket_attempt(&room, 1, 3, 14, &ticket);
    let next = recv(&mut after_loss);
    assert_ne!(next, welcome);
    assert_eq!(recv(&mut ticket_attempt(&room, 1, 3, 13, &[])), [7]);
    for _ in 0..5 {
        recv(&mut active);
    }
    let during = operator(&room, "status", None, true);
    let tick = during["tick"].as_u64().unwrap();
    assert!(tick >= 5);
    assert_eq!(during["connected"], 1);
    assert_eq!(during["seats"][1]["snapshotBytes"], 0);
    assert_eq!(during["seats"][1]["awaitingConfirmation"], true);
    confirm_ticket(&mut after_loss, &next);
    let baseline = recv(&mut after_loss);
    assert_eq!(baseline[0], 3);
    assert!(u64::from(u32::from_le_bytes(baseline[1..5].try_into().unwrap())) >= tick);
    assert_eq!(operator(&room, "status", None, true)["connected"], 2);
}
