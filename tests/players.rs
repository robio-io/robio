// SPDX-License-Identifier: MPL-2.0
//! Real handshakes from distinct, disposable client identities.
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, StreamOwned,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader},
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tungstenite::{Message, WebSocket};

const CLI: &str = env!("CARGO_BIN_EXE_robio");
type Socket = WebSocket<StreamOwned<ClientConnection, TcpStream>>;

struct Game {
    root: PathBuf,
    processes: Vec<Child>,
}
impl Drop for Game {
    fn drop(&mut self) {
        self.stop();
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl Game {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("robio players {} {name}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("members")).unwrap();
        let g = Self {
            root,
            processes: vec![],
        };
        g.run("host", &["init", "cards", "--example", "cards"], true);
        g
    }
    fn command(&self, user: &str, args: &[&str]) -> Command {
        let mut c = Command::new(CLI);
        c.env("ROBIO_HOME", self.root.join(user))
            .current_dir(&self.root)
            .args(args)
            .arg("--json");
        c
    }
    fn run(&self, user: &str, args: &[&str], ok: bool) -> Value {
        let out = self.command(user, args).output().unwrap();
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            out.status.success(),
            ok,
            "{} {}",
            args[0],
            result["message"]
        );
        assert_eq!(result["ok"], ok);
        result
    }
    fn start(&mut self, user: &str, args: &[&str], ok: bool) -> Value {
        let proc = self
            .command(user, args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.processes.push(proc);
        let child = self.processes.last_mut().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let data: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(data["ok"], ok, "{} {}", args[0], data["message"]);
        if ok {
            assert_eq!(data["event"], "ready");
        } else {
            assert!(!child.wait().unwrap().success());
        }
        data
    }
    fn stop(&mut self) {
        for mut c in self.processes.drain(..).rev() {
            if c.try_wait().unwrap().is_none() {
                let _ = Command::new("kill")
                    .arg("-TERM")
                    .arg(c.id().to_string())
                    .status();
                c.wait().unwrap();
            }
        }
    }
    fn json(&self, file: &str) -> Value {
        serde_json::from_slice(&fs::read(self.root.join(file)).unwrap()).unwrap()
    }
    fn tls(&self, user: Option<&str>, bundle: &Value) -> Option<Socket> {
        let mut roots = RootCertStore::empty();
        roots
            .add(
                CertificateDer::from_pem_slice(
                    bundle["developmentCertificatePem"]
                        .as_str()
                        .unwrap()
                        .as_bytes(),
                )
                .unwrap(),
            )
            .unwrap();
        let builder = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots);
        let config = if let Some(name) = user {
            let profile = self.json(&format!("{name}/player-identity.json"));
            let cert =
                CertificateDer::from_pem_slice(profile["public_pem"].as_str().unwrap().as_bytes())
                    .unwrap();
            let key: Vec<u8> = serde_json::from_value(profile["private_der"].clone()).unwrap();
            builder
                .with_client_auth_cert(vec![cert], PrivateKeyDer::Pkcs8(key.into()))
                .unwrap()
        } else {
            builder.with_no_client_auth()
        };
        let stream = TcpStream::connect(
            bundle["url"]
                .as_str()
                .unwrap()
                .strip_prefix("wss://")
                .unwrap()
                .strip_suffix("/play")
                .unwrap(),
        )
        .unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let conn =
            ClientConnection::new(Arc::new(config), "127.0.0.1".try_into().unwrap()).unwrap();
        tungstenite::client(
            bundle["url"].as_str().unwrap(),
            StreamOwned::new(conn, stream),
        )
        .ok()
        .map(|r| r.0)
    }
    fn connect(&self, user: &str, bundle: &Value, key: &Value, ticket: &[u8]) -> Socket {
        let mut ws = self.tls(Some(user), bundle).unwrap();
        let text = key.as_str().unwrap();
        let mut bytes = vec![1, 1];
        for i in (0..32).step_by(2) {
            bytes.push(u8::from_str_radix(&text[i..i + 2], 16).unwrap());
        }
        bytes.extend_from_slice(ticket);
        ws.send(Message::binary(bytes)).unwrap();
        ws
    }
}
fn recv(ws: &mut Socket) -> Vec<u8> {
    let Message::Binary(m) = ws.read().unwrap() else {
        panic!("binary expected")
    };
    m.to_vec()
}

#[test]
fn certificate_and_seat_both_required_even_for_resume_and_reissue() {
    let mut g = Game::new("mtls");
    let a = g.run("alice", &["player", "--out", "members/0.pem"], true);
    g.run("bob", &["player", "--out", "members/1.pem"], true);
    g.run("other", &["player"], true);
    let ready = g.start(
        "host",
        &[
            "host",
            "cards",
            "--roster",
            "members",
            "--port",
            "0",
            "--invites",
            "op.json",
            "--journal",
            "game.rbj",
        ],
        true,
    );
    assert_eq!(ready["enrolled"], 2);
    assert!(!ready.to_string().contains(a["playerId"].as_str().unwrap()));
    let bundle = g.json("op.json");
    let key = &bundle["invites"][0]["roomKey"];
    assert!(bundle["invites"][0]["client"].is_null());
    assert!(g.tls(None, &bundle).is_none());
    assert!(g.tls(Some("other"), &bundle).is_none());
    assert!(g.connect("bob", &bundle, key, &[]).read().is_err());
    let mut socket = g.connect("alice", &bundle, key, &[]);
    let welcome = recv(&mut socket);
    assert_eq!(&welcome[..5], &[2, 1, 0, 2, 0]);
    let ticket = [&welcome[2..3], &welcome[5..21]].concat();
    assert_eq!(&recv(&mut socket)[15..], &[1, 4, 6]);
    socket
        .send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4]))
        .unwrap();
    assert_eq!(recv(&mut socket)[5], 1);
    assert!(g.connect("bob", &bundle, key, &ticket).read().is_err());
    let mut resumed = g.connect("alice", &bundle, key, &ticket);
    assert_eq!(recv(&mut resumed)[2], 0);
    assert_eq!(recv(&mut resumed)[5], 1);
    let replace = g.run("host", &["room", "reissue", "op.json", "--seat", "0"], true);
    assert_eq!(replace["playerId"], a["playerId"]);
    assert!(
        g.connect("bob", &bundle, &replace["roomKey"], &[])
            .read()
            .is_err()
    );
    assert!(g.connect("alice", &bundle, key, &[]).read().is_err());
    let mut fresh = g.connect("alice", &bundle, &replace["roomKey"], &[]);
    assert_eq!(recv(&mut fresh)[2], 0);
    assert_eq!(recv(&mut fresh)[5], 1);
    g.stop();
    let replay = g.run("host", &["replay", "game.rbj", "--project", "cards"], true);
    assert_eq!(replay["rosterBound"], true);
    let before = fs::read(g.root.join("game.rbj")).unwrap();
    g.start(
        "host",
        &["dev", "cards", "--resume-from", "game.rbj"],
        false,
    );
    g.start(
        "host",
        &["host", "cards", "--port", "0", "--resume-from", "game.rbj"],
        false,
    );
    fs::create_dir(g.root.join("swapped")).unwrap();
    for i in 0..2 {
        fs::copy(
            g.root.join(format!("members/{i}.pem")),
            g.root.join(format!("swapped/{}.pem", 1 - i)),
        )
        .unwrap();
    }
    g.start(
        "host",
        &[
            "host",
            "cards",
            "--port",
            "0",
            "--roster",
            "swapped",
            "--resume-from",
            "game.rbj",
        ],
        false,
    );
    assert_eq!(fs::read(g.root.join("game.rbj")).unwrap(), before);
    g.start(
        "host",
        &[
            "host",
            "cards",
            "--port",
            "0",
            "--invites",
            "restored.json",
            "--roster",
            "members",
            "--resume-from",
            "game.rbj",
        ],
        true,
    );
    let restored = g.json("restored.json");
    let mut ws = g.connect("alice", &restored, &restored["invites"][0]["roomKey"], &[]);
    assert_eq!(recv(&mut ws)[2], 0);
    let full = recv(&mut ws);
    assert_eq!(full[5], 1);
    assert_eq!(full[14], 4);
}

#[test]
fn player_files_relay_only_for_the_owner_and_block_unlisted_seats() {
    let mut g = Game::new("relay");
    let a = g.run("alice", &["player", "--out", "members/1.pem"], true);
    let inspected = g.run("host", &["player", "--inspect", "members/1.pem"], true);
    assert_eq!(a["playerId"], inspected["playerId"]);
    assert!(!g.root.join("host").exists());
    assert_eq!(a["playerId"], g.run("alice", &["player"], true)["playerId"]);
    assert_eq!(g.run("alice", &["player"], true)["created"], false);
    assert!(!g.root.join("alice/identity.json").exists());
    let private = g.root.join("alice/player-identity.json");
    assert_eq!(
        private.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        !fs::read_to_string(g.root.join("members/1.pem"))
            .unwrap()
            .contains("PRIVATE")
    );
    let ready = g.start(
        "host",
        &[
            "host",
            "cards",
            "--port",
            "0",
            "--roster",
            "members",
            "--invites",
            "op.json",
        ],
        true,
    );
    assert_eq!(ready["firstEnrolledSeat"], 1);
    assert_eq!(g.json("op.json")["invites"].as_array().unwrap().len(), 1);
    g.run("host", &["invite", "op.json", "--seat", "0"], false);
    g.run(
        "host",
        &["room", "reissue", "op.json", "--seat", "0"],
        false,
    );
    let result = g.run(
        "host",
        &[
            "invite",
            "op.json",
            "--seat",
            "1",
            "--out",
            "one.robio-seat.json",
        ],
        true,
    );
    assert_eq!(result["playerId"], a["playerId"]);
    assert_eq!(g.json("one.robio-seat.json")["version"], 2);
    g.start("bob", &["join", "one.robio-seat.json"], false);
    assert!(!g.root.join("bob/player-identity.json").exists());
    g.run("bob", &["player"], true);
    g.start("bob", &["join", "one.robio-seat.json"], false);
    let relay = g.start("alice", &["join", "one.robio-seat.json"], true);
    assert_eq!(relay["seat"], 1);
    let (http, fragment) = relay["client"].as_str().unwrap().split_once("/#").unwrap();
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
    let mut ws = connect(&[]);
    let hello = ws.read().unwrap().into_data();
    assert_eq!(&hello[..5], &[2, 1, 1, 2, 0]);
    let ticket = [&hello[2..3], &hello[5..21]].concat();
    assert_eq!(&ws.read().unwrap().into_data()[15..], &[2, 3, 5]);
    ws.send(Message::binary(vec![5, 1, 0, 0, 0, 1, 5])).unwrap();
    assert_eq!(ws.read().unwrap().into_data()[5], 1);
    ws.close(None).unwrap();
    drop(ws);
    let mut fresh = connect(&ticket);
    assert_eq!(fresh.read().unwrap().into_data()[2], 1);
    assert_eq!(fresh.read().unwrap().into_data()[5], 1);
    fs::set_permissions(private, fs::Permissions::from_mode(0o644)).unwrap();
    g.run("alice", &["player"], false);
}

#[test]
fn invalid_rosters_fail_before_any_game_launch_and_credentials_are_excluded_from_exports() {
    let mut g = Game::new("invalid");
    g.run("alice", &["player", "--out", "members/0.pem"], true);
    g.run("alice", &["player", "--out", "members/0.pem"], false);
    fs::copy(
        g.root.join("alice/player-identity.json"),
        g.root.join("cards/data.bin"),
    )
    .unwrap();
    g.run(
        "host",
        &["publish", "cards", "--include", "data.bin"],
        false,
    );
    let args = ["host", "cards", "--port", "0", "--roster", "members"];
    fs::write(g.root.join("cards/game.py"), "open('started','w')").unwrap();
    let p = g.root.join("members/0.pem");
    let other = g.root.join("members/1.pem");
    let pem = fs::read_to_string(&p).unwrap();
    for invalid in [
        format!("{pem}{pem}"),
        format!("{pem}-----BEGIN PRIVATE KEY-----"),
        String::from("garbage"),
    ] {
        fs::write(&other, invalid).unwrap();
        g.run("host", &["player", "--inspect", "members/1.pem"], false);
        g.start("host", &args, false);
    }
    fs::copy(&p, &other).unwrap();
    g.start("host", &args, false);
    fs::remove_file(&other).unwrap();
    let mut conflict = args.to_vec();
    conflict.push("--pool");
    g.start("host", &conflict, false);
    std::os::unix::fs::symlink(&p, &other).unwrap();
    g.start("host", &args, false);
    fs::remove_file(&other).unwrap();
    fs::rename(&p, g.root.join("members/2.pem")).unwrap();
    g.start("host", &args, false);
    assert!(!g.root.join("cards/started").exists());
    let id = g.run("alice", &["player"], true);
    assert!(id["playerId"].is_string());
    assert_eq!(id["scope"], json!("local"));
}

#[test]
#[ignore = "128 temporary identities and authenticated TLS WebSockets"]
fn closed_roster_capacity() {
    let mut g = capacity_game("full");
    for i in 0..128 {
        g.run(
            &format!("p{i}"),
            &["player", "--out", &format!("members/{i}.pem")],
            true,
        );
    }
    let ready = g.start(
        "host",
        &[
            "host",
            "full",
            "--roster",
            "members",
            "--port",
            "0",
            "--invites",
            "op.json",
        ],
        true,
    );
    assert_eq!(ready["enrolled"], 128);
    let bundle = g.json("op.json");
    let mut clients = Vec::new();
    for i in 0..128 {
        let mut client = g.connect(
            &format!("p{i}"),
            &bundle,
            &bundle["invites"][i]["roomKey"],
            &[],
        );
        assert_eq!(&recv(&mut client)[..4], &[2, 1, i as u8, 128]);
        assert_eq!(&recv(&mut client)[9..], &[i as u8]);
        clients.push(client);
    }
    let status = g.run("host", &["room", "status", "op.json"], true);
    assert_eq!(status["connected"], 128);
}

