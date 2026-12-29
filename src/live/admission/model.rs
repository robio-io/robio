// SPDX-License-Identifier: MPL-2.0
//! Differential replay against the frozen, independently generated v1 states.
use super::*;
use crate::{
    latency::Profile,
    live::{self, Game, control::Permit},
    project, release,
};
use std::{
    net::{TcpListener, TcpStream},
    thread,
};
use tungstenite::{Message, WebSocket};

fn hello_for(op: u8, contract: Tag, first: Tag) -> hello::Hello {
    hello::Hello {
        sparse: true,
        rematch: false,
        finished: false,
        contract: Some(if op == 8 { [0; 16] } else { contract }),
        attempt: Some([op; 16]),
        resume: (op == 3 || op == 4).then_some((0, first)),
    }
}

fn replay(lines: &str, root: &std::path::Path, p: &Project) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let addr = listener.local_addr()?;
    let options = Options::for_simulation(42, Profile::default());
    let mut seats = [Seat::default(), Seat::default()];
    let mut game = Game::start(root, p)?;
    game.commit(0, &mut seats)?;
    let mut client: Option<WebSocket<TcpStream>> = None;
    let (mut first, mut generation, mut tick, mut epoch) = ([0; 16], 0, 0u32, 0);
    let (mut active, mut finished) = (true, false);
    for line in lines.lines() {
        let nums: Vec<u32> = line
            .split_whitespace()
            .map(|x| x.parse().unwrap())
            .collect();
        let op = nums[0] as u8;
        match op {
            1..=4 | 8 => {
                let request = hello_for(op, p.contract().id, first).encode(2, &[7; 16]);
                let peer = thread::spawn(move || -> Result<_> {
                    let socket = TcpStream::connect_timeout(&addr, crate::process::TIMEOUT)?;
                    socket.set_read_timeout(Some(crate::process::TIMEOUT))?;
                    let mut ws = tungstenite::client(format!("ws://{addr}/play"), socket)?.0;
                    ws.send(Message::binary(request))?;
                    Ok(ws)
                });
                let join = live::handshake(listener.accept()?.0, [7; 16], 2, p.contract());
                let mut ws = peer.join().unwrap()?;
                if op == 8 {
                    assert!(join.is_err(), "v1 incompatible join accepted");
                    assert_eq!(ws.read()?.into_data()[..], [hello::MISMATCH]);
                } else {
                    let mut join = join?;
                    join.socket.get_ref().set_nonblocking(false)?;
                    join.grant = Some(Permit::for_trace(active)?);
                    let old = seats[0].key;
                    let retries = seats[0].admission.retries;
                    admit(&mut seats, join, tick, p, options, None)?;
                    if seats[0].key != old || retries != seats[0].admission.retries {
                        let welcome = ws.read()?.into_data();
                        assert_eq!(welcome[0], 2);
                        assert_eq!(welcome[5..21], seats[0].key.unwrap());
                        if old != seats[0].key {
                            generation += 1;
                            if generation == 1 {
                                first = seats[0].key.unwrap();
                            }
                        }
                        client = Some(ws);
                    }
                }
            }
            5 => {
                let mut msg = vec![hello::CONFIRM];
                msg.extend(seats[0].key.unwrap());
                client.as_mut().unwrap().send(Message::binary(msg))?;
                assert!(seats[0].input(tick, &p.layout, false)?);
                seats[0].baseline(0, tick, p, options);
                let snapshot = client.as_mut().unwrap().read()?.into_data();
                assert_eq!(&snapshot[5..9], &seats[0].ack.to_le_bytes());
            }
            6 => {
                let seat = &mut seats[0];
                let retry = seat.admission.pending.map(|(tag, _)| (tag, WINDOW));
                let mut restored = Seat {
                    key: seat.key,
                    ack: seat.ack,
                    view: seat.view.clone(),
                    ..Seat::default()
                };
                restored.admission.restore(retry);
                *seat = restored;
                client = None;
            }
            7 => active = false,
            9 => finished = true,
            10 => {
                epoch += 1;
                seats[0].rematch(epoch as u8, [1; 16], &[]);
                finished = false;
            }
            11..=13 => {
                let mut msg = vec![5];
                msg.extend((nums[0] - 10).to_le_bytes());
                msg.extend([1, 1, 0, 1, 0]);
                client.as_mut().unwrap().send(Message::binary(msg))?;
                let result = seats[0].input(tick, &p.layout, finished);
                if op == 13 && !finished {
                    assert!(result.is_err(), "gap accepted");
                } else {
                    assert!(result?);
                }
                seats[0].advance(tick);
                if seats[0].pending.is_some() {
                    tick += 1;
                    game.commit(tick, &mut seats)?;
                    assert_eq!(seats[0].view, [1, 1, 0, 1, 0], "actor lost input at {line}");
                    let snapshot = client.as_mut().unwrap().read()?.into_data();
                    assert_eq!(&snapshot[5..9], &seats[0].ack.to_le_bytes());
                }
            }
            _ => panic!("unknown trace event"),
        }
        let pending = (1..=4)
            .find(|&i| {
                seats[0].admission.repeats(
                    request_tag(hello_for(i, p.contract().id, first), 2),
                    Instant::now(),
                )
            })
            .unwrap_or(0);
        assert_eq!(
            nums[1..],
            [
                generation,
                pending.into(),
                seats[0].online() as u32,
                epoch,
                seats[0].ack,
                finished as u32
            ],
            "v1 seat mismatch at {line}"
        );
        assert!(seats[1].key.is_none() && seats[1].ack == 0);
        assert_eq!(seats[1].view, [0; 5], "command crossed seats at {line}");
    }
    Ok(())
}

#[test]
fn checked_seat_matches_reference_v1() -> Result<()> {
    let stage = release::Stage::create(&std::env::temp_dir().join("protocol-trace"))?;
    let root = stage.path();
    let worker = root.join("worker");
    let status = std::process::Command::new("rustc")
        .args(["--edition=2024", "-Dwarnings", "formal/worker.rs", "-o"])
        .arg(&worker)
        .status()?;
    assert!(status.success(), "failed to build the protocol fixture");
    let record = serde_json::json!({"fields":[{"name":"command","type":"u8","count":5}]});
    let p = project::compile(&serde_json::json!({
        "protocol":2, "seats":2, "tickHz":30, "ruleset":"trace", "requireContract":true,
        "command":[worker], "layout":{"input":record, "view":record}
    }))?;
    let (cases, words) = include_str!("../../../formal/seat-v1.txt")
        .split_once("word ")
        .unwrap();
    assert_eq!(cases.matches("reset").count(), 8);
    for lines in cases.split("reset\n").skip(1) {
        replay(lines, root, &p)?;
    }
    for line in words.split("word ") {
        let v: Vec<usize> = line
            .split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect();
        let old = vec![0; v[0] + 1];
        let mut new = old.clone();
        new[v[0]] = 5;
        let mut patch = vec![];
        assert!(live::sparse_changes(&old, &new, 1, &mut patch));
        assert_eq!(patch, [v[1] as u8, v[2] as u8, 5]);
    }
    // Exercise every offset in one pass through the production encoder.
    let len = usize::from(u16::MAX) + 1;
    let mut encoded = Vec::new();
    assert!(live::sparse_changes(
        &vec![0; len],
        &vec![1; len],
        len,
        &mut encoded
    ));
    assert_eq!(encoded.len(), 3 * len);
    for (offset, &bytes) in encoded.as_chunks::<3>().0.iter().enumerate() {
        assert_eq!(bytes, [(offset % 256) as u8, (offset / 256) as u8, 1]);
    }
    Ok(())
}
