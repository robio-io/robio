// SPDX-License-Identifier: MPL-2.0
//! Use actual browser and host listeners, without any game JavaScript.
use super::*;
use data_encoding::HEXLOWER;
use std::io::{Read, Write};
use tungstenite::client::IntoClientRequest;

fn connect(addr: &str, origin: Option<&str>) -> Option<Socket> {
    let stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut request = format!("ws://{addr}/play").into_client_request().unwrap();
    if let Some(value) = origin {
        request
            .headers_mut()
            .insert("origin", value.parse().unwrap());
    }
    tungstenite::client(request, stream).ok().map(|r| r.0)
}

fn claim(addr: &str, key: &[u8], contract: &[u8], resume: &[u8]) -> (Socket, Vec<u8>) {
    let mut ws = connect(addr, Some(&format!("http://{addr}"))).unwrap();
    let attempt = if resume.is_empty() {
        [45; 16]
    } else {
        [46; 16]
    };
    ws.send(Message::binary(
        [&[11, 2][..], key, &[14], contract, &attempt, resume].concat(),
    ))
    .unwrap();
    let welcome = recv(&mut ws);
    assert!(welcome.starts_with(&[2, 2]));
    assert!(welcome.ends_with(contract));
    let ticket = [&welcome[2..3], &welcome[5..21]].concat();
    ws.send(Message::binary([&[12][..], &ticket[1..]].concat()))
        .unwrap();
    (ws, ticket)
}

fn http(addr: &str, host: &str, path: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    write!(stream, "GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).unwrap();
    reply
}

#[test]
fn browser_lan_checks_origins_reservations_and_bot_handoff() {
    let dir = std::env::temp_dir().join(format!("robio-browser-lan-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let command = || {
        let mut c = Command::new(ROBIO);
        c.current_dir(&dir).env("ROBIO_HOME", dir.join("profile"));
        c
    };
    assert!(
        command()
            .args(["new", "game", "--players", "2"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let play = || {
        let mut c = command();
        c.args(["play", "game", "--lan", "--bind", "127.0.0.1", "--json"]);
        c
    };
    let mut child = play().stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    let ready: Value = serde_json::from_str(&line).unwrap();
    let _room = Room {
        dir: dir.clone(),
        process: child,
        url: String::new(),
        key: Vec::new(),
        protocol: 2,
    };
    assert_eq!(ready["event"], "ready");
    let addr = ready["lanAddress"].as_str().unwrap();
    let url = ready["lanClient"].as_str().unwrap();
    let (key, contract) = url.split_once("#lan=").unwrap().1.split_once('.').unwrap();
    let origin = format!("http://{addr}");
    assert_eq!(ready["lanEncrypted"], false);
    assert_eq!(ready["contractId"], contract);
    let busy = play()
        .args(["--port", &ready["lanPort"].to_string()])
        .output()
        .unwrap();
    assert!(
        !busy.status.success() && String::from_utf8_lossy(&busy.stdout).contains("cannot listen")
    );
    for wrong in [
        None,
        Some("null"),
        Some("https://other.example"),
        Some("http://localhost"),
    ] {
        assert!(connect(addr, wrong).is_none());
    }
    assert!(http(addr, "other.example", "/").is_empty());
    for path in [
        "/",
        "/game",
        "/healthz",
        "/game.wasm",
        "/robio.json",
        "/room.robio-invites.json",
    ] {
        let data = http(addr, addr, path);
        let code = if matches!(path, "/" | "/game" | "/healthz") {
            "200"
        } else {
            "404"
        };
        assert!(data.starts_with(format!("HTTP/1.1 {code}").as_bytes()));
        assert!(!data.windows(key.len()).any(|s| s == key.as_bytes()));
        assert!(
            !data
                .windows(ready["client"].as_str().unwrap().len())
                .any(|s| s == ready["client"].as_str().unwrap().as_bytes())
        );
    }
    let contract = HEXLOWER.decode(contract.as_bytes()).unwrap();
    let key = HEXLOWER.decode(key.as_bytes()).unwrap();
    let reservation = [&[15, 2][..], &key, &contract, &[1], &[17; 16]].concat();
    for index in [1, 2, 18] {
        let mut invalid = reservation.clone();
        invalid[index] ^= 1;
        let mut socket = connect(addr, Some(&origin)).unwrap();
        socket.send(Message::binary(invalid)).unwrap();
        assert!(socket.read().is_err());
    }
    let reserve = || {
        let mut socket = connect(addr, Some(&origin)).unwrap();
        socket.send(Message::binary(reservation.clone())).unwrap();
        recv(&mut socket)
    };
    let guest = reserve();
    assert!(guest.starts_with(&[15, 1, 1]) && guest == reserve());
    let local = ready["client"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap();
    let (host, fragment) = local.split_once("/#").unwrap();
    let player = HEXLOWER
        .decode(fragment.split(':').nth(1).unwrap().as_bytes())
        .unwrap();
    let (mut observer, owner) = claim(host, &player, &contract, &[]);
    assert_eq!(owner[0], 0);
    let (mut friend, old) = claim(addr, &guest[3..19], &contract, &[]);
    assert_eq!(old[0], 1);
    assert_eq!(recv(&mut friend)[0], 3);
    let mut view = Vec::new();
    let start = snapshot(&mut observer, &mut view).0;
    let pose = view[10..16].to_vec();
    // A silent connected guest must outlast the disconnect grace interval.
    let last = loop {
        let tick = snapshot(&mut observer, &mut view).0;
        assert!(view[10..16] == pose);
        if tick >= start + 185 {
            break tick;
        }
    };
    drop(friend);
    loop {
        let tick = snapshot(&mut observer, &mut view).0;
        if view[10..16] != pose {
            assert!(tick >= last + 179);
            break;
        }
        assert!(tick < last + 260, "bot never took the disconnected seat");
    }
    let (mut returned, rotated) = claim(addr, &guest[3..19], &contract, &old);
    assert!(rotated[0] == 1 && rotated != old);
    let baseline = recv(&mut returned);
    assert_eq!(baseline[0], 3);
    let resumed = u32::from_le_bytes(baseline[1..5].try_into().unwrap());
    while snapshot(&mut observer, &mut view).0 < resumed + 4 {}
    let restored = view[10..16].to_vec();
    for _ in 0..15 {
        snapshot(&mut observer, &mut view);
        assert!(view[10..16] == restored, "bot retained a resumed seat");
    }
}