#[test]
fn private_identity_rejects_links_directories_and_fifos() {
    let g = Game::new("files");
    g.run("alice", &["player"], true);
    let path = g.root.join("alice/player-identity.json");
    let saved = g.root.join("backup");
    fs::rename(&path, &saved).unwrap();
    std::os::unix::fs::symlink(&saved, &path).unwrap();
    g.run("alice", &["player"], false);
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    g.run("alice", &["player"], false);
    fs::remove_dir(&path).unwrap();
    assert!(
        Command::new("mkfifo")
            .arg("-m")
            .arg("600")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    g.run("alice", &["player"], false);
    assert_eq!(
        g.run("host", &["player", "--inspect", "backup"], false)["ok"],
        false
    );
}

#[test]
fn supplied_tls_name_key_and_roster_work_together() {
    let mut g = Game::new("supplied");
    g.run("alice", &["player", "--out", "members/0.pem"], true);
    let cert =
        rcgen::generate_simple_self_signed(vec!["127.0.0.1".into(), "game.test".into()]).unwrap();
    let key = g.root.join("key.pem");
    fs::write(g.root.join("cert.pem"), cert.cert.pem()).unwrap();
    fs::write(&key, cert.signing_key.serialize_pem()).unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    let args = [
        "host",
        "cards",
        "--roster",
        "members",
        "--port",
        "0",
        "--cert",
        "cert.pem",
        "--key",
        "key.pem",
        "--invites",
    ];
    let named = |domain| [args.as_slice(), &["op.json", "--domain", domain]].concat();
    let bad = g.start("host", &named("unrelated.test"), false);
    assert!(bad["message"].as_str().unwrap().contains("advertised name"));
    assert!(!g.root.join("op.json").exists());
    let ready = g.start("host", &named("game.test"), true);
    assert!(
        ready["url"]
            .as_str()
            .unwrap()
            .starts_with("wss://game.test:")
    );
    g.stop();
    let forwarded = [
        args.as_slice(),
        &[
            "dns.json",
            "--domain",
            "game.test",
            "--advertise-port",
            "443",
        ],
    ]
    .concat();
    let ready = g.start("host", &forwarded, true);
    assert_eq!(ready["url"], "wss://game.test/play");
    assert_eq!(ready["origin"], "https://game.test");
    assert_eq!(ready["forwarded"], true);
    g.stop();
    let mismatch = [
        args.as_slice(),
        &["invalid.json", "--advertise", "192.0.2.45:443"],
    ]
    .concat();
    let bad = g.start("host", &mismatch, false);
    assert!(bad["message"].as_str().unwrap().contains("advertised name"));
    assert!(!g.root.join("invalid.json").exists());
    g.stop();
    let second = [args.as_slice(), &["second.json"]].concat();
    let ready = g.start("host", &second, true);
    assert_eq!(ready["developmentCertificate"], false);
    let mut bundle = g.json("second.json");
    assert!(bundle["developmentCertificatePem"].is_null());
    // The test client pins this operator-provided PEM independently.
    bundle["developmentCertificatePem"] = json!(cert.cert.pem());
    let mut alice = g.connect("alice", &bundle, &bundle["invites"][0]["roomKey"], &[]);
    assert_eq!(recv(&mut alice)[2], 0);
    assert_eq!(&recv(&mut alice)[15..], &[1, 4, 6]);
}

const DURABLE: &[&str] = &["host", "cards", "--port", "0", "--state", "room"];
const OP: &str = "room/room.robio-invites.json";

fn hex_bytes(v: &Value) -> Vec<u8> {
    let s = v.as_str().unwrap();
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn checked(g: &Game, bundle: &Value, seat: usize, attempt: u8, ticket: &[u8]) -> Socket {
    checked_flags(g, bundle, seat, attempt, ticket, 3)
}
fn checked_flags(
    g: &Game,
    bundle: &Value,
    seat: usize,
    attempt: u8,
    ticket: &[u8],
    flags: u8,
) -> Socket {
    let mut ws = g.tls(None, bundle).unwrap();
    let mut frame = vec![11, bundle["protocol"].as_u64().unwrap() as u8];
    frame.extend(hex_bytes(&bundle["invites"][seat]["roomKey"]));
    frame.push(flags);
    frame.extend(hex_bytes(&bundle["contractId"]));
    frame.extend([attempt; 16]);
    if !ticket.is_empty() {
        frame.push(seat as u8);
        frame.extend(ticket);
    }
    ws.send(Message::binary(frame)).unwrap();
    ws
}
fn confirm(ws: &mut Socket, hello: &[u8]) -> Vec<u8> {
    assert_eq!(hello[0], 2);
    ws.send(Message::binary([&[12], &hello[5..21]].concat()))
        .unwrap();
    recv(ws)
}
fn crash(g: &mut Game) {
    let mut c = g.processes.pop().unwrap();
    c.kill().unwrap();
    assert!(!c.wait().unwrap().success());
}

#[test]
fn durable_crashes_keep_claims_revocations_retries_and_private_views() {
    let mut g = Game::new("durable");
    let ready = g.start("host", DURABLE, true);
    assert_eq!(ready["durableSeats"], true);
    assert_eq!(ready["reopened"], false);
    let original = g.json(OP);
    let mut alice = checked(&g, &original, 0, 11, &[]);
    let first = recv(&mut alice);
    assert_eq!(&confirm(&mut alice, &first)[15..], &[1, 4, 6]);
    alice
        .send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4]))
        .unwrap();
    let bid = recv(&mut alice);
    assert_eq!(bid[5], 1);
    g.run("host", &["room", "revoke", OP, "--seat", "1"], true);
    crash(&mut g);
    let restored = g.start("host", DURABLE, true);
    assert_eq!(restored["reopened"], true);
    assert_eq!(restored["restoredTick"], 1);
    assert_eq!(restored["url"], ready["url"]);
    assert_eq!(restored["certificateSha256"], ready["certificateSha256"]);
    let operator = g.json(OP);
    assert_ne!(operator["adminKey"], original["adminKey"]);
    assert_eq!(operator["invites"].as_array().unwrap().len(), 1);
    assert!(checked(&g, &original, 1, 22, &[]).read().is_err());
    assert_eq!(recv(&mut checked(&g, &original, 0, 11, &[])), [7]);

    let ticket = &first[5..21];
    let mut second = checked(&g, &original, 0, 33, ticket);
    let pending = recv(&mut second);
    assert_ne!(ticket, &pending[5..21]);
    crash(&mut g); // server sent Welcome, client never confirmed it
    g.start("host", DURABLE, true);
    assert_eq!(recv(&mut checked(&g, &original, 0, 34, ticket)), [8]);
    let mut retry = checked(&g, &original, 0, 33, ticket);
    assert_eq!(recv(&mut retry), pending);
    let baseline = confirm(&mut retry, &pending);
    assert_eq!(&baseline[..9], &[3, 1, 0, 0, 0, 1, 0, 0, 0]);
    assert_eq!(&baseline[9..], &[1, 0, 0, 0, 0, 4, 1, 6]);
    let status = g.run("host", &["room", "status", OP], true);
    assert_eq!(status["seats"][0]["recoveredWelcomes"], 1);
    assert_eq!(status["seats"][1]["revoked"], true);
    let fresh = g.run("host", &["room", "reissue", OP, "--seat", "1"], true);
    g.stop();
    g.start("host", DURABLE, true);
    assert_eq!(recv(&mut checked(&g, &original, 0, 33, ticket)), [8]);
    assert!(checked(&g, &original, 1, 22, &[]).read().is_err());
    let updated = g.json(OP);
    assert_eq!(updated["invites"][1]["roomKey"], fresh["roomKey"]);
    let mut bob = checked(&g, &updated, 1, 44, &[]);
    let welcome = recv(&mut bob);
    assert_eq!(
        &confirm(&mut bob, &welcome)[9..],
        &[1, 0, 0, 0, 0, 0, 2, 3, 5]
    );
    g.stop();

    let path = g.root.join("room/match.rbj");
    let bytes = fs::read(&path).unwrap();
    let key = hex_bytes(&original["invites"][0]["roomKey"]);
    let secret: Vec<u8> =
        serde_json::from_value(g.json("room/host.robio-private.json")["secret"].clone()).unwrap();
    for value in [ticket, &pending[5..21], &key, &secret, &[33; 16]] {
        assert!(!bytes.windows(value.len()).any(|w| w == value));
    }
    fs::copy(path, g.root.join("copy.rbj")).unwrap();
    let replay = g.run("host", &["replay", "copy.rbj", "--project", "cards"], true);
    assert_eq!(replay["durableSeats"], true);
    assert_eq!(replay["accessRecords"], 8);
    assert_eq!(replay["ticks"], 1);
    g.start(
        "host",
        &["host", "cards", "--port", "0", "--resume-from", "copy.rbj"],
        false,
    );
}

#[test]
fn durable_room_refuses_stale_journals_and_damaged_or_exposed_secrets() {
    let mut g = Game::new("durable guard");
    let game = g.root.join("cards/game.py");
    let good = fs::read(&game).unwrap();
    fs::write(&game, "raise RuntimeError()").unwrap();
    g.start("host", DURABLE, false);
    assert!(!g.root.join("room").exists());
    fs::write(game, good).unwrap();
    g.start("host", DURABLE, true);
    let journal = g.root.join("room/match.rbj");
    let checkpoint = g.root.join("room/access.robio-private.json");
    let before = fs::read(&journal).unwrap();
    g.run("host", &["room", "revoke", OP, "--seat", "0"], true);
    g.stop();
    let after = fs::read(&journal).unwrap();
    fs::write(&journal, before).unwrap();
    let err = g.start("host", DURABLE, false);
    assert!(
        err["message"].as_str().unwrap().contains("checkpoint"),
        "{err}"
    );
    let mut corrupt = after.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(&journal, corrupt).unwrap();
    g.start("host", DURABLE, false);
    fs::write(&journal, after).unwrap();
    fs::set_permissions(&checkpoint, fs::Permissions::from_mode(0o644)).unwrap();
    g.start("host", DURABLE, false);
    fs::set_permissions(&checkpoint, fs::Permissions::from_mode(0o600)).unwrap();
    let mut bad = g.json("room/access.robio-private.json");
    bad[0] = json!(0);
    fs::write(checkpoint, serde_json::to_vec(&bad).unwrap()).unwrap();
    g.start("host", DURABLE, false);
}

#[test]
fn durable_roster_retains_original_expiration_and_certificate_requirement() {
    let mut g = Game::new("durable roster");
    g.run("alice", &["player", "--out", "members/0.pem"], true);
    g.run("bob", &["player", "--out", "members/1.pem"], true);
    let args = [DURABLE, &["--roster", "members", "--invite-ttl-secs", "2"]].concat();
    g.start("host", &args, true);
    let initial = g.json(OP);
    let key = &initial["invites"][0]["roomKey"];
    let mut alice = g.connect("alice", &initial, key, &[]);
    let welcome = recv(&mut alice);
    let ticket = [&welcome[2..3], &welcome[5..21]].concat();
    recv(&mut alice);
    g.stop();
    g.start("host", DURABLE, false);
    let bob = g.root.join("members/1.pem");
    let cert = fs::read(&bob).unwrap();
    fs::remove_file(&bob).unwrap();
    g.start("host", &args, false);
    fs::write(bob, cert).unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    g.start("host", &args, true);
    assert_eq!(g.json(OP)["invites"], json!([]));
    assert!(g.tls(None, &initial).is_none());
    assert!(g.connect("bob", &initial, key, &ticket).read().is_err());
    assert!(
        g.connect("bob", &initial, &initial["invites"][1]["roomKey"], &[])
            .read()
            .is_err()
    );
    let mut resumed = g.connect("alice", &initial, key, &ticket);
    assert_eq!(recv(&mut resumed)[2], 0);
    assert_eq!(&recv(&mut resumed)[15..], &[1, 4, 6]);
}

#[test]
#[ignore = "100 TLS connections and a forced host crash during a live Battle Royale"]
fn durable_royale_reconnects_a_hundred_seats_after_crash() {
    run_royale_recovery(false);
}

#[test]
#[ignore = "100 TLS seats over live certificate renewal, process loss and authenticated replay"]
fn durable_royale_tls_renewal_under_load() {
    run_royale_recovery(true);
}

fn run_royale_recovery(renew: bool) {
    use std::time::Instant;
    let mut g = Game::new(if renew {
        "royale tls renewal"
    } else {
        "durable royale"
    });
    g.run("host", &["init", "island", "--example", "royale"], true);
    let args = [
        "host",
        "island",
        "--state",
        "room",
        "--port",
        "0",
        "--rtt-ms",
        "120",
        "--jitter-ms",
        "20",
        "--loss-pct",
        "5",
        "--reorder-pct",
        "10",
    ];
    let mut args = args.to_vec();
    let mut external = None;
    if renew {
        args.extend_from_slice(TLS_ARGS);
        let (cert, key) = pem_pair("127.0.0.1");
        install_pair(&g, &cert, &key);
        external = Some(cert);
    }
    let mut tickets = vec![Vec::new(); 100];
    let mut bundle = Value::Null;
    let mut last_tick = 0;
    for round in 0..2u8 {
        let start = Instant::now();
        let ready = g.start("host", &args, true);
        let open = start.elapsed();
        assert!(ready["restoredTick"].as_u64().unwrap() >= last_tick);
        if round == 0 {
            bundle = g.json(OP);
            if let Some(cert) = &external {
                bundle["developmentCertificatePem"] = json!(cert);
            }
        } else if renew {
            assert_eq!(ready["certificateSha256"], bundle["certificateSha256"]);
        }
        // Stay within the eight concurrent handshakes per peer address.
        let mut connected = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for lane in 0..8 {
                let (g, b, t) = (&g, &bundle, &tickets);
                handles.push(scope.spawn(move || {
                    let mut clients = Vec::new();
                    for i in (lane..100).step_by(8) {
                        let mut ws = checked(g, b, i, round + 1, &t[i]);
                        let msg = recv(&mut ws);
                        assert_eq!(&msg[..4], &[2, 2, i as u8, 100]);
                        assert_ne!(t[i], &msg[5..21]);
                        let full = confirm(&mut ws, &msg);
                        assert_eq!(full[0], 3);
                        assert_eq!(&full[5..9], &u32::from(round).to_le_bytes());
                        if !renew {
                            ws.send(Message::binary(vec![5, round + 1, 0, 0, 0, 17, i as u8, 0]))
                                .unwrap();
                        }
                        clients.push((i, msg[5..21].to_vec(), ws));
                    }
                    clients
                }));
            }
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        let joined = start.elapsed();
        if renew {
            // All established sockets must be able to send after the switch.
            let (cert, key) = pem_pair("127.0.0.1");
            install_pair(&g, &cert, &key);
            let change = g.run("host", RELOAD, true);
            assert_eq!(change["tlsRenewed"], true);
            assert_eq!(change["previousSha256"], bundle["certificateSha256"]);
            bundle["certificateSha256"] = change["certificateSha256"].clone();
            bundle["developmentCertificatePem"] = json!(cert);
            for (i, _, ws) in &mut connected {
                ws.send(Message::binary(vec![
                    5,
                    round + 1,
                    0,
                    0,
                    0,
                    17,
                    *i as u8,
                    0,
                ]))
                .unwrap();
            }
        }
        for (i, t, _) in &connected {
            tickets[*i] = t.clone();
        }
        let status = loop {
            let info = g.run("host", &["room", "status", OP], true);
            assert_eq!(info["connected"], 100);
            if info["seats"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["ack"] == round + 1)
            {
                break info;
            }
            assert!(
                joined + Duration::from_secs(5) > start.elapsed(),
                "ACK deadline"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        last_tick = status["tick"].as_u64().unwrap();
        assert_eq!(
            status["journalUsage"]["accessRecords"],
            (200 + u64::from(renew)) * (1 + u64::from(round))
        );
        eprintln!(
            "round={round} open_ms={} all_baselines_ms={} all_acks_ms={} tick={last_tick} journal_bytes={} late_loops={}",
            open.as_millis(),
            joined.as_millis(),
            start.elapsed().as_millis(),
            status["journalUsage"]["bytes"],
            status["lateLoops"]
        );
        if round == 0 {
            crash(&mut g);
        } else {
            g.stop();
        }
        drop(connected);
    }
    let replay = g.run(
        "host",
        &["replay", "room/match.rbj", "--project", "island"],
        true,
    );
    assert_eq!(replay["accessRecords"], if renew { 402 } else { 400 });
    assert!(replay["ticks"].as_u64().unwrap() >= last_tick);
}

#[test]
fn durable_sync_failure_withholds_welcome_and_recovers_verified_tail() {
    let mut g = Game::new("durable interrupted");
    g.start("host", DURABLE, true);
    let bundle = g.json(OP);
    let checkpoint = g.root.join("room/access.robio-private.json");
    let old = g.root.join("previous");
    fs::rename(&checkpoint, &old).unwrap();
    // A directory blocks atomic replacement after the new record has synced.
    fs::create_dir(&checkpoint).unwrap();
    let mut socket = checked(&g, &bundle, 0, 9, &[]);
    assert!(socket.read().is_err(), "sent credentials before checkpoint");
    let child = g.processes.last_mut().unwrap();
    assert!(!child.wait().unwrap().success());
    fs::remove_dir(&checkpoint).unwrap();
    fs::rename(old, &checkpoint).unwrap();
    let journal = g.root.join("room/match.rbj");
    let synced = fs::metadata(&journal).unwrap().len();
    g.start("host", DURABLE, true);
    assert_eq!(g.json("room/access.robio-private.json")[0], synced);
    assert_eq!(recv(&mut checked(&g, &bundle, 0, 10, &[])), [7]);
    let mut retry = checked(&g, &bundle, 0, 9, &[]);
    let msg = recv(&mut retry);
    assert_eq!(&confirm(&mut retry, &msg)[15..], &[1, 4, 6]);
}

#[test]
fn durable_files_cannot_be_placed_in_or_published_with_a_release() {
    let mut g = Game::new("durable export");
    g.run("host", &["publish", "cards", "--out", "signed"], true);
    g.start(
        "host",
        &["host", "signed", "--port", "0", "--state", "signed/keys"],
        false,
    );
    assert!(!g.root.join("signed/keys").exists());
    g.run("host", &["verify", "signed"], true);
    for other in [
        &["--journal", "test.rbj"][..],
        &["--resume-from", "test.rbj"],
        &["--invites", "op.json"],
    ] {
        let args = [DURABLE, other].concat();
        assert_eq!(g.run("host", &args, false)["code"], "invalid_arguments");
    }
    assert!(!g.root.join("room").exists());
    g.start("host", DURABLE, true);
    g.stop();
    for name in ["host.robio-private.json", "disguised.json"] {
        fs::copy(
            g.root.join("room/host.robio-private.json"),
            g.root.join("cards").join(name),
        )
        .unwrap();
        g.run(
            "host",
            &["publish", "cards", "--dry-run", "--include", name],
            false,
        );
    }
}

#[test]
fn durable_pool_keeps_refusals_and_fallback_after_all_hosts_restart() {
    let mut g = Game::new("durable fallback");
    let a = [DURABLE, &["--pool"]].concat();
    let b = ["host", "cards", "--port", "0", "--state", "other", "--pool"];
    let second = "other/room.robio-invites.json";
    let request = [
        "match",
        OP,
        second,
        "--players",
        "2",
        "--request-id",
        "squad-in-flight",
    ];
    let refused = [
        "match",
        OP,
        second,
        "--players",
        "1",
        "--request-id",
        "no-seats",
    ];
    let incompatible = [
        "match",
        OP,
        second,
        "--players",
        "1",
        "--request-id",
        "wrong-build",
        "--contract-id",
        "ffffffffffffffffffffffffffffffff",
    ];
    g.start("host", &a, true);
    g.start("host", &b, true);
    let block = g.run("host", &["match", OP, "--players", "2"], true);
    let booking = g.run("host", &request, true);
    assert_eq!(booking["room"], second);
    assert_eq!(booking["roomsChecked"], 2);
    let no = g.run("host", &refused, false);
    assert_eq!(no["code"], "no_capacity");
    let wrong = g.run("host", &incompatible, false);
    assert_eq!(wrong["code"], "contract_mismatch");
    let before = g.json(OP);
    let original = g.run(
        "host",
        &[
            "invite",
            second,
            "--seat",
            "0",
            "--reservation",
            booking["reservation"].as_str().unwrap(),
        ],
        true,
    );
    crash(&mut g);
    crash(&mut g);
    g.start("host", DURABLE, false);
    g.start("host", &[a.as_slice(), &["--teams", "2"]].concat(), false);
    g.start("host", &b, true);
    g.start("host", &a, true);
    assert_ne!(g.json(OP)["adminKey"], before["adminKey"]);
    assert_eq!(g.json(OP)["stateId"], before["stateId"]);
    let release = [
        "room",
        "release",
        OP,
        "--reservation",
        block["reservation"].as_str().unwrap(),
    ];
    assert_eq!(g.run("host", &release, true)["released"], json!([0, 1]));
    let mut changed = request;
    changed[4] = "1";
    assert_eq!(g.run("host", &changed, false)["code"], "request_conflict");
    assert_eq!(g.run("host", &request, true), booking);
    assert_eq!(g.run("host", &refused, false), no);
    assert_eq!(g.run("host", &incompatible, false), wrong);
    assert_eq!(
        g.run(
            "host",
            &[
                "invite",
                second,
                "--seat",
                "0",
                "--reservation",
                booking["reservation"].as_str().unwrap()
            ],
            true
        ),
        original
    );
    assert_eq!(
        g.run("host", &["room", "status", OP], true)["matchRequests"],
        3
    );
    g.stop();
    let journal = g.root.join("other/match.rbj");
    let data = fs::read(&journal).unwrap();
    for secret in [
        hex_bytes(&original["roomKey"]),
        hex_bytes(&booking["reservation"]),
        b"squad-in-flight".to_vec(),
    ] {
        assert!(!data.windows(secret.len()).any(|w| w == secret));
    }
    let replay = g.run(
        "host",
        &["replay", "other/match.rbj", "--project", "cards"],
        true,
    );
    assert_eq!(replay["teams"], 1);
    assert_eq!(replay["matchRequests"], 3);
    assert_eq!(replay["partyRecords"], 3);
    assert_eq!(replay["ticks"], 0);
    g.start("host", &a, true);
    g.start("host", &b, true);
    assert_eq!(g.run("host", &request, true), booking);
    assert_eq!(g.run("host", &release, true)["released"], json!([]));
}

#[test]
fn durable_party_release_retains_claims_and_excludes_revoked_seats() {
    let mut g = Game::new("durable release");
    g.run("host", &["init", "squad", "--example", "heroes"], true);
    let args = [
        "host", "squad", "--port", "0", "--pool", "--teams", "2", "--state", "room",
    ];
    let request = ["match", "room", "--players", "4", "--request-id", "blue"];
    g.start("host", &args, true);
    let group = g.run("host", &request, true);
    assert_eq!(group["seats"], json!([0, 2, 4, 6]));
    let id = group["reservation"].as_str().unwrap();
    let mut bundle = g.json(OP);
    assert_eq!(bundle["invites"], json!([]));
    for i in ["0", "2", "4", "6"] {
        let seat = g.run(
            "host",
            &["invite", OP, "--seat", i, "--reservation", id],
            true,
        );
        while bundle["invites"].as_array().unwrap().len() < i.parse::<usize>().unwrap() {
            bundle["invites"].as_array_mut().unwrap().push(Value::Null);
        }
        bundle["invites"].as_array_mut().unwrap().push(seat);
    }
    let mut client = checked(&g, &bundle, 0, 12, &[]);
    let hello = recv(&mut client);
    confirm(&mut client, &hello);
    g.run("host", &["room", "revoke", OP, "--seat", "2"], true);
    g.run("host", &["room", "reissue", OP, "--seat", "4"], true);
    let release = ["room", "release", "room", "--reservation", id];
    let out = g.run("host", &release, true);
    assert_eq!(out["released"], json!([6]));
    assert_eq!(out["retained"], json!([0]));
    crash(&mut g);
    g.start("host", &args, true);
    let status = g.run("host", &["room", "status", OP], true);
    assert_eq!(status["seats"][0]["claimed"], true);
    assert_eq!(status["seats"][2]["revoked"], true);
    assert_eq!(status["seats"][2]["available"], false);
    assert_eq!(status["seats"][4]["available"], false);
    assert_eq!(status["seats"][4]["joinable"], true);
    assert_eq!(status["seats"][6]["available"], true);
    assert_eq!(g.run("host", &request, false)["code"], "reservation_stale");
    for i in [2, 4, 6] {
        assert!(checked(&g, &bundle, i, 13, &[]).read().is_err());
    }
    let mut resumed = checked(&g, &bundle, 0, 14, &hello[5..21]);
    let next = recv(&mut resumed);
    assert_ne!(&next[5..21], &hello[5..21]);
    assert_eq!(confirm(&mut resumed, &next)[0], 3);
    assert_eq!(g.run("host", &release, true)["released"], json!([]));
    assert_eq!(
        g.run("host", &["match", OP, "--players", "6"], true)["team"],
        1
    );
    assert_eq!(
        g.run("host", &["match", OP, "--players", "3"], true)["seats"],
        json!([6, 8, 10])
    );
}

#[test]
fn durable_party_ttl_is_absolute_and_old_retries_never_take_new_seats() {
    let mut g = Game::new("durable expiration");
    let args = [DURABLE, &["--pool"]].concat();
    g.start(
        "host",
        &[args.as_slice(), &["--invite-ttl-secs", "1"]].concat(),
        true,
    );
    let first = ["match", OP, "--players", "2", "--request-id", "red"];
    let booking = g.run("host", &first, true);
    g.stop();
    std::thread::sleep(Duration::from_millis(1100));
    g.start("host", &args, true);
    assert_eq!(g.run("host", &first, false)["code"], "reservation_stale");
    let next = g.run(
        "host",
        &["match", OP, "--players", "2", "--request-id", "next"],
        true,
    );
    assert_ne!(booking["reservation"], next["reservation"]);
    g.stop();
    g.start("host", &args, true);
    assert_eq!(g.run("host", &first, false)["code"], "reservation_stale");
    let old = booking["reservation"].as_str().unwrap();
    assert_eq!(
        g.run("host", &["room", "release", OP, "--reservation", old], true)["released"],
        json!([])
    );
    assert_eq!(
        g.run("host", &["room", "status", OP], true)["seats"][0]["reservation"],
        next["reservation"]
    );
}

fn capacity_game(name: &str) -> Game {
    let g = Game::new(name);
    fs::create_dir(g.root.join("full")).unwrap();
    fs::write(
        g.root.join("full/robio.json"),
        json!({"protocol":1,"seats":128,"tickHz":0,"command":["python3","game.py"]}).to_string(),
    )
    .unwrap();
    fs::write(g.root.join("full/game.py"), format!("PROTOCOL=1\nSEATS=128\ndef step(tick,commands): return [bytes([i]) for i in range(SEATS)]\n{}",include_str!("../examples/loop.py"))).unwrap();
    g
}

#[test]
fn durable_pool_all_128_seats_are_one_transaction_across_a_failed_checkpoint() {
    let mut g = capacity_game("transaction");
    let args = ["host", "full", "--port", "0", "--state", "room", "--pool"];
    g.start("host", &args, true);
    let before = g.run("host", &["room", "status", "room"], true);
    let request = [
        "match",
        "room",
        "--players",
        "128",
        "--request-id",
        "everyone",
    ];
    let checkpoint = g.root.join("room/access.robio-private.json");
    let saved = g.root.join("previous");
    fs::rename(&checkpoint, &saved).unwrap();
    fs::create_dir(&checkpoint).unwrap();
    let failure = g.run("host", &request, false);
    assert!(failure["reservation"].is_null());
    assert!(!g.processes.last_mut().unwrap().wait().unwrap().success());
    fs::remove_dir(&checkpoint).unwrap();
    fs::rename(saved, &checkpoint).unwrap();
    g.start("host", &args, true);
    let party = g.run("host", &request, true);
    assert_eq!(party["seats"], json!((0..128).collect::<Vec<_>>()));
    let status = g.run("host", &["room", "status", "room"], true);
    assert_eq!(status["matchRequests"], 1);
    assert_eq!(status["journalUsage"]["partyRecords"], 1);
    assert_eq!(
        status["journalUsage"]["bytes"].as_u64().unwrap()
            - before["journalUsage"]["bytes"].as_u64().unwrap(),
        126
    );
    let key = party["reservation"].as_str().unwrap();
    assert!(
        status["seats"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["reservation"] == key)
    );
    let last = g.run(
        "host",
        &["invite", "room", "--seat", "127", "--reservation", key],
        true,
    );
    let first = g.run(
        "host",
        &["invite", "room", "--seat", "0", "--reservation", key],
        true,
    );
    assert_ne!(first["roomKey"], last["roomKey"]);
    let release = ["room", "release", "room", "--reservation", key];
    assert_eq!(g.run("host", &release, true)["released"], party["seats"]);
    g.stop();
    let path = g.root.join("room/match.rbj");
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
    g.start("host", &args, false);
    let repaired = g.run(
        "host",
        &[
            "replay",
            "room/match.rbj",
            "--project",
            "full",
            "--repair-to",
            "prefix.rbj",
        ],
        true,
    );
    assert_eq!(repaired["discardedTailBytes"], 125);
    assert_eq!(repaired["partyRecords"], 1);
    fs::write(&path, fs::read(g.root.join("prefix.rbj")).unwrap()).unwrap();
    g.start("host", &args, false);
    fs::write(&path, bytes).unwrap();
    g.start("host", &args, true);
    assert_eq!(g.run("host", &request, false)["code"], "reservation_stale");
    assert!(
        g.run("host", &["room", "status", "room"], true)["seats"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["available"] == true)
    );
}

#[test]
fn replacement_worker_keeps_active_party_decisions_in_both_journal_modes() {
    for durable in [true, false] {
        let mut g = Game::new(if durable {
            "durable pool worker"
        } else {
            "plain pool worker"
        });
        let script = g.root.join("cards/game.py");
        let rules = fs::read_to_string(&script).unwrap();
        let monitor = r#"
import os, threading, time
def watch():
    while not os.path.exists("crash"):
        time.sleep(.01)
    os._exit(37)
if not os.path.exists("crash"):
    threading.Thread(target=watch,daemon=True).start()
"#;
        fs::write(script, format!("{monitor}\n{rules}")).unwrap();
        let options = if durable {
            vec!["--state", "room"]
        } else {
            vec!["--journal", "match.rbj", "--invites", "op.json"]
        };
        let args = [&["host", "cards", "--pool", "--port", "0"][..], &options].concat();
        let room = if durable { "room" } else { "op.json" };
        g.start("host", &args, true);
        let request = [
            "match",
            room,
            "--players",
            "1",
            "--request-id",
            "live-booking",
        ];
        let booking = g.run("host", &request, true);
        let declined = ["match", room, "--players", "2", "--request-id", "too-big"];
        let no = g.run("host", &declined, false);
        assert_eq!(no["code"], "no_capacity");
        let mut bundle = g.json(if durable { OP } else { room });
        let invite = [
            "invite",
            room,
            "--seat",
            "0",
            "--reservation",
            booking["reservation"].as_str().unwrap(),
        ];
        bundle["invites"] = json!([g.run("host", &invite, true)]);
        let mut client = checked(&g, &bundle, 0, 1, &[]);
        let msg = recv(&mut client);
        confirm(&mut client, &msg);
        client
            .send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4]))
            .unwrap();
        assert_eq!(recv(&mut client)[5], 1);
        fs::write(g.root.join("cards/crash"), "").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let status = g.run("host", &["room", "status", room], true);
            if status["workerRestarts"] == 1 {
                assert_eq!(status["matchRequests"], 2);
                assert_eq!(status["connected"], 1);
                assert_eq!(status["seats"][0]["ack"], 1);
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(g.run("host", &request, true), booking);
        assert_eq!(g.run("host", &declined, false), no);
        let mut resumed = checked(&g, &bundle, 0, 2, &msg[5..21]);
        let rotated = recv(&mut resumed);
        assert_eq!(
            &confirm(&mut resumed, &rotated)[9..],
            &[1, 0, 0, 0, 0, 4, 1, 6]
        );
        assert_eq!(
            g.run("host", &["match", room, "--players", "1"], true)["seats"],
            json!([1])
        );
    }
}

#[test]
fn interrupted_steps_recover_one_private_commit_and_stop_on_a_second_breach() {
    for (label, limit, action) in [
        ("deadline", "worker_step_ms", "pass"),
        (
            "helper",
            "worker_processes",
            "import subprocess, sys; subprocess.Popen([sys.executable,'-c','import time; time.sleep(10)'])",
        ),
    ] {
        let mut g = Game::new(label);
        let path = g.root.join("cards/game.py");
        let rules = fs::read_to_string(&path).unwrap();
        // Send only part of a private view. The first bad step will
        // succeed on retry. Another violation must hit the restart limit.
        let fault = format!(
            r#"    global round_id
    import os, time
    if tick and not os.path.exists(f"started-{{tick}}"):
        open(f"started-{{tick}}","w").close()
        os.write(0,bytes([9,0,255]))
        {action}
        time.sleep(10)"#
        );
        assert!(rules.contains("    global round_id"));
        fs::write(path, rules.replace("    global round_id", &fault)).unwrap();
        let ms = if label == "deadline" { "100" } else { "4000" };
        let args = [
            DURABLE,
            &["--worker-step-ms", ms, "--worker-processes", "1"],
        ]
        .concat();
        let ready = g.start("host", &args, true);
        assert_eq!(ready["workerGroupUsage"]["processes"], 1);
        let bundle = g.json(OP);
        let mut s = checked(&g, &bundle, 0, 19, &[]);
        let hello = recv(&mut s);
        let full = confirm(&mut s, &hello);
        assert_eq!(&full[15..], &[1, 4, 6]);
        let begin = std::time::Instant::now();
        s.send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4])).unwrap();
        let committed = recv(&mut s);
        assert_eq!(
            committed,
            vec![3, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 4, 1, 6]
        );
        assert!(begin.elapsed() < Duration::from_secs(3));
        let status = g.run("host", &["room", "status", "room"], true);
        assert_eq!(status["workerRestarts"], 1);
        assert_eq!(status["lastWorkerLimit"]["reason"], limit);
        assert_eq!(status["workerLimits"], ready["workerLimits"]);
        assert_eq!(status["workerGroupUsage"]["processes"], 1);
        assert_eq!(status["connected"], 1);

        s.send(Message::binary(vec![5, 2, 0, 0, 0, 1, 6])).unwrap();
        assert!(s.read().is_err());
        let child = g.processes.last_mut().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while child.try_wait().unwrap().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "worker did not terminate"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!child.wait().unwrap().success());
        let report: Value = serde_json::from_reader(child.stdout.take().unwrap()).unwrap();
        assert_eq!(report["workerLimit"]["reason"], limit, "{report}");
        let replay = g.run(
            "host",
            &["replay", "room/match.rbj", "--project", "cards"],
            true,
        );
        assert_eq!(replay["ticks"], 1);
        assert_eq!(replay["acks"], json!([1, 0]));
        g.start("host", &args, true);
        let mut restored = checked(&g, &bundle, 0, 20, &hello[5..21]);
        let next = recv(&mut restored);
        assert_eq!(confirm(&mut restored, &next), committed);
    }
}

#[test]
fn checkpoints_keep_hidden_bids_and_replay_access_even_after_a_crash() {
    let mut g = Game::new("checkpoint-private");
    let image = g.root.join("room/game.robio-private.bin");
    let journal = g.root.join("room/match.rbj");
    g.start("host", DURABLE, true);
    let bundle = g.json(OP);
    let mut s = checked(&g, &bundle, 0, 7, &[]);
    let hello = recv(&mut s);
    confirm(&mut s, &hello);
    for seq in 1..=3 {
        // Repeated bids advance the acknowledgement but cannot change the first bid.
        s.send(Message::binary(vec![
            5,
            seq,
            0,
            0,
            0,
            1,
            if seq == 1 { 4 } else { 6 },
        ]))
        .unwrap();
        assert_eq!(recv(&mut s)[5], seq);
    }
    let status = g.run("host", &["room", "status", "room"], true);
    let c = &status["journalUsage"]["gameCheckpoint"];
    assert_eq!(c["savedTick"], 1);
    assert_eq!(c["writeFailures"], 0);
    assert!(c["lastSaveUs"].is_number());
    assert_eq!(
        image.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    g.run("host", &["room", "revoke", "room", "--seat", "1"], true);
    crash(&mut g);
    let bytes = fs::read(&image).unwrap();
    let ready = g.start("host", DURABLE, true);
    let c = &ready["journalUsage"]["gameCheckpoint"];
    assert_eq!(c["restoredFromTick"], 1);
    assert_eq!(c["replayedSteps"], 2);
    assert_eq!(c["rejectedAtRestore"], false);
    assert!(checked(&g, &bundle, 1, 9, &[]).read().is_err());
    let mut resumed = checked(&g, &bundle, 0, 11, &hello[5..21]);
    let welcome = recv(&mut resumed);
    let baseline = confirm(&mut resumed, &welcome);
    assert_eq!(
        baseline,
        [3, 3, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 0, 4, 1, 6]
    );
    g.stop();
    let verified = g.run(
        "host",
        &["replay", "room/match.rbj", "--project", "cards"],
        true,
    );
    assert_eq!(verified["acks"], json!([3, 0]));
    let log = fs::read(&journal).unwrap();
    let mut damaged = log.clone();
    // Even the initial private view digest belongs to the authenticated prefix.
    let header = 8 + 16 + 32;
    let len = u32::from_le_bytes(log[header..header + 4].try_into().unwrap()) as usize;
    damaged[header + 4 + len + 32] ^= 1;
    fs::write(&journal, damaged).unwrap();
    g.start("host", DURABLE, false);
    assert_eq!(fs::read(&journal).unwrap().len(), log.len());
    fs::write(&journal, &log).unwrap();
    let mut corrupt = bytes.clone();
    corrupt[90] ^= 1;
    for data in [corrupt, bytes[..14].to_vec()] {
        fs::write(&image, data).unwrap();
        let ready = g.start("host", DURABLE, true);
        let c = &ready["journalUsage"]["gameCheckpoint"];
        assert_eq!(c["rejectedAtRestore"], true);
        assert!(c["restoredFromTick"].is_null());
        assert_eq!(c["replayedSteps"], 4);
        g.stop();
        assert_eq!(fs::read(&journal).unwrap(), log);
    }
    fs::write(&image, &bytes).unwrap();
    let source = g.root.join("cards/game.py");
    let rules = fs::read_to_string(&source).unwrap();
    fs::write(&source, format!("{rules}\n# New revision\n")).unwrap();
    let ready = g.start("host", DURABLE, true);
    let c = &ready["journalUsage"]["gameCheckpoint"];
    assert_eq!(c["rejectedAtRestore"], true);
    assert_eq!(c["replayedSteps"], 4);
    g.stop();
    fs::write(&source, rules).unwrap();
    fs::remove_file(&image).unwrap();
    std::os::unix::fs::symlink(&journal, &image).unwrap();
    let ready = g.start("host", DURABLE, true);
    assert_eq!(
        ready["journalUsage"]["gameCheckpoint"]["rejectedAtRestore"],
        true
    );
    g.stop();
    fs::remove_file(&image).unwrap();
    let ready = g.start("host", DURABLE, true);
    let c = &ready["journalUsage"]["gameCheckpoint"];
    assert_eq!(c["rejectedAtRestore"], false);
    assert_eq!(c["replayedSteps"], 4);
}

#[test]
fn scenario_checkpoint_compares_every_subsequent_seat_and_rejects_bad_codecs() {
    let g = Game::new("checkpoint-compare");
    for game in [
        "cards", "duel", "slayer", "ctf", "payload", "heroes", "royale",
    ] {
        if game != "cards" {
            g.run("host", &["init", game, "--example", game], true);
        }
        let direct = g.run("host", &["test", game], true);
        let ticks = direct["ticks"].as_u64().unwrap();
        for at in [0, ticks / 2, ticks - 1] {
            let out = g.run(
                "host",
                &["test", game, "--checkpoint-at", &at.to_string(), "--wire"],
                true,
            );
            assert_eq!(out["viewHash"], direct["viewHash"]);
            let seats = out["wire"]["participants"].as_u64().unwrap();
            assert_eq!(out["checkpoint"]["comparedViews"], seats * (ticks - at));
            assert!(out["checkpoint"]["bytes"].as_u64().unwrap() > 0);
        }
    }
    g.run("host", &["test", "cards", "--checkpoint-at", "2"], false);
    let script = g.root.join("cards/game.py");
    let rules = fs::read_to_string(&script).unwrap();
    // Forget the private bid. Uninterrupted play still passes every fixture.
    fs::write(
        &script,
        rules.replace(
            "hands bids last score round_id",
            "hands last score round_id",
        ),
    )
    .unwrap();
    g.run("host", &["test", "cards"], true);
    let bad = g.run("host", &["test", "cards", "--checkpoint-at", "1"], false);
    assert!(
        bad["message"]
            .as_str()
            .unwrap()
            .contains("checkpoint view mismatch")
    );
    g.run("host", &["setup"], true);
    g.run("host", &["publish", "cards", "--out", "broken"], false);
    assert!(!g.root.join("broken").exists());
    fs::write(
        &script,
        rules.replace(
            "struct.pack(\"<I\", len(data)) + data",
            "struct.pack(\"<I\", 1048577)",
        ),
    )
    .unwrap();
    let bad = g.run("host", &["test", "cards", "--checkpoint-at", "1"], false);
    assert!(bad["message"].as_str().unwrap().contains("1048576"));
}

#[test]
#[ignore = "real time TLS host recovery. Set ROBIO_RESTORE_TICKS for longer runs"]
fn paced_checkpoint_recovery_matches_full_history() {
    let mut g = Game::new("checkpoint-pace");
    let ticks = std::env::var("ROBIO_RESTORE_TICKS")
        .map_or(960, |v| v.parse::<u32>().unwrap().clamp(960, 108_000));
    let interval: u32 = if ticks < 1800 { 120 } else { 900 };
    // A normalized five-second lobby at 120 Hz needs 600 ticks. Recover
    // from the first checkpoint at least one second into gameplay.
    let checkpoint = 720_u32.div_ceil(interval) * interval;
    let fail_at = checkpoint + 72;
    g.run("host", &["init", "arena", "--example", "heroes"], true);
    let mut manifest = g.json("arena/robio.json");
    manifest["tickHz"] = json!(120);
    manifest["checkpoint"]["intervalTicks"] = json!(interval);
    fs::write(g.root.join("arena/robio.json"), manifest.to_string()).unwrap();
    // A native client exercises the high-rate simulation without a browser.
    fs::remove_file(g.root.join("arena/client.html")).unwrap();
    let script = g.root.join("arena/game.py");
    let rules=fs::read_to_string(&script).unwrap().replace("        assert seats == capacity",
        &format!("        assert seats == capacity\n        if tick == {fail_at} and not __import__('os').path.exists('fail-once'):\n            open('fail-once','w').close()\n            __import__('os')._exit(12)"));
    fs::write(script, rules).unwrap();
    let args = &[
        "host",
        "arena",
        "--state",
        "room",
        "--port",
        "0",
        "--worker-rss-mib",
        "256",
        "--worker-step-ms",
        "500",
        "--worker-processes",
        "1",
    ];
    g.start("host", args, true);
    let bundle = g.json(OP);
    let mut ws = checked(&g, &bundle, 0, 3, &[]);
    let hello = recv(&mut ws);
    let mut view = confirm(&mut ws, &hello)[9..].to_vec();
    let mut seq = 0u32;
    let mut ack = 0u32;
    let mut rounds = 0;
    loop {
        if seq - ack < 12 {
            seq += 1;
            let lobby = view[177] != 1;
            let mut input = vec![5];
            input.extend(seq.to_le_bytes());
            input.extend([
                if lobby { 0 } else { 145 },
                view[120],
                view[121],
                1,
                (rounds % 3) as u8,
                lobby.into(),
            ]);
            ws.send(Message::binary(input)).unwrap();
        }
        let data = recv(&mut ws);
        let tick = u32::from_le_bytes(data[1..5].try_into().unwrap());
        ack = u32::from_le_bytes(data[5..9].try_into().unwrap());
        match data[0] {
            3 => view.copy_from_slice(&data[9..]),
            4 => {
                let mut i = 9 + view.len().div_ceil(8);
                for (j, v) in view.iter_mut().enumerate() {
                    if data[9 + j / 8] & (1 << (j % 8)) != 0 {
                        *v = data[i];
                        i += 1;
                    }
                }
                assert_eq!(i, data.len());
            }
            9 => {
                for block in data[9..].chunks(3) {
                    view[u16::from_le_bytes([block[0], block[1]]) as usize] = block[2];
                }
            }
            _ => panic!("unexpected update"),
        }
        rounds = u16::from_le_bytes([view[179], view[180]]);
        if tick >= ticks {
            break;
        }
    }
    assert!(rounds > 0);
    drop(ws);
    let mut status = Value::Null;
    for _ in 0..50 {
        status = g.run("host", &["room", "status", "room"], true);
        if status["connected"] == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(status["connected"], 0);
    assert_eq!(status["workerRestarts"], 1);
    assert_eq!(
        status["journalUsage"]["gameCheckpoint"]["restoredFromTick"],
        checkpoint - 1
    );
    assert_eq!(status["journalUsage"]["gameCheckpoint"]["writeFailures"], 0);
    crash(&mut g);
    let log = g.root.join("room/match.rbj");
    let bytes = fs::read(&log).unwrap();
    let cache = g.root.join("room/game.robio-private.bin");
    let cache_bytes = cache.metadata().unwrap().len();
    for accelerated in [true, false] {
        if !accelerated {
            fs::remove_file(&cache).unwrap();
        }
        let began = std::time::Instant::now();
        let ready = g.start("host", args, true);
        let elapsed = began.elapsed();
        let usage = &ready["journalUsage"];
        let info = &usage["gameCheckpoint"];
        let steps = info["replayedSteps"].as_u64().unwrap();
        let end = ready["restoredTick"].as_u64().unwrap();
        assert_eq!(end, status["tick"]);
        if accelerated {
            assert!(steps > 0 && steps <= u64::from(interval));
        } else {
            assert_eq!(steps, end + 1);
        }
        eprintln!(
            "cached={accelerated} ticks={end} rounds={rounds} ack={ack} steps={steps} journalBytes={} cacheBytes={cache_bytes} readyMs={:.2} replayUs={} workerReplayUs={} saveUs={}",
            bytes.len(),
            elapsed.as_secs_f64() * 1000.,
            usage["lastReplayUs"],
            status["journalUsage"]["lastReplayUs"],
            status["journalUsage"]["gameCheckpoint"]["lastSaveUs"]
        );
        let restored = g.run("host", &["room", "status", "room"], true);
        assert_eq!(restored["seats"][0]["ack"], status["seats"][0]["ack"]);
        g.stop();
        assert_eq!(blake3::hash(&fs::read(&log).unwrap()), blake3::hash(&bytes));
    }
    let audit = g.run(
        "host",
        &["replay", "room/match.rbj", "--project", "arena"],
        true,
    );
    assert_eq!(audit["ticks"], status["tick"]);
    assert_eq!(audit["acks"][0], status["seats"][0]["ack"]);
}

#[test]
fn checkpoint_files_are_bounded_explicit_and_private() {
    let g = Game::new("checkpoint-boundaries");
    let original = g.json("cards/robio.json");
    let path = g.root.join("cards/robio.json");
    let mut m = original.clone();
    for config in [
        Value::Null,
        json!({}),
        json!({"intervalTicks":0,"files":["game.py"]}),
        json!({"intervalTicks":1000001,"files":["game.py"]}),
        json!({"intervalTicks":10,"files":[]}),
        json!({"intervalTicks":10,"files":["game.py","GAME.PY"]}),
        json!({"intervalTicks":10,"files":["../game.py"]}),
        json!({"intervalTicks":10,"files":["no.py"]}),
        json!({"intervalTicks":10,"files":["game.py"],"unknown":true}),
        json!({"intervalTicks":10,"files":(0..129).map(|i|format!("file{i}")).collect::<Vec<_>>()}),
    ] {
        m["checkpoint"] = config;
        fs::write(&path, m.to_string()).unwrap();
        g.run("host", &["check", "cards"], false);
    }
    let file = g.root.join("cards/rules.bin");
    std::os::unix::fs::symlink("game.py", &file).unwrap();
    m["checkpoint"] = json!({"intervalTicks":1,"files":["game.py","rules.bin"]});
    fs::write(&path, m.to_string()).unwrap();
    g.run("host", &["check", "cards"], false);
    fs::remove_file(&file).unwrap();
    fs::write(&file, "trusted data").unwrap();
    assert_eq!(
        g.run("host", &["doctor", "cards"], true)["project"]["checkpoint"],
        m["checkpoint"]
    );
    g.run("host", &["publish", "cards", "--dry-run"], false);
    g.run(
        "host",
        &["publish", "cards", "--dry-run", "--include", "rules.bin"],
        true,
    );
    fs::write(&path, original.to_string()).unwrap();
    fs::write(&file, b"RBGC\x01private").unwrap();
    g.run(
        "host",
        &["publish", "cards", "--dry-run", "--include", "rules.bin"],
        false,
    );
    fs::create_dir(g.root.join("cards/assets")).unwrap();
    fs::copy(&file, g.root.join("cards/assets/file.bin")).unwrap();
    m = original;
    m["assets"] = json!(["assets/file.bin"]);
    fs::write(&path, m.to_string()).unwrap();
    g.run("host", &["check", "cards"], false);
    m.as_object_mut().unwrap().remove("assets");
    m.as_object_mut().unwrap().remove("checkpoint");
    fs::write(path, m.to_string()).unwrap();
    g.run("host", &["test", "cards", "--checkpoint-at", "0"], false);
    g.run("host", &["test", "cards"], true);
}

#[test]
fn checkpoint_write_failure_preserves_log_and_pool_across_restarts() {
    let mut g = Game::new("checkpoint-pool");
    let args = [DURABLE, &["--pool"]].concat();
    g.start("host", &args, true);
    let path = g.root.join("room/game.robio-private.bin");
    fs::create_dir(&path).unwrap();
    let book = ["match", "room", "--players", "2", "--request-id", "paired"];
    let party = g.run("host", &book, true);
    let id = party["reservation"].as_str().unwrap();
    let mut bundle = g.json(OP);
    bundle["invites"] = json!([g.run(
        "host",
        &["invite", "room", "--seat", "0", "--reservation", id],
        true
    )]);
    let mut ws = checked(&g, &bundle, 0, 3, &[]);
    let hello = recv(&mut ws);
    confirm(&mut ws, &hello);
    for seq in 1..=4 {
        ws.send(Message::binary(vec![5, seq, 0, 0, 0, 1, 4]))
            .unwrap();
        assert_eq!(recv(&mut ws)[5], seq);
        if seq == 2 {
            let status = g.run("host", &["room", "status", "room"], true);
            assert_eq!(status["journalUsage"]["gameCheckpoint"]["writeFailures"], 1);
            fs::remove_dir(&path).unwrap();
        }
    }
    assert!(path.is_file());
    crash(&mut g);
    let ready = g.start("host", &args, true);
    assert_eq!(
        ready["journalUsage"]["gameCheckpoint"]["restoredFromTick"],
        3
    );
    let retry = g.run("host", &book, true);
    assert_eq!(retry["reservation"], id);
    assert_eq!(retry["seats"], party["seats"]);
    let status = g.run("host", &["room", "status", "room"], true);
    assert_eq!(status["matchRequests"], 1);
    assert_eq!(status["seats"][0]["ack"], 4);
}

fn check_code(g: &Game, user: &str, code: &str, ok: bool) -> Value {
    use std::io::Write;
    let mut child = g
        .command(user, &["join", "--check"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(code.as_bytes()).unwrap();
    input.write_all(b"\r\n").unwrap();
    drop(input);
    let out = child.wait_with_output().unwrap();
    if code.len() > 32 {
        assert!(!String::from_utf8_lossy(&out.stdout).contains(code));
        assert!(!String::from_utf8_lossy(&out.stderr).contains(code));
    }
    assert_eq!(out.status.success(), ok);
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["ok"], ok);
    assert!(
        data.get("roomKey").is_none()
            && data.get("joinCode").is_none()
            && data.get("client").is_none()
    );
    data
}

#[test]
fn seat_code_check_never_claims_rotates_or_overrides_revocation() {
    let mut g = Game::new("probe");
    let start = g.start("host", DURABLE, true);
    let bundle = g.json(OP);
    let invite = g.run("host", &["invite", "room", "--seat", "0", "--code"], true);
    let code = invite["joinCode"].as_str().unwrap();
    assert!(code.starts_with("robio1_") && code.len() <= 960);
    assert!(invite.get("roomKey").is_none() && invite.get("adminKey").is_none());
    let log = g.root.join("room/match.rbj");
    let before = fs::read(&log).unwrap();
    for _ in 0..3 {
        let report = check_code(&g, "guest", code, true);
        assert_eq!(report["contractId"], start["contractId"]);
        assert_eq!(report["seat"], 0);
        assert_eq!(report["joinable"], true);
        assert_eq!(report["certificateSha256"], start["certificateSha256"]);
    }
    check_code(&g, "guest", &code[..code.len() - 2], false);
    check_code(&g, "guest", &"x".repeat(1000), false);
    g.run(
        "host",
        &["invite", "room", "--out", "seat.robio-seat.json"],
        true,
    );
    let check = g.run("guest", &["join", "seat.robio-seat.json", "--check"], true);
    assert_eq!(check["claimed"], false);
    let status = g.run("host", &["room", "status", "room"], true);
    assert_eq!(status["connected"], 0);
    assert_eq!(status["tick"], 0);
    assert_eq!(status["journalUsage"]["accessRecords"], 0);
    assert_eq!(fs::read(&log).unwrap(), before);
    assert!(!g.root.join("guest").exists());
    let mut ws = checked(&g, &bundle, 0, 18, &[]);
    let hello = recv(&mut ws);
    confirm(&mut ws, &hello);
    let committed = fs::read(&log).unwrap();
    let failed = check_code(&g, "guest", code, false);
    assert!(
        failed["message"]
            .as_str()
            .unwrap()
            .contains("already claimed")
    );
    assert_eq!(fs::read(&log).unwrap(), committed);
    ws.send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4])).unwrap();
    assert_eq!(recv(&mut ws)[5], 1);
    crash(&mut g);
    g.start("host", DURABLE, true);
    check_code(&g, "guest", code, false);
    g.run("host", &["room", "revoke", "room", "--seat", "0"], true);
    check_code(&g, "guest", code, false);
    g.run("host", &["room", "reissue", "room", "--seat", "0"], true);
    check_code(&g, "guest", code, false);
    let new = g.run("host", &["invite", "room", "--code"], true);
    check_code(&g, "guest", new["joinCode"].as_str().unwrap(), true);
    fs::write(g.root.join("cards/notes.txt"), format!("private {code}")).unwrap();
    g.run(
        "host",
        &["publish", "cards", "--dry-run", "--include", "notes.txt"],
        false,
    );
}

#[test]
fn codes_respect_identity_expiration_and_party_release() {
    let mut g = Game::new("code-roster");
    g.run("alice", &["player", "--out", "members/1.pem"], true);
    g.run("bob", &["player"], true);
    g.start("host", &[DURABLE, &["--roster", "members"]].concat(), true);
    let seat = g.run("host", &["invite", "room", "--seat", "1", "--code"], true);
    let code = seat["joinCode"].as_str().unwrap();
    check_code(&g, "bob", code, false);
    check_code(&g, "alice", code, true);
    g.stop();
    g.start(
        "host",
        &[
            "host",
            "cards",
            "--pool",
            "--port",
            "0",
            "--state",
            "pool",
            "--invite-ttl-secs",
            "2",
        ],
        true,
    );
    let book = g.run("host", &["match", "pool", "--players", "2"], true);
    let id = book["reservation"].as_str().unwrap();
    let one = g.run(
        "host",
        &["invite", "pool", "--reservation", id, "--code"],
        true,
    );
    let code = one["joinCode"].as_str().unwrap();
    check_code(&g, "guest", code, true);
    let release = g.run(
        "host",
        &["room", "release", "pool", "--reservation", id],
        true,
    );
    assert_eq!(release["released"], json!([0, 1]));
    check_code(&g, "guest", code, false);
    let next = g.run("host", &["match", "pool", "--players", "1"], true);
    let seat = g.run(
        "host",
        &[
            "invite",
            "pool",
            "--reservation",
            next["reservation"].as_str().unwrap(),
            "--code",
        ],
        true,
    );
    std::thread::sleep(Duration::from_millis(2050));
    let failed = check_code(&g, "guest", seat["joinCode"].as_str().unwrap(), false);
    assert_eq!(failed["message"], "invitation expired");
}

fn relay_browser(ready: &Value, id: &Value, attempt: u8) -> WebSocket<TcpStream> {
    let (http, fragment) = ready["client"].as_str().unwrap().split_once("/#").unwrap();
    let addr = http.strip_prefix("http://").unwrap();
    let stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut ws = tungstenite::client(format!("ws://{addr}/play"), stream)
        .unwrap()
        .0;
    let mut frame = vec![11, 1];
    frame.extend(hex_bytes(&json!(fragment.split_once(':').unwrap().1)));
    frame.push(3);
    frame.extend(hex_bytes(id));
    frame.extend([attempt; 16]);
    ws.send(Message::binary(frame)).unwrap();
    ws
}

fn relay_baseline(ws: &mut WebSocket<TcpStream>, welcome: &[u8]) -> Vec<u8> {
    assert_eq!(&welcome[..4], &[2, 1, 0, 2]);
    ws.send(Message::binary([&[12], &welcome[5..21]].concat()))
        .unwrap();
    ws.read().unwrap().into_data().to_vec()
}

#[test]
fn relay_recovers_after_lost_welcome_double_crash_and_expiration() {
    let mut g = Game::new("relay-recovery");
    let args = [DURABLE, &["--invite-ttl-secs", "3"]].concat();
    let host = g.start("host", &args, true);
    let contract = &host["contractId"];
    let invite = g.run("host", &["invite", "room", "--code"], true);
    let code = invite["joinCode"].as_str().unwrap();
    g.run(
        "host",
        &["invite", "room", "--out", "me.robio-seat.json"],
        true,
    );
    let join = ["join", "me.robio-seat.json"];
    let first = g.start("guest", &join, true);
    assert_eq!(first["resuming"], false);
    assert_eq!(first["relayRecovery"], true);
    let mut ws = relay_browser(&first, contract, 16);
    let welcome = ws.read().unwrap().into_data();
    assert_eq!(&relay_baseline(&mut ws, &welcome)[15..], &[1, 4, 6]);
    ws.send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4])).unwrap();
    assert_eq!(ws.read().unwrap().into_data()[5], 1);
    let folder = fs::read_dir(g.root.join("guest/relays"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let path = folder.join("next.robio-private.bin");
    assert_eq!(
        fs::metadata(&folder).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let saved = fs::read(&path).unwrap();
    assert_eq!(saved.len(), 101);
    let key = hex_bytes(&g.json(OP)["invites"][0]["roomKey"]);
    for secret in [&welcome[5..21], &key, &[16; 16]] {
        assert!(!saved.windows(16).any(|w| w == secret));
    }
    let conflict = g.start("guest", &join, false);
    assert!(
        conflict["message"]
            .as_str()
            .unwrap()
            .contains("already has a relay")
    );
    g.processes.pop();
    g.run("guest", &["join", join[1], "--forget"], false);
    let log = g.root.join("room/match.rbj");
    let before = fs::read(&log).unwrap();
    let check = check_code(&g, "guest", code, true);
    assert_eq!(check["resuming"], true);
    assert_eq!(check["claimed"], true);
    check_code(&g, "stranger", code, false);
    g.run("guest", &["join", join[1], "--check", "--ephemeral"], false);
    assert_eq!(fs::read(&log).unwrap(), before);
    assert_eq!(fs::read(&path).unwrap(), saved);
    crash(&mut g);
    drop(ws);
    let ready = g.start("guest", &join, true);
    assert_eq!(ready["resuming"], true);
    let mut ws = relay_browser(&ready, contract, 17);
    let lost = ws.read().unwrap().into_data();
    assert_ne!(lost[5..21], welcome[5..21]);
    crash(&mut g);
    crash(&mut g);
    drop(ws);
    // Model a crash between the server committing the rotation and the
    // client persisting Welcome. Only the previous request is available.
    fs::write(&path, &saved).unwrap();
    std::thread::sleep(Duration::from_millis(3100));
    g.start("host", &args, true);
    assert_eq!(check_code(&g, "guest", code, true)["resuming"], true);
    let ready = g.start("guest", &join, true);
    let mut ws = relay_browser(&ready, contract, 18);
    let recovered = ws.read().unwrap().into_data();
    assert_eq!(lost, recovered);
    let view = relay_baseline(&mut ws, &recovered);
    assert_eq!(view[5], 1);
    let info = g.run("host", &["room", "status", "room"], true);
    assert_eq!(info["seats"][0]["recoveredWelcomes"], 1);
    assert_eq!(info["journalUsage"]["accessRecords"], 4);
    crash(&mut g);
    let current = fs::read(&path).unwrap();
    assert_ne!(current, saved);
    // A valid but stale request is rejected after confirmation.
    fs::write(&path, &saved).unwrap();
    check_code(&g, "guest", code, false);
    fs::write(&path, &current).unwrap();
    assert_eq!(check_code(&g, "guest", code, true)["claimed"], true);
    g.run("host", &["room", "revoke", "room", "--seat", "0"], true);
    check_code(&g, "guest", code, false);
    g.start("guest", &join, false);
    assert_eq!(
        g.run("guest", &["join", join[1], "--forget"], true)["forgotten"],
        true
    );
    assert!(!path.exists());
    assert_eq!(
        g.run("guest", &["join", join[1], "--forget"], true)["forgotten"],
        false
    );
}

#[test]
fn relay_storage_fails_closed_and_ephemeral_never_writes_a_record() {
    use std::os::unix::fs::symlink;
    let mut g = Game::new("relay-storage");
    let host = g.start("host", DURABLE, true);
    let file = "seat.robio-seat.json";
    g.run("host", &["invite", "room", "--out", file], true);
    let relay = g.start("guest", &["join", file], true);
    let mut ws = relay_browser(&relay, &host["contractId"], 8);
    let welcome = ws.read().unwrap().into_data();
    // Kill the relay after receiving the new ticket but before Confirm.
    crash(&mut g);
    let dir = fs::read_dir(g.root.join("guest/relays"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let path = dir.join("next.robio-private.bin");
    let mut bytes = fs::read(&path).unwrap();
    fs::copy(&path, g.root.join("cards/hidden.bin")).unwrap();
    g.run(
        "host",
        &["publish", "cards", "--dry-run", "--include", "hidden.bin"],
        false,
    );
    let check = ["join", file, "--check"];
    for index in [0, 5, 19, 100] {
        bytes[index] ^= 1;
        fs::write(&path, &bytes).unwrap();
        g.run("guest", &check, false);
        bytes[index] ^= 1;
    }
    fs::write(&path, &bytes).unwrap();
    let other = dir.join("other");
    fs::rename(&path, &other).unwrap();
    symlink(&other, &path).unwrap();
    g.run("guest", &check, false);
    g.run("guest", &["join", file, "--forget"], false);
    fs::remove_file(&path).unwrap();
    fs::hard_link(&other, &path).unwrap();
    g.run("guest", &check, false);
    fs::remove_file(&other).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    g.run("guest", &check, false);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let ready = g.start("guest", &["join", file], true);
    let mut ws = relay_browser(&ready, &host["contractId"], 9);
    let resumed = ws.read().unwrap().into_data();
    assert_ne!(welcome[5..21], resumed[5..21]);
    assert_eq!(&relay_baseline(&mut ws, &resumed)[15..], &[1, 4, 6]);
    crash(&mut g);
    g.run("host", &["room", "reissue", "room", "--seat", "0"], true);
    g.run(
        "host",
        &["invite", "room", "--out", "fresh.robio-seat.json"],
        true,
    );
    let fresh = g.start(
        "anonymous",
        &["join", "fresh.robio-seat.json", "--ephemeral"],
        true,
    );
    assert_eq!(fresh["relayRecovery"], false);
    let mut ws = relay_browser(&fresh, &host["contractId"], 10);
    let welcome = ws.read().unwrap().into_data();
    assert_eq!(&relay_baseline(&mut ws, &welcome)[15..], &[1, 4, 6]);
    assert!(!g.root.join("anonymous").exists());
}

#[test]
fn recovery_probes_require_checked_credentials_and_cannot_rotate_tickets() {
    let mut g = Game::new("recovery-probe-auth");
    let host = g.start("host", DURABLE, true);
    let bundle = g.json(OP);
    let mut active = checked(&g, &bundle, 0, 55, &[]);
    let hello = recv(&mut active);
    confirm(&mut active, &hello);
    let log = g.root.join("room/match.rbj");
    let before = fs::read(&log).unwrap();
    let mut query = vec![14, 1];
    query.extend(hex_bytes(&bundle["invites"][0]["roomKey"]));
    query.push(3);
    query.extend(hex_bytes(&host["contractId"]));
    query.extend([42; 16]);
    query.push(0);
    query.extend(&hello[5..21]);
    let probe = |frame: Vec<u8>| {
        let mut socket = g.tls(None, &bundle).unwrap();
        socket.send(Message::binary(frame)).unwrap();
        match socket.read() {
            Ok(Message::Binary(data)) => Some(data.to_vec()),
            _ => None,
        }
    };
    for len in [1, 2, 18, 19, 35, 50, 51, 52, 67, 69] {
        let mut short = query.clone();
        short.resize(len, 0);
        assert!(probe(short).is_none());
    }
    for index in [2, 18, 51, 52, 67] {
        let mut wrong = query.clone();
        wrong[index] ^= if index == 18 { 2 } else { 1 };
        assert!(probe(wrong).is_none());
    }
    let mut empty = query.clone();
    empty[35..51].fill(0);
    assert!(probe(empty).is_none());
    let mut incompatible = query.clone();
    incompatible[19] ^= 1;
    assert_eq!(probe(incompatible), Some(vec![10]));
    let mut expected = vec![13, 1, 0, 1];
    expected.extend(hex_bytes(&host["contractId"]));
    for _ in 0..3 {
        assert_eq!(probe(query.clone()).unwrap(), expected);
    }
    assert_eq!(fs::read(&log).unwrap(), before);
    active
        .send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4]))
        .unwrap();
    assert_eq!(recv(&mut active)[5], 1);
    // A probe never consumes the ticket. A real resume must rotate it.
    let mut real = checked(&g, &bundle, 0, 42, &hello[5..21]);
    let rotated = recv(&mut real);
    assert_ne!(rotated[5..21], hello[5..21]);
    assert_eq!(confirm(&mut real, &rotated)[5], 1);
    assert!(probe(query).is_none());
}

#[test]
fn host_play_survives_expiration_and_crashes_without_reassigning_a_claim() {
    let mut g = Game::new("host-play");
    let args = [DURABLE, &["--play", "--invite-ttl-secs", "3"]].concat();
    let ready = g.start("host", &args, true);
    assert_eq!(ready["seat"], 0);
    assert_eq!(ready["resuming"], false);
    assert_eq!(ready["relayRecovery"], true);
    assert_eq!(
        ready["inviteNext"],
        json!([
            "robio",
            "invite",
            ready["invitesFile"],
            "--seat",
            "1",
            "--code",
            "--json"
        ])
    );
    let bundle = g.json(OP);
    for key in [
        &bundle["adminKey"],
        &bundle["invites"][0]["roomKey"],
        &bundle["invites"][1]["roomKey"],
    ] {
        assert!(!ready.to_string().contains(key.as_str().unwrap()));
    }
    let status = g.run("host", &["room", "status", "room"], true);
    assert_eq!(status["connected"], 0);
    assert_eq!(status["seats"][0]["claimed"], false);
    let id = &ready["contractId"];
    let mut local = relay_browser(&ready, id, 21);
    let first = local.read().unwrap().into_data();
    assert_eq!(&relay_baseline(&mut local, &first)[15..], &[1, 4, 6]);
    local
        .send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4]))
        .unwrap();
    let bid = local.read().unwrap().into_data();
    assert_eq!(bid[5], 1);
    let mut other = checked(&g, &bundle, 1, 22, &[]);
    let hello = recv(&mut other);
    let hand = confirm(&mut other, &hello);
    assert_eq!(&hand[9..], &[1, 0, 0, 0, 0, 0, 2, 3, 5]);
    crash(&mut g);
    drop((local, other));
    let unchanged = fs::read(g.root.join("room/match.rbj")).unwrap();
    let wrong = g.start("other", &args, false);
    assert!(wrong["message"].as_str().unwrap().contains("cannot resume"));
    assert!(!g.root.join("other").exists());
    assert_eq!(fs::read(g.root.join("room/match.rbj")).unwrap(), unchanged);
    std::thread::sleep(Duration::from_millis(3100));
    let reopened = g.start("host", &args, true);
    assert_eq!(reopened["resuming"], true);
    assert!(reopened["inviteNext"].is_null());
    assert_ne!(reopened["client"], ready["client"]);
    let mut local = relay_browser(&reopened, id, 23);
    let second = local.read().unwrap().into_data();
    assert_ne!(first[5..21], second[5..21]);
    let restored = relay_baseline(&mut local, &second);
    assert_eq!(restored[5], 1);
    assert_eq!(&restored[9..], &[1, 0, 0, 0, 0, 4, 1, 6]);
    g.run("host", &["room", "revoke", "room", "--seat", "0"], true);
    assert!(local.read().is_err());
    g.stop();
    let revoked = g.start("host", &args, false);
    assert!(revoked["message"].as_str().unwrap().contains("revoked"));
    g.start("host", DURABLE, true);
    assert_eq!(
        g.run("host", &["room", "status", "room"], true)["seats"][0]["revoked"],
        true
    );
}

#[test]
fn host_play_respects_roster_and_allows_a_nonzero_seat() {
    let mut g = Game::new("play-roster");
    g.run("bob", &["player", "--out", "members/1.pem"], true);
    g.run("alice", &["player", "--out", "members/0.pem"], true);
    let args = [
        "host",
        "cards",
        "--port",
        "0",
        "--play",
        "--seat",
        "1",
        "--roster",
        "members",
        "--invites",
        "op.json",
    ];
    let wrong = g.start("alice", &args, false);
    assert!(
        wrong["message"]
            .as_str()
            .unwrap()
            .contains("different player")
    );
    assert!(!g.root.join("op.json").exists());
    let ready = g.start("bob", &args, true);
    assert_eq!(ready["seat"], 1);
    assert_eq!(ready["inviteSeat"], 0);
    assert_eq!(ready["relayRecovery"], false);
    let mut local = relay_browser(&ready, &ready["contractId"], 1);
    let welcome = local.read().unwrap().into_data();
    assert_eq!(&welcome[..4], &[2, 1, 1, 2]);
    local
        .send(Message::binary([&[12], &welcome[5..21]].concat()))
        .unwrap();
    assert_eq!(&local.read().unwrap().into_data()[15..], &[2, 3, 5]);
    assert!(!g.root.join("bob/relays").exists());
    let status = g.run("bob", &["room", "status", "op.json"], true);
    assert_eq!(status["seats"][1]["connected"], true);
    assert_eq!(status["seats"][0]["claimed"], false);
}

#[test]
fn host_play_invalid_combinations_fail_before_running_the_game() {
    let g = Game::new("play-invalid");
    for flags in [
        &["--play", "--pool"][..],
        &["--play", "--cert", "c", "--key", "k"],
        &["--seat", "1"],
    ] {
        let out = g
            .command("host", &[&["host", "cards"][..], flags].concat())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
    }
    let invalid = g.run(
        "host",
        &[DURABLE, &["--play", "--seat", "2"]].concat(),
        false,
    );
    assert!(
        invalid["message"]
            .as_str()
            .unwrap()
            .contains("outside room")
    );
    fs::remove_file(g.root.join("cards/client.html")).unwrap();
    let native = g.run("host", &[DURABLE, &["--play"]].concat(), false);
    assert!(native["message"].as_str().unwrap().contains("client.html"));
    assert!(!g.root.join("room").exists());
}

const SAVE: &[&str] = &["backup", "room", "--project", "cards", "--out", "safe.rbb"];
const BACKUP_KEY: &str = "host/backup-key.robio-private.bin";

#[test]
fn private_backup_recovers_a_hidden_bid_on_a_fresh_profile_without_restoring_operator_access() {
    let mut g = Game::new("backup-fresh");
    let ready = g.start("host", DURABLE, true);
    let origin = g.json(OP);
    let lock = g.run("host", SAVE, false);
    assert!(lock["message"].as_str().unwrap().contains("in use"));
    assert!(!g.root.join(BACKUP_KEY).exists());
    assert!(!g.root.join("safe.rbb").exists());
    let mut joined = checked(&g, &origin, 0, 17, &[]);
    let welcome = recv(&mut joined);
    confirm(&mut joined, &welcome);
    joined
        .send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4]))
        .unwrap();
    assert_eq!(recv(&mut joined)[5], 1);
    g.run("host", &["room", "revoke", "room", "--seat", "1"], true);
    crash(&mut g);
    drop(joined);
    // A user's own unrelated file, old socket and optional cache have no
    // place in a recovery image. The match must replay from the beginning.
    fs::write(g.root.join("room/notes.txt"), "private").unwrap();
    fs::write(g.root.join("room/game.robio-private.bin"), "unused").unwrap();
    let saved = g.run("host", SAVE, true);
    assert_eq!(saved["replay"]["accessRecords"], 3);
    assert_eq!(saved["replay"]["ticks"], 1);
    assert_eq!(saved["uploaded"], false);
    assert!(saved["releaseId"].is_null());
    for path in [BACKUP_KEY, "safe.rbb"] {
        assert_eq!(
            fs::metadata(g.root.join(path))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let bytes = fs::read(g.root.join("safe.rbb")).unwrap();
    let key = fs::read(g.root.join(BACKUP_KEY)).unwrap();
    let invite = hex_bytes(&origin["invites"][0]["roomKey"]);
    for secret in [
        &key[5..],
        &welcome[5..21],
        &invite,
        b"private_der",
        b"certificate",
        b"roomKey",
    ] {
        assert!(!bytes.windows(secret.len()).any(|w| w == secret));
    }
    let id = saved["backupId"].as_str().unwrap();
    assert_eq!(id, blake3::hash(&bytes).to_hex().as_str());
    let next = saved["restoreNext"].as_array().unwrap();
    assert_eq!(next[0], "robio");
    assert_eq!(next.last().unwrap(), "--json");
    let suggested: Vec<_> = next[1..next.len() - 1]
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    let copy = g.run("host", &suggested, true);
    assert_eq!(copy["directory"], "safe.rbb.restored");
    assert_eq!(copy["replay"], saved["replay"]);
    let args = [
        "restore",
        "safe.rbb",
        "--backup-id",
        id,
        "--project",
        "cards",
        "--out",
        "restored",
    ];
    g.run("fresh", &args, false);
    assert!(!g.root.join("fresh").exists());
    let recovery = [&args[..], &["--key-file", BACKUP_KEY]].concat();
    let restored = g.run("fresh", &recovery, true);
    assert_eq!(restored["replay"], saved["replay"]);
    assert_eq!(restored["started"], false);
    assert_eq!(fs::read_dir(g.root.join("restored")).unwrap().count(), 3);
    for name in [
        "host.robio-private.json",
        "access.robio-private.json",
        "match.rbj",
    ] {
        let path = g.root.join("restored").join(name);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::read(path).unwrap(),
            fs::read(g.root.join("room").join(name)).unwrap()
        );
    }
    g.run("host", SAVE, false);
    g.run("fresh", &recovery, false);
    assert_eq!(fs::read(g.root.join("safe.rbb")).unwrap(), bytes);
    let host = g.start(
        "fresh",
        &["host", "cards", "--port", "0", "--state", "restored"],
        true,
    );
    assert_eq!(host["certificateSha256"], ready["certificateSha256"]);
    assert_eq!(host["url"], ready["url"]);
    let current = g.json("restored/room.robio-invites.json");
    assert_ne!(current["adminKey"], origin["adminKey"]);
    assert!(checked(&g, &origin, 1, 12, &[]).read().is_err());
    let mut resumed = checked(&g, &origin, 0, 28, &welcome[5..21]);
    let rotated = recv(&mut resumed);
    assert_ne!(rotated[5..21], welcome[5..21]);
    let hand = confirm(&mut resumed, &rotated);
    assert_eq!(hand[5], 1);
    assert_eq!(&hand[9..], &[1, 0, 0, 0, 0, 4, 1, 6]);
    let status = g.run("fresh", &["room", "status", "restored"], true);
    assert_eq!(status["seats"][1]["revoked"], true);
}

#[test]
fn backup_refuses_stale_or_changed_files_before_running_restore_code() {
    let mut g = Game::new("backup-invalid");
    g.start("host", DURABLE, true);
    g.stop();
    let first = g.run("host", SAVE, true);
    let first_id = first["backupId"].as_str().unwrap();
    g.start("host", DURABLE, true);
    g.run("host", &["room", "revoke", "room", "--seat", "0"], true);
    g.stop();
    let save2 = ["backup", "room", "--project", "cards", "--out", "next.rbb"];
    let last = g.run("host", &save2, true);
    assert_ne!(last["backupId"], first["backupId"]);
    let id = last["backupId"].as_str().unwrap();
    let restore = |name: &str, pin: &str| {
        g.run(
            "host",
            &[
                "restore",
                name,
                "--backup-id",
                pin,
                "--project",
                "cards",
                "--out",
                "restored",
            ],
            false,
        )
    };
    let game = g.root.join("cards/game.py");
    let rules = fs::read(&game).unwrap();
    fs::write(&game, "open('touched','w')").unwrap();
    assert!(
        restore("safe.rbb", id)["message"]
            .as_str()
            .unwrap()
            .contains("ID mismatch")
    );
    let path = g.root.join("next.rbb");
    let orig = fs::read(&path).unwrap();
    for pos in [
        0,
        7,
        40,
        64,
        65,
        orig.len() / 2,
        orig.len() - 1,
        orig.len(),
        orig.len() + 1,
    ] {
        let mut edit = orig.clone();
        if pos == orig.len() {
            edit.pop();
        } else if pos > orig.len() {
            edit.push(0);
        } else {
            edit[pos] ^= 1;
        }
        fs::write(&path, &edit).unwrap();
        // Even recomputing the outer hash cannot authorize altered bytes.
        restore("next.rbb", blake3::hash(&edit).to_hex().as_str());
        assert!(!g.root.join("restored").exists());
    }
    fs::write(&path, &orig).unwrap();
    let key = g.root.join(BACKUP_KEY);
    let mut changed = fs::read(&key).unwrap();
    changed[6] ^= 1;
    fs::write(&key, &changed).unwrap();
    assert!(
        restore("safe.rbb", first_id)["message"]
            .as_str()
            .unwrap()
            .contains("authentication")
    );
    changed[6] ^= 1;
    fs::write(&key, &changed).unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
    restore("next.rbb", id);
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&path, g.root.join("link.rbb")).unwrap();
    restore("link.rbb", id);
    assert!(!g.root.join("cards/touched").exists());
    assert!(!g.root.join("restored").exists());
    fs::write(&game, rules).unwrap();
    for source in [&key, &path] {
        fs::copy(source, g.root.join("cards/masquerade.bin")).unwrap();
        g.run(
            "host",
            &[
                "publish",
                "cards",
                "--include",
                "masquerade.bin",
                "--out",
                "export",
            ],
            false,
        );
        assert!(!g.root.join("export").exists());
    }
    let out = g.root.join("room/access.robio-private.json");
    let before = fs::read(&out).unwrap();
    fs::write(&out, b"[]").unwrap();
    g.run(
        "host",
        &[
            "backup",
            "room",
            "--project",
            "cards",
            "--out",
            "damaged.rbb",
        ],
        false,
    );
    assert_eq!(fs::read(&out).unwrap(), b"[]");
    assert!(!g.root.join("damaged.rbb").exists());
    fs::write(&out, before).unwrap();
    assert!(fs::read_dir(&g.root).unwrap().all(|v| {
        !v.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".robio-build-")
    }));
}

#[test]
fn backup_preserves_signed_pool_retries_and_pins_the_build() {
    let mut g = Game::new("backup-pool");
    let receipt = g.run("host", &["publish", "cards", "--out", "dist"], true);
    let args = [
        "host", "dist", "--port", "0", "--pool", "--teams", "2", "--state", "room",
    ];
    g.start("host", &args, true);
    let before = g.run(
        "host",
        &["match", "room", "--players", "1", "--request-id", "party-a"],
        true,
    );
    let reservation = before["reservation"].as_str().unwrap();
    let code = g.run(
        "host",
        &["invite", "room", "--reservation", reservation, "--code"],
        true,
    );
    g.stop();
    let receipt2 = g.run(
        "host",
        &["backup", "room", "--project", "dist", "--out", "pool.rbb"],
        true,
    );
    assert_eq!(receipt2["releaseId"], receipt["releaseId"]);
    assert_eq!(receipt2["replay"]["partyRecords"], 1);
    let id = receipt2["backupId"].as_str().unwrap();
    let restore = [
        "restore",
        "pool.rbb",
        "--backup-id",
        id,
        "--out",
        "copy",
        "--project",
    ];
    g.run("host", &[&restore[..], &["cards"]].concat(), false);
    fs::write(g.root.join("cards/map.bin"), "map").unwrap();
    g.run(
        "host",
        &["publish", "cards", "--include", "map.bin", "--out", "other"],
        true,
    );
    g.run("host", &[&restore[..], &["other"]].concat(), false);
    g.run("host", &[&restore[..], &["dist"]].concat(), true);
    let mut restart = args;
    restart[8] = "copy";
    g.start("host", &restart, true);
    let after = g.run(
        "host",
        &["match", "copy", "--players", "1", "--request-id", "party-a"],
        true,
    );
    assert_eq!(after["reservation"], before["reservation"]);
    assert_eq!(after["seats"], before["seats"]);
    check_code(&g, "player", code["joinCode"].as_str().unwrap(), true);
}

#[test]
fn forwarded_room_keeps_the_host_local_and_pins_the_player_endpoint() {
    let mut g = Game::new("forwarded");
    // This documentation address has no forward. No external socket is needed:
    // the local relay dials the bound listener, and guest checks fail before I/O.
    let endpoint = "192.0.2.12:9443";
    let args = [DURABLE, &["--play", "--advertise", endpoint]].concat();
    let ready = g.start("host", &args, true);
    assert_eq!(ready["url"], format!("wss://{endpoint}/play"));
    assert_eq!(ready["expectedHost"], endpoint);
    let info = g.run("host", &["room", "status", "room"], true);
    for key in ["url", "listenAddress", "forwarded", "expectedHost"] {
        assert_eq!(info[key], ready[key], "{key}");
    }
    assert!(
        ready["listenAddress"]
            .as_str()
            .unwrap()
            .starts_with("127.0.0.1:")
    );
    assert_eq!(ready["forwarded"], true);
    let invite = g.run("host", &["invite", "room", "--seat", "1", "--code"], true);
    assert_eq!(
        invite["next"],
        json!(["robio", "join", "--expect-host", endpoint])
    );
    assert_eq!(invite["expectedHost"], endpoint);
    let refused = check_code(&g, "alice", invite["joinCode"].as_str().unwrap(), false);
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("--expect-host")
    );
    let file = g.run(
        "host",
        &["invite", "room", "--out", "seat.json", "--seat", "1"],
        true,
    );
    assert_eq!(
        file["next"],
        json!(["robio", "join", "seat.json", "--expect-host", endpoint])
    );
    for wrong in ["192.0.2.12:9444", "192.0.2.14:9443", "127.0.0.1:9443"] {
        let denied = g.run(
            "alice",
            &["join", "seat.json", "--check", "--expect-host", wrong],
            false,
        );
        assert!(
            denied["message"]
                .as_str()
                .unwrap()
                .contains("does not match")
        );
    }
    assert!(!g.root.join("alice").exists());
    let mut player = relay_browser(&ready, &ready["contractId"], 21);
    let first = player.read().unwrap().into_data();
    assert_eq!(&relay_baseline(&mut player, &first)[15..], &[1, 4, 6]);
    drop(player);
    g.stop();
    let wrong = [DURABLE, &["--advertise", "192.0.2.12:9445"]].concat();
    let error = g.start("host", &wrong, false);
    assert!(error["message"].as_str().unwrap().contains("original TLS"));
    let saved = g.run("host", SAVE, true);
    let restored = g.run(
        "host",
        &[
            "restore",
            "safe.rbb",
            "--project",
            "cards",
            "--backup-id",
            saved["backupId"].as_str().unwrap(),
            "--out",
            "new",
        ],
        true,
    );
    assert_eq!(restored["authority"], endpoint);
    let reopened = g.start(
        "host",
        &[
            "host",
            "cards",
            "--state",
            "new",
            "--port",
            "0",
            "--play",
            "--advertise",
            endpoint,
        ],
        true,
    );
    assert_eq!(reopened["listenAddress"], ready["listenAddress"]);
    assert_eq!(reopened["certificateSha256"], ready["certificateSha256"]);
    assert_eq!(reopened["resuming"], true);
    let mut player = relay_browser(&reopened, &ready["contractId"], 22);
    let second = player.read().unwrap().into_data();
    assert_ne!(&second[5..21], &first[5..21]);
    assert_eq!(&relay_baseline(&mut player, &second)[15..], &[1, 4, 6]);
}

#[test]
fn external_party_files_retain_the_expected_address_and_final_path() {
    let mut g = Game::new("forward-party");
    let endpoint = "[2001:db8::1]:443";
    let args = [DURABLE, &["--pool", "--advertise", endpoint]].concat();
    let ready = g.start("host", &args, true);
    assert_eq!(ready["url"], "wss://[2001:db8::1]/play");
    let booking = g.run(
        "host",
        &["match", "room", "--players", "2", "--out", "seats"],
        true,
    );
    for file in booking["files"].as_array().unwrap() {
        let path = file["file"].as_str().unwrap();
        assert_eq!(
            file["next"],
            json!(["robio", "join", path, "--expect-host", endpoint])
        );
        assert_eq!(file["expectedHost"], endpoint);
        assert_eq!(g.json(path)["url"], ready["url"]);
    }
}

#[test]
fn invalid_forwarding_configuration_never_starts_a_room() {
    let mut g = Game::new("forward-rejected");
    for addr in [
        "127.0.0.1:0",
        "0.0.0.0:1234",
        "224.0.0.2:1234",
        "169.254.1.5:9443",
        "[::ffff:10.1.2.3]:8080",
        "[::]:8443",
        "[ff02::1]:8443",
    ] {
        let bad = [DURABLE, &["--advertise", addr]].concat();
        let report = g.start("host", &bad, false);
        assert!(report["message"].as_str().unwrap().contains("unicast"));
        assert!(!g.root.join("room").exists());
    }
    for invalid in [
        &["--advertise-port", "0"][..],
        &["--advertise", "127.0.0.1:8443", "--advertise-port", "9443"],
        &["--advertise", "host.test:443"],
    ] {
        let args = [DURABLE, invalid].concat();
        let result = g.command("host", &args).output().unwrap();
        assert_eq!(result.status.code(), Some(2));
        assert!(!g.root.join("room").exists());
    }
}

#[test]
fn guest_rejects_an_unexpected_local_address_before_admission() {
    let mut g = Game::new("expect-host");
    let ready = g.start("host", DURABLE, true);
    let actual = ready["listenAddress"].as_str().unwrap();
    assert!(ready["expectedHost"].is_null());
    assert_eq!(ready["forwarded"], false);
    let file = g.run("host", &["invite", "room", "--out", "local.json"], true);
    assert_eq!(file["next"], json!(["robio", "join", "local.json"]));
    let denied = g.run(
        "guest",
        &[
            "join",
            "local.json",
            "--expect-host",
            "127.0.0.1:1",
            "--check",
        ],
        false,
    );
    assert!(
        denied["message"]
            .as_str()
            .unwrap()
            .contains("does not match")
    );
    let checked = g.run(
        "guest",
        &["join", "local.json", "--expect-host", actual, "--check"],
        true,
    );
    assert_eq!(checked["host"], actual);
    assert_eq!(checked["claimed"], false);
}

fn pem_pair(name: &str) -> (String, String) {
    let cert = rcgen::generate_simple_self_signed(vec![name.into()]).unwrap();
    (cert.cert.pem(), cert.signing_key.serialize_pem())
}
fn install_pair(g: &Game, cert: &str, key: &str) {
    fs::write(g.root.join("tls.pem"), cert).unwrap();
    let path = g.root.join("tls.key");
    fs::write(&path, key).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}
const TLS_ARGS: &[&str] = &["--cert", "tls.pem", "--key", "tls.key"];
const RELOAD: &[&str] = &["room", "reload-tls", "room"];

#[test]
fn tls_reload_preserves_live_connections_and_roster_and_requires_current_keys() {
    let mut g = Game::new("live-tls");
    g.run("alice", &["player", "--out", "members/0.pem"], true);
    g.run("other", &["player"], true);
    let args = [DURABLE, TLS_ARGS, &["--roster", "members"]].concat();
    let (first, key) = pem_pair("127.0.0.1");
    install_pair(&g, &first, &key);
    let ready = g.start("host", &args, true);
    let mut bundle = g.json(OP);
    bundle["developmentCertificatePem"] = json!(first);
    let room_key = &bundle["invites"][0]["roomKey"];
    let mut ws = g.connect("alice", &bundle, room_key, &[]);
    let welcome = recv(&mut ws);
    let ticket = [&welcome[2..3], &welcome[5..21]].concat();
    recv(&mut ws);
    let journal = g.root.join("room/match.rbj");
    let before = fs::read(&journal).unwrap();
    let (next, new_key) = pem_pair("127.0.0.1");
    let (wrong, wrong_key) = pem_pair("wrong.example");
    for (cert, private) in [
        (&next, &key),
        (&wrong, &wrong_key),
        (&format!("{next}{next}"), &new_key),
    ] {
        install_pair(&g, cert, private);
        g.run("host", RELOAD, false);
    }
    install_pair(&g, &next, &new_key);
    fs::set_permissions(g.root.join("tls.key"), fs::Permissions::from_mode(0o644)).unwrap();
    g.run("host", RELOAD, false);
    assert_eq!(g.json(OP)["certificateSha256"], ready["certificateSha256"]);
    assert_eq!(fs::read(&journal).unwrap(), before);
    assert!(g.tls(Some("alice"), &bundle).is_some());
    install_pair(&g, &next, &new_key);
    let renewed = g.run("host", RELOAD, true);
    assert_eq!(renewed["previousSha256"], ready["certificateSha256"]);
    assert_ne!(renewed["certificateSha256"], ready["certificateSha256"]);
    assert_eq!(renewed["tlsRenewed"], true);
    let changed = fs::read(&journal).unwrap();
    assert_eq!(changed.len(), before.len() + 94);
    assert_eq!(g.run("host", RELOAD, true)["tlsRenewed"], false);
    assert_eq!(fs::read(&journal).unwrap(), changed);
    // The original authenticated connection can still commit a private bid.
    ws.send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4])).unwrap();
    assert_eq!(recv(&mut ws)[5], 1);
    assert!(g.tls(Some("alice"), &bundle).is_none());
    let mut updated = g.json(OP);
    assert_eq!(updated["stateId"], bundle["stateId"]);
    assert_eq!(updated["invites"], bundle["invites"]);
    let status = g.run("host", &["room", "status", "room"], true);
    assert_eq!(status["tlsReloadable"], true);
    for info in [
        &status,
        &updated,
        &g.run("host", &["invite", "room", "--seat", "0"], true),
    ] {
        assert_eq!(info["certificateSha256"], renewed["certificateSha256"]);
    }
    updated["developmentCertificatePem"] = json!(next);
    assert!(g.tls(None, &updated).is_none());
    assert!(g.tls(Some("other"), &updated).is_none());
    g.stop();
    let restored = g.start("host", &args, true);
    assert_eq!(restored["certificateSha256"], renewed["certificateSha256"]);
    let mut alice = g.connect("alice", &updated, room_key, &ticket);
    assert_eq!(recv(&mut alice)[2], 0);
    assert_eq!(recv(&mut alice)[5], 1);
    g.stop();
    let report = g.run(
        "host",
        &["replay", "room/match.rbj", "--project", "cards"],
        true,
    );
    assert_eq!(report["accessRecords"], 3);
    // Even a complete old prefix and the matching old certificate fail closed.
    fs::write(&journal, before).unwrap();
    install_pair(&g, &first, &key);
    g.start("host", &args, false);
}

#[test]
fn tls_renewal_is_explicit_on_restart_and_bound_to_the_room_and_encrypted_backup() {
    let mut g = Game::new("stopped-tls");
    let args = [DURABLE, TLS_ARGS, &["--drop-in"]].concat();
    let (first, key) = pem_pair("127.0.0.1");
    install_pair(&g, &first, &key);
    let original = g.start("host", &args, true);
    let pin = original["certificateSha256"].as_str().unwrap();
    let old = g.run("host", &["invite", "room", "--drop-in"], true);
    g.stop();
    let journal = g.root.join("room/match.rbj");
    let before = fs::read(&journal).unwrap();
    let (next, new_key) = pem_pair("127.0.0.1");
    install_pair(&g, &next, &new_key);
    let refusal = g.start("host", &args, false);
    assert!(
        refusal["message"]
            .as_str()
            .unwrap()
            .contains(&format!("--renew-tls-from {pin}"))
    );
    g.start(
        "host",
        &[args.as_slice(), &["--renew-tls-from", "invalid"]].concat(),
        false,
    );
    g.start(
        "host",
        &[
            args.as_slice(),
            &["--renew-tls-from", pin, "--advertise-port", "443"],
        ]
        .concat(),
        false,
    );
    assert_eq!(fs::read(&journal).unwrap(), before);
    let accepted = g.start(
        "host",
        &[args.as_slice(), &["--renew-tls-from", pin]].concat(),
        true,
    );
    assert_eq!(accepted["tlsRenewed"], true);
    assert_eq!(
        g.run("host", &["invite", "room", "--drop-in"], true)["client"],
        old["client"]
    );
    g.stop();
    let archive = g.run(
        "host",
        &["backup", "room", "--project", "cards", "--out", "save.rbb"],
        true,
    );
    g.run(
        "host",
        &[
            "restore",
            "save.rbb",
            "--project",
            "cards",
            "--out",
            "copy",
            "--backup-id",
            archive["backupId"].as_str().unwrap(),
        ],
        true,
    );
    assert_eq!(
        archive["replay"]["certificateSha256"],
        accepted["certificateSha256"]
    );
    let copy = [
        &[
            "host",
            "cards",
            "--state",
            "copy",
            "--port",
            "0",
            "--drop-in",
        ][..],
        TLS_ARGS,
    ]
    .concat();
    install_pair(&g, &first, &key);
    g.start("host", &copy, false);
    install_pair(&g, &next, &new_key);
    let restored = g.start("host", &copy, true);
    assert_eq!(restored["certificateSha256"], accepted["certificateSha256"]);
    assert_eq!(restored["tlsRenewed"], false);
    assert_eq!(
        g.run("host", &["invite", "copy", "--drop-in"], true)["client"],
        old["client"]
    );
    g.stop();
    let generated = g.start(
        "host",
        &["host", "cards", "--port", "0", "--state", "local"],
        true,
    );
    g.run("host", &["room", "reload-tls", "local"], false);
    assert_eq!(
        g.run("host", &["room", "status", "local"], true)["certificateSha256"],
        generated["certificateSha256"]
    );
}

const AGAIN: &[&str] = &["room", "rematch", "room", "--match", "2"];
const ROOM_STATUS: &[&str] = &["room", "status", "room"];

#[test]
fn rematch_preserves_claims_revocations_and_prior_checkpoints_across_worker_epochs() {
    let mut g = Game::new("rematch");
    let image = g.root.join("room/game.robio-private.bin");
    let journal = g.root.join("room/match.rbj");
    g.start("host", DURABLE, true);
    let bundle = g.json(OP);
    let status = g.run("host", ROOM_STATUS, true);
    assert_eq!(status["matchNumber"], 1);
    assert_eq!(
        status["rematchNext"],
        json!(["robio", "room", "rematch", "room", "--match", "2", "--json"])
    );
    let mut ticket = vec![];
    let mut old_image = None;
    for (number, card) in [(1, 4), (2, 6)] {
        let mut socket = checked(&g, &bundle, 0, number, &ticket);
        let hello = recv(&mut socket);
        ticket = hello[5..21].to_vec();
        let baseline = confirm(&mut socket, &hello);
        assert_eq!(
            baseline,
            [3, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 4, 6]
        );
        for seq in 1..=2 {
            socket
                .send(Message::binary(vec![5, seq, 0, 0, 0, 1, card]))
                .unwrap();
            assert_eq!(recv(&mut socket)[5], seq);
        }
        if number == 1 {
            old_image = Some(fs::read(&image).unwrap());
            g.run("host", &["room", "revoke", "room", "--seat", "1"], true);
            g.run("host", &["room", "rematch", "room", "--match", "3"], false);
            let before = fs::read(&journal).unwrap();
            let result = g.run("host", AGAIN, true);
            assert_eq!(result["tick"], 0);
            assert_eq!(result["totalTicks"], 2);
            assert_eq!(result["started"], true);
            assert_eq!(
                fs::metadata(&journal).unwrap().len(),
                before.len() as u64 + 94
            );
            crash(&mut g);
            let reopened = g.start("host", DURABLE, true);
            assert_eq!(reopened["restoredTick"], 0);
            assert_eq!(reopened["matchNumber"], 2);
            assert_eq!(reopened["totalTicks"], 2);
            assert_eq!(
                reopened["journalUsage"]["gameCheckpoint"]["restoredFromTick"],
                1
            );
            assert!(checked(&g, &bundle, 1, 22, &[]).read().is_err());
        } else {
            let before = fs::read(&journal).unwrap();
            let retry = g.run("host", AGAIN, true);
            assert_eq!(retry["started"], false);
            assert_eq!(retry["tick"], 2);
            assert_eq!(retry["totalTicks"], 4);
            assert_eq!(fs::read(&journal).unwrap(), before);
            assert_eq!(g.run("host", ROOM_STATUS, true)["connected"], 1);
            crash(&mut g);
        }
    }
    // Current and stale cache both describe a local tick one. Recovery
    // must select by the authenticated prefix, not just the tick number.
    for cached in [Some(fs::read(&image).unwrap()), old_image, None] {
        if let Some(data) = cached {
            fs::write(&image, data).unwrap()
        } else {
            fs::remove_file(&image).unwrap()
        }
        let reopened = g.start("host", DURABLE, true);
        assert_eq!(reopened["matchNumber"], 2);
        assert_eq!(reopened["restoredTick"], 2);
        let mut socket = checked(&g, &bundle, 0, 33, &ticket);
        let hello = recv(&mut socket);
        ticket = hello[5..21].to_vec();
        assert_eq!(
            confirm(&mut socket, &hello),
            [3, 2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 0, 6, 1, 4]
        );
        g.stop();
    }
    let replay = g.run(
        "host",
        &["replay", "room/match.rbj", "--project", "cards"],
        true,
    );
    assert_eq!(replay["matchTick"], 2);
    assert_eq!(replay["ticks"], 4);
    assert_eq!(replay["acks"], json!([2, 0]));
    assert_eq!(replay["matchNumber"], 2);
    let saved = g.run(
        "host",
        &["backup", "room", "--project", "cards", "--out", "two.rbb"],
        true,
    );
    let restored = g.run(
        "host",
        &[
            "restore",
            "two.rbb",
            "--project",
            "cards",
            "--out",
            "copy",
            "--backup-id",
            saved["backupId"].as_str().unwrap(),
        ],
        true,
    );
    assert_eq!(restored["replay"]["matchNumber"], 2);
    assert_eq!(restored["replay"]["journalHash"], replay["journalHash"]);
    let mut log = fs::read(&journal).unwrap();
    let event = log
        .windows(7)
        .position(|w| w == [255, 255, 255, 255, 255, 7, 2])
        .unwrap();
    log.truncate(event);
    fs::write(&journal, log).unwrap();
    g.start("host", DURABLE, false);
}

#[test]
fn rematch_refuses_changed_worker_and_stale_target_and_retains_pending_welcome() {
    let mut g = Game::new("rematch-retry");
    let file = g.root.join("cards/game.py");
    let original = fs::read(&file).unwrap();
    g.start("host", DURABLE, true);
    let bundle = g.json(OP);
    let mut pending = checked(&g, &bundle, 0, 14, &[]);
    let hello = recv(&mut pending);
    fs::write(&file, b"raise RuntimeError()").unwrap();
    g.run("host", AGAIN, false);
    assert_eq!(g.run("host", ROOM_STATUS, true)["matchNumber"], 1);
    fs::write(&file, original).unwrap();
    g.run("host", AGAIN, true);
    g.run("host", &["room", "rematch", "room", "--match", "3"], true);
    g.run("host", AGAIN, false);
    crash(&mut g);
    assert_eq!(g.start("host", DURABLE, true)["matchNumber"], 3);
    let mut socket = checked(&g, &bundle, 0, 14, &[]);
    let repeat = recv(&mut socket);
    assert_eq!(repeat, hello);
    assert_eq!(confirm(&mut socket, &repeat)[5], 0);
    assert_eq!(recv(&mut checked(&g, &bundle, 0, 15, &[])), [7]);
}

#[test]
fn rematch_rechecks_signed_release_before_starting_new_code() {
    let mut g = Game::new("rematch-signed");
    g.run("host", &["publish", "cards", "--out", "dist"], true);
    g.start(
        "host",
        &["host", "dist", "--port", "0", "--state", "room"],
        true,
    );
    let page = g.root.join("dist/client.html");
    let original = fs::read(&page).unwrap();
    fs::write(&page, "modified outside the game checkpoint").unwrap();
    let error = g.run("host", AGAIN, false);
    assert!(
        error["message"].as_str().unwrap().contains("integrity"),
        "{error}"
    );
    fs::write(page, original).unwrap();
    assert_eq!(g.run("host", AGAIN, true)["started"], true);
}

#[test]
fn rematch_barrier_drops_stale_moves_and_rejects_another_seats_receipt() {
    let mut g = Game::new("switch");
    g.start("host", DURABLE, true);
    let bundle = g.json(OP);
    let mut a = checked_flags(&g, &bundle, 0, 1, &[], 7);
    let mut b = checked_flags(&g, &bundle, 1, 1, &[], 6);
    let wa = recv(&mut a);
    let wb = recv(&mut b);
    assert_eq!(wa[21], 7);
    assert_eq!(wb[21], 6);
    let hand = confirm(&mut a, &wa);
    confirm(&mut b, &wb);
    let changed = g.run("host", AGAIN, true);
    assert!(changed["started"] == true);
    let mut challenge = recv(&mut a);
    let other = recv(&mut b);
    assert_eq!(challenge.len(), 18);
    assert_eq!(&challenge[..2], &[16, 2]);
    assert_ne!(challenge, other);
    let waiting = g.run("host", ROOM_STATUS, true);
    assert_eq!(waiting["connected"], 0);
    assert_eq!(waiting["seats"][0]["switchingMatch"], true);
    a.send(Message::binary(vec![5, 1, 0, 0, 0, 1, 4])).unwrap();
    challenge[0] = 17;
    b.send(Message::binary(challenge.clone())).unwrap();
    assert!(b.read().is_err());
    a.send(Message::binary(challenge)).unwrap();
    assert_eq!(recv(&mut a), hand);
    a.send(Message::binary(vec![5, 1, 0, 0, 0, 1, 6])).unwrap();
    let _ = recv(&mut a);
    let state = g.run("host", ROOM_STATUS, true);
    assert_eq!(state["seats"][0]["ack"], 1);
    assert_eq!(state["seats"][1]["rejectedClients"], 1);
    assert_eq!(state["journalUsage"]["accessRecords"], 5);
    let mut client = checked_flags(&g, &bundle, 0, 2, &wa[5..21], 7);
    let resumed = recv(&mut client);
    assert_eq!(confirm(&mut client, &resumed)[14], 6);
    let mut guest = checked_flags(&g, &bundle, 1, 2, &wb[5..21], 6);
    let resumed = recv(&mut guest);
    assert_eq!(confirm(&mut guest, &resumed)[14], 0);
}

#[test]
#[ignore = "waits for the bounded rematch receipt window"]
fn rematch_silent_client_can_resume_without_delaying_other_players() {
    let mut g = Game::new("switch-timeout");
    g.start("host", DURABLE, true);
    let bundle = g.json(OP);
    let mut client = checked_flags(&g, &bundle, 0, 1, &[], 7);
    let hello = recv(&mut client);
    let hand = confirm(&mut client, &hello);
    g.run("host", AGAIN, true);
    assert_eq!(recv(&mut client)[0], 16);
    let mut active = checked(&g, &bundle, 1, 1, &[]);
    let welcome = recv(&mut active);
    confirm(&mut active, &welcome);
    active
        .send(Message::binary(vec![5, 1, 0, 0, 0, 1, 5]))
        .unwrap();
    assert_eq!(recv(&mut active)[5], 1);
    client
        .get_mut()
        .sock
        .set_read_timeout(Some(Duration::from_secs(12)))
        .unwrap();
    assert!(client.read().is_err());
    let status = g.run("host", ROOM_STATUS, true);
    assert_eq!(status["seats"][0]["idleTimeouts"], 1);
    assert_eq!(status["connected"], 1);
    let mut retry = checked(&g, &bundle, 0, 2, &hello[5..21]);
    let welcome = recv(&mut retry);
    assert_eq!(confirm(&mut retry, &welcome)[9..], hand[9..]);
}

#[test]
fn terminal_commit_survives_crash_and_discards_inflight_commands_until_rematch() {
    let mut g = Game::new("terminal");
    fs::remove_file(g.root.join("cards/client.html")).unwrap();
    let manifest = json!({"protocol":2,"seats":2,"tickHz":30,"presence":true,
        "command":["python3","game.py"],"layout":{
        "view":{"fields":[{"name":"result","type":"u8"},{"name":"mask","type":"u8"}]},
        "finishWhen":{"field":"result","notEquals":0}}});
    fs::write(g.root.join("cards/robio.json"), manifest.to_string()).unwrap();
    let script = "PROTOCOL=2\nPRESENCE=True\ndef step(tick,commands,timing):\n    return [bytes([i+1 if commands[0] else 0,ONLINE_MASK]) for i in range(2)]\n";
    fs::write(
        g.root.join("cards/game.py"),
        format!("{script}{}", include_str!("../examples/loop.py")),
    )
    .unwrap();
    let args = [
        "host",
        "cards",
        "--port",
        "0",
        "--state",
        "room",
        "--rtt-ms",
        "150",
        "--loss-pct",
        "100",
        "--reorder-pct",
        "50",
    ];
    g.start("host", &args, true);
    let bundle = g.json(OP);
    let mut ws = checked_flags(&g, &bundle, 0, 1, &[], 15);
    let welcome = recv(&mut ws);
    assert_eq!(welcome[31], 15);
    assert_eq!(&confirm(&mut ws, &welcome)[9..], &[0, 0]);
    for n in 1..=3 {
        ws.send(Message::binary(vec![5, n, 0, 0, 0, 42])).unwrap();
    }
    let mut last = Vec::new();
    let notice = loop {
        let packet = recv(&mut ws);
        if packet[0] == 18 {
            break packet;
        }
        last = packet;
        assert!(last.len() >= 9 && last[5] <= 1);
    };
    assert_eq!(&notice[1..], &last[1..9]);
    assert_eq!(&notice[5..], &[1, 0, 0, 0]);
    let tick = u32::from_le_bytes(notice[1..5].try_into().unwrap());
    ws.send(Message::binary(vec![5, 4, 0, 0, 0, 42])).unwrap();
    std::thread::sleep(Duration::from_millis(120));
    let status = g.run("host", ROOM_STATUS, true);
    assert_eq!(status["matchFinished"], true);
    assert_eq!(status["seats"][0]["inputBytes"], 24);
    assert_eq!(status["seats"][0]["ack"], 1);
    assert_eq!(status["tick"], tick);
    crash(&mut g);
    let backup = g.run("host", SAVE, true);
    assert_eq!(backup["replay"]["matchFinished"], true);
    assert_eq!(backup["replay"]["matchTick"], tick);
    let ready = g.start("host", &args, true);
    assert_eq!(ready["matchFinished"], true);
    assert_eq!(ready["restoredTick"], tick);
    let mut resumed = checked_flags(&g, &bundle, 0, 2, &welcome[5..21], 14);
    let second = recv(&mut resumed);
    let baseline = confirm(&mut resumed, &second);
    assert_eq!(&baseline[9..], &[1, 1]);
    assert_eq!(&baseline[1..9], &notice[1..]);
    assert_eq!(recv(&mut resumed), notice);
    assert_eq!(g.run("host", AGAIN, true)["started"], true);
    let mut reset = recv(&mut resumed);
    assert_eq!(&reset[..2], &[16, 2]);
    reset[0] = 17;
    resumed.send(Message::binary(reset)).unwrap();
    assert_eq!(recv(&mut resumed), [3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(g.run("host", ROOM_STATUS, true)["matchFinished"], false);
}
