// SPDX-License-Identifier: MPL-2.0
//! Real v1 and v2 sockets driven in lockstep. The wall clock measures work,
//! while command age and bandwidth use the game's 30 Hz clock.
use super::{Game, Seat, Traffic, admit, frame, handshake, royale};
use crate::{
    latency::Profile,
    net::token,
    process::{TIMEOUT, check_interrupted},
    project::{self, Project},
    timeline::Options,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    net::{TcpListener, TcpStream},
    path::Path,
    thread,
    time::Instant,
};
use tungstenite::{Bytes, Message};

type Socket = tungstenite::WebSocket<TcpStream>;
const TEAM_PLAYERS: usize = 12;
const HZ: u32 = 30;
const TEAM_SIZE: usize = 177;

pub(super) fn word(data: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([data[i], data[i + 1]])
}
fn u32_at(data: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(data[i..i + 4].try_into().unwrap())
}

fn read(ws: &mut Socket) -> Result<Bytes> {
    let Message::Binary(bytes) = ws.read()? else {
        anyhow::bail!("non-binary game frame")
    };
    Ok(bytes)
}

struct Client {
    id: usize,
    ws: Socket,
    view: Vec<u8>,
    tick: u32,
    submitted: u32,
    ack: u32,
    traffic: Traffic,
    samples: VecDeque<(u32, Option<u16>)>,
    pending: VecDeque<(u16, u8)>,
    age: Vec<u32>,
}

impl Client {
    fn join(
        listener: &TcpListener,
        key: [u8; 16],
        seats: &mut [Seat],
        p: &Project,
        options: Options,
        id: usize,
        battle: bool,
    ) -> Result<Self> {
        let version = p.protocol;
        let contract = p.contract();
        let hello = super::hello::Hello {
            rematch: false,
            finished: false,
            sparse: true,
            contract: Some(contract.id),
            attempt: Some(token()?),
            resume: None,
        };
        let addr = listener.local_addr()?;
        let client = TcpStream::connect_timeout(&addr, TIMEOUT)?;
        client.set_read_timeout(Some(TIMEOUT))?;
        client.set_write_timeout(Some(TIMEOUT))?;
        client.set_nodelay(true)?;
        let task = thread::spawn(move || -> Result<Socket> {
            let config = super::WebSocketConfig::default()
                .read_buffer_size(1024)
                .write_buffer_size(0);
            let mut ws = tungstenite::client::client_with_config(
                format!("ws://{addr}/play"),
                client,
                Some(config),
            )?
            .0;
            ws.send(Message::binary(hello.encode(version, &key)))?;
            Ok(ws)
        });
        let join = handshake(listener.accept()?.0, key, version, contract)?;
        // Every client sends before the server reads at this barrier.
        join.socket.get_ref().set_nonblocking(false)?;
        admit(seats, join, 0, p, options, None)?;
        let mut ws = task.join().map_err(|_| anyhow::anyhow!("join failed"))??;
        let welcome = read(&mut ws)?;
        ensure!(
            hello.accepts_welcome(version, &welcome)
                && welcome[..5] == [2, version, id as u8, p.seats, p.tick_hz],
            "wrong seat"
        );
        ws.send(Message::binary(
            [&[super::hello::CONFIRM][..], &welcome[5..21]].concat(),
        ))?;
        ensure!(
            seats[id].input(0, &p.layout, false)? && seats[id].online(),
            "ticket confirmation failed"
        );
        seats[id].baseline(id, 0, p, options);
        let initial = read(&mut ws)?;
        ensure!(
            initial[..] == frame(0, 0, None, &seats[id].view, false),
            "invalid baseline"
        );
        let mut traffic = Traffic::default();
        traffic.snapshot(3, initial.len());
        Ok(Self {
            id,
            ws,
            view: initial[9..].to_vec(),
            tick: 0,
            submitted: 0,
            ack: 0,
            samples: VecDeque::from([(
                0,
                if battle {
                    royale::aim(&initial[9..])
                } else {
                    None
                },
            )]),
            pending: VecDeque::new(),
            age: Vec::new(),
            traffic,
        })
    }

    // Controllers see only their last delivered public state. Centre lanes
    // exercise the objective while the other pairs move and exchange fire.
    fn keys(&self, seq: u32) -> u8 {
        let i = self.id;
        if self.view[10 * i + 6] == 0 {
            return 0;
        }
        // The scripts keep their spawn headings. Replay unacknowledged
        // movement only for the current life, just like the browser client.
        let mut x = i32::from(word(&self.view, 10 * i));
        let mut y = i32::from(word(&self.view, 10 * i + 2));
        let forward = if i.is_multiple_of(2) { 8 } else { -8 };
        for &(life, bits) in &self.pending {
            if life == word(&self.view, 120 + i * 2) {
                x = (x + forward * (i32::from(bits & 1) - i32::from((bits >> 1) & 1)))
                    .clamp(30, 970);
                y = (y + forward * (i32::from((bits >> 6) & 1) - i32::from((bits >> 5) & 1)))
                    .clamp(30, 970);
            }
        }
        let cart = i32::from(word(&self.view, 162));
        match (self.view[144], i) {
            (1, 0) => {
                if self.view[161] == 0 {
                    2 * u8::from(x > 110)
                } else {
                    u8::from(x < 890)
                }
            }
            (1, 1) => {
                // Defend the first theft, recover the dropped flag, then
                // patrol the flank so later runs exercise captures as well.
                if word(&self.view, 173) == 0 && seq < 155 {
                    if self.view[161] == 0 { 16 } else { 0 }
                } else if word(&self.view, 175) == 0 && self.view[161] == 254 {
                    u8::from(x > i32::from(word(&self.view, 157)))
                } else if y < 580 {
                    32
                } else {
                    if seq % 50 < 25 { 1 } else { 2 }
                }
            }
            (2, 0) => u8::from(x < cart + 16) | if self.view[164] == 2 { 16 } else { 0 },
            (2, 1) => {
                let walk = if x < cart + 48 {
                    2
                } else {
                    u8::from(x > cart + 64)
                };
                walk | if self.view[164] == 2 && seq.is_multiple_of(30) {
                    16
                } else {
                    0
                }
            }
            _ => {
                let phase = seq + (i / 2) as u32 * 7;
                let walk = if phase % 48 < 24 { 1 } else { 2 };
                let shoot = if (phase + (i % 2) as u32 * 3).is_multiple_of(11) {
                    16
                } else {
                    0
                };
                walk | shoot
            }
        }
    }

    fn submit(
        &mut self,
        seq: u32,
        buffer: u32,
        battle: bool,
        hero_vote: Option<u8>,
        inputs: &mut blake3::Hasher,
    ) -> Result<()> {
        let when = self.tick.saturating_sub(buffer);
        while self.samples.get(1).is_some_and(|&(t, _)| t <= when) {
            self.samples.pop_front();
        }
        let (left, aim) = self.samples[0];
        let lobby = hero_vote.is_some() && self.view[177] == 0;
        let (keys, argument) = if battle {
            royale::order(&self.view, self.id, seq, aim)
        } else {
            let keys = if lobby {
                0
            } else {
                let cast = hero_vote.is_some()
                    && self.view[195 + self.id] == 0
                    && self.view[10 * self.id + 6] > 0;
                self.keys(seq) | if cast { 128 } else { 0 }
            };
            (keys, word(&self.view, 120 + self.id * 2))
        };
        let mut msg = Vec::with_capacity(14);
        msg.push(if keys & 16 != 0 { 6 } else { 5 });
        msg.extend(seq.to_le_bytes());
        if keys & 16 != 0 {
            // Royale scripts aim at a held sample. Team scripts interpolate.
            let (span, weight) = if let Some(&(right, _)) = self.samples.get(1).filter(|_| !battle)
            {
                (right - left, (when - left) * 256 / (right - left))
            } else {
                (0, 0)
            };
            msg.extend(left.to_le_bytes());
            msg.extend([span as u8, weight as u8]);
        }
        msg.push(keys);
        msg.extend(argument.to_le_bytes());
        if let Some(vote) = hero_vote {
            msg.extend([(self.id / 2 % 3) as u8, vote, u8::from(lobby)]);
        }
        if !battle {
            self.pending.push_back((argument, keys));
        }
        if battle {
            // Some seats stop sending after elimination. Bind the sender
            // as well as the ordered command to the comparison.
            inputs.update(&[self.id as u8]);
        }
        self.submitted = seq;
        inputs.update(&msg);
        self.traffic.input(msg.len());
        self.ws.send(Message::binary(msg))?;
        Ok(())
    }

    fn decode(&mut self, expected_tick: u32, expected_ack: u32) -> Result<(u32, u32)> {
        let msg = read(&mut self.ws)?;
        ensure!(msg.len() >= 9, "short snapshot");
        self.traffic.snapshot(msg[0], msg.len());
        let tick = u32_at(&msg, 1);
        let ack = u32_at(&msg, 5);
        ensure!(
            tick == expected_tick && tick > self.tick && ack == expected_ack && ack >= self.ack,
            "invalid revision or ACK"
        );
        reconstruct(&mut self.view, &msg)?;
        Ok((tick, ack))
    }

    fn receive(&mut self, now: u32, actual: &Commit, battle: bool) -> Result<()> {
        let (tick, ack) = self.decode(actual.tick, actual.acks[self.id])?;
        ensure!(
            self.view == actual.views[if battle { self.id } else { 0 }],
            "seat {} diverged at {tick}",
            self.id
        );
        for seq in self.ack + 1..=ack {
            self.age.push(now + 1 - seq);
        }
        self.tick = tick;
        if !battle {
            self.pending.drain(..(ack - self.ack) as usize);
        }
        self.ack = ack;
        self.samples.push_back((
            tick,
            if battle {
                royale::aim(&self.view)
            } else {
                None
            },
        ));
        if self.samples.len() > 128 {
            self.samples.pop_front();
        }
        Ok(())
    }
}

struct Commit {
    tick: u32,
    acks: Vec<u32>,
    views: Vec<Vec<u8>>,
}

fn distribution<T: Copy + PartialOrd + Into<f64>>(samples: &mut [T], scale: f64) -> Value {
    samples.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap());
    let percentile = |pct: usize| samples[(samples.len() * pct).div_ceil(100) - 1].into() * scale;
    json!({"mean":samples.iter().map(|&v|v.into()).sum::<f64>()*scale/samples.len() as f64,
    "p50":percentile(50),"p95":percentile(95),"p99":percentile(99),"max":percentile(100)})
}

#[derive(Clone, Copy, PartialEq)]
pub enum Workload {
    Play,
    Broadcast,
    Continuous,
}

pub fn run(
    mode: &str,
    seed: u64,
    profile: Profile,
    limit: u32,
    workload: Workload,
    heroes: bool,
) -> Result<Value> {
    ensure!(
        profile.wall_error_mm == 0 && profile.disconnect_tick.is_none(),
        "wall-error-mm and disconnect-tick are duel-only options"
    );
    let options = Options::for_simulation(seed, profile);
    let battle = mode == "royale";
    let broadcast = workload == Workload::Broadcast;
    let continuous = workload == Workload::Continuous;
    ensure!(
        battle || workload == Workload::Play,
        "controls require royale"
    );
    let hero_vote = if heroes {
        Some(match mode {
            "slayer" => 0,
            "ctf" => 1,
            "payload" => 2,
            _ => anyhow::bail!("unsupported hero mode"),
        })
    } else {
        None
    };
    let team_size = if heroes { 234 } else { TEAM_SIZE };
    let mut casts = [0u32; 3];
    let mut started = None;
    let (n, result_index) = if battle {
        (royale::PLAYERS, royale::RESULT)
    } else {
        (TEAM_PLAYERS, 145)
    };
    let mut audit = royale::Audit::default();
    let mut active_hash = None;
    let mut p = Project {
        ruleset: String::new(),
        wasm_abi: 1,
        require_contract: false,
        isolate: false,
        worker_files: Vec::new(),
        assets: Vec::new(),
        bindings: Vec::new(),
        validation: None,
        checkpoint: None,
        layout: Default::default(),
        presence: heroes,
        seats: n as u8,
        protocol: 2,
        tick_hz: HZ as u8,
        command: vec![
            "python3".into(),
            "-I".into(),
            "-c".into(),
            if battle {
                project::royale_rules(seed)
            } else if heroes {
                project::hero_rules()
            } else {
                project::team_rules(mode)
            },
        ],
    };
    if battle {
        p.layout = serde_json::from_str(include_str!("../../examples/royale/layout.json"))?;
        p.layout.compile(p.protocol, p.tick_hz)?;
        if continuous {
            p.layout.idle = None;
        }
    }
    if broadcast {
        p.command.push("--broadcast".into());
    }
    let mut game = Game::start(Path::new("."), &p)?;
    let mut seats: Vec<_> = (0..n).map(|_| Seat::default()).collect();
    game.commit(0, &mut seats).context("initializing game")?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let key = token()?;
    let mut clients = Vec::with_capacity(n);
    for id in 0..n {
        clients.push(Client::join(
            &listener, key, &mut seats, &p, options, id, battle,
        )?);
    }
    let mut history = VecDeque::with_capacity(HZ as usize + 1);
    let mut tick = 0;
    let mut submitted = 0;
    let mut steps = Vec::with_capacity(limit as usize);
    let mut digest = blake3::Hasher::new();
    let mut inputs = blake3::Hasher::new();
    let mut download = [0u64; HZ as usize];
    let mut peak_second = 0u64;
    if battle {
        audit.verify(&seats, broadcast, &mut digest)?;
    } else {
        ensure!(seats[0].view.len() == team_size, "wrong team view size");
        digest.update(&seats[0].view);
    }
    let buffer = (u32::from(options.buffer_ms(p.tick_hz)) * HZ).div_ceil(1000);
    let begin = Instant::now();
    loop {
        check_interrupted()?;
        ensure!(tick < limit + HZ * 3, "acknowledgement deadline exceeded");
        let active = tick < limit && seats[0].view[result_index] == 0;
        if active {
            submitted += 1;
            for c in &mut clients {
                // Match the browser. A player only knows they were eliminated
                // after receiving their own private update. No respawns here.
                if !battle || continuous || c.view[16] != 0 {
                    c.submit(submitted, buffer, battle, hero_vote, &mut inputs)?;
                }
            }
        }
        let start = Instant::now();
        for (seat, client) in seats.iter_mut().zip(&clients) {
            if active && client.submitted == submitted {
                ensure!(seat.input(tick, &p.layout, false)?, "missing input");
            }
            seat.advance(tick);
        }
        tick += 1;
        game.commit(tick, &mut seats)
            .with_context(|| format!("{mode} game tick {tick}"))?;
        if active {
            steps.push(start.elapsed().as_secs_f64() * 1e6);
        }
        ensure!(
            seats.iter().all(|s| s.socket.is_some()),
            "client disconnected"
        );
        let view = &seats[0].view;
        if battle {
            audit.verify(&seats, broadcast, &mut digest)?;
            // The controls can take different numbers of ticks to drain
            // late commands. Compare the world through the same input horizon.
            if active && (tick == limit || view[result_index] != 0) {
                active_hash = Some(digest.finalize());
            }
        } else {
            ensure!(
                view.len() == team_size && seats.iter().all(|s| s.view == *view),
                "invalid public state"
            );
            if let Some(vote) = hero_vote
                && view[177] != 0
            {
                started.get_or_insert(tick);
                ensure!(
                    view[144] == vote && word(view, 179) == 1,
                    "incorrect hero vote or round"
                );
                for id in 0..n {
                    let role = id / 2 % 3;
                    ensure!(
                        view[183 + id] == role as u8 && view[195 + id] <= 150,
                        "invalid loadout or cooldown"
                    );
                    if view[195 + id] == 150 && active {
                        casts[role] += 1;
                    }
                }
            }
            digest.update(view);
        }
        // Keep exactly the live timeline's maximum delivery window. Reuse
        // per-seat buffers as the oldest verified tick expires.
        let mut commit = if history.len() == HZ as usize + 1 {
            history.pop_front().unwrap()
        } else {
            Commit {
                tick,
                acks: vec![0; n],
                views: vec![Vec::new(); if battle { n } else { 1 }],
            }
        };
        commit.tick = tick;
        for (id, seat) in seats.iter().enumerate() {
            commit.acks[id] = seat.ack;
            if let Some(copy) = commit.views.get_mut(id) {
                copy.clone_from(&seat.view);
            }
        }
        history.push_back(commit);
        for (seat, c) in seats.iter().zip(&mut clients) {
            let sent = seat.timeline.as_ref().unwrap().last_sent();
            if sent > c.tick {
                let commit = history
                    .get(history.len() - 1 - (tick - sent) as usize)
                    .context("expired commit")?;
                c.receive(tick, commit, battle)?;
            }
        }
        // Sliding one-second total of delivered bytes. Include join baselines
        // in the first window and omit this metric for shorter runs.
        let total: u64 = clients.iter().map(|c| c.traffic.down).sum();
        let previous = &mut download[(tick % HZ) as usize];
        if tick >= HZ {
            peak_second = peak_second.max(total - *previous);
        }
        *previous = total;
        if (!active || tick == limit || view[result_index] != 0)
            && clients
                .iter()
                .all(|c| c.ack == c.submitted && c.view[result_index] == view[result_index])
        {
            break;
        }
    }
    let wall = begin.elapsed().as_secs_f64();
    let seconds = tick as f64 / f64::from(HZ);
    let mut traffic = Traffic::default();
    let mut ages = Vec::new();
    let mut players = Vec::new();
    for (client, seat) in clients.iter_mut().zip(&seats) {
        ensure!(
            client.age.len() == client.submitted as usize,
            "incomplete command history"
        );
        ensure!(seat.traffic == client.traffic, "socket accounting mismatch");
        ages.extend_from_slice(&client.age);
        traffic.add(&client.traffic);
        players.push(json!({"seat":client.id,"team":if battle{None}else{Some(client.id%2)},"submittedInputs":client.submitted,"acknowledgedInputs":client.ack,
            "snapshotHz":(client.traffic.full+client.traffic.delta-1) as f64 / seconds,
            "ackMs":distribution(&mut client.age,1000./f64::from(HZ)),
            "traffic":client.traffic.report(seconds),"link":seat.timeline.as_ref().unwrap().stats()}));
    }
    let state = &seats[0].view;
    let round = if battle {
        royale::round(state)
    } else {
        team_round(mode, state)?
    };
    let budget = 1e6 / f64::from(HZ);
    let misses = steps.iter().filter(|&&us| us > budget).count();
    let mut report = json!({"ok":true,"example":mode,"seed":seed,"participants":n,"tickHz":HZ,"ticks":tick,"inputTicks":submitted,
        "network":options.report(p.tick_hz),"stateHash":digest.finalize().to_hex().as_str(),
        "round":round,
        "performance":{"snapshotHzPerClient":(traffic.full+traffic.delta-n as u64) as f64 / (seconds*n as f64),
            "stepUs":distribution(&mut steps,1.),"budgetUs":budget,"overBudgetTicks":misses,
            "ackMs":distribution(&mut ages,1000./f64::from(HZ)),"wallSeconds":wall,"simulatedSeconds":seconds,"ticksPerWallSecond":tick as f64/wall},
        "traffic":traffic.report(seconds),"clients":players,
        "assertions":{"allInputsAcknowledged":true,"allDeliveredViewsVerified":true,"trafficVerified":true}});
    if battle {
        let skipped: u64 = seats
            .iter()
            .map(|s| s.timeline.as_ref().unwrap().skipped)
            .sum();
        let commands: u64 = clients.iter().map(|c| u64::from(c.submitted)).sum();
        report["idleSnapshots"] = json!({"policy":p.layout.idle,"skipped":skipped,
            "submittedInputs":commands,"avoidedInputs":n as u64*u64::from(submitted)-commands});
        report["activeStateHash"] = json!(
            active_hash
                .context("missing active state")?
                .to_hex()
                .as_str()
        );
        report["inputHash"] = json!(inputs.finalize().to_hex().as_str());
        report["traffic"]["peakOneSecondDownKbps"] =
            json!((tick >= HZ).then_some(peak_second as f64 * 0.008));
        report["interest"] = audit.report(broadcast);
        report["assertions"]["interestVerified"] = json!(true);
    } else {
        report["teamSize"] = json!(6);
        if heroes {
            report["example"] = json!("heroes");
            report["mode"] = json!(mode);
            report["heroes"] = json!({"startTick":started,"casts":{"warden":casts[0],"medic":casts[1],"striker":casts[2]}});
        }
    }
    Ok(report)
}

fn team_round(mode: &str, state: &[u8]) -> Result<Value> {
    let kills: [u16; 2] = std::array::from_fn(|team| {
        (team..TEAM_PLAYERS)
            .step_by(2)
            .map(|i| word(state, 10 * i + 7))
            .sum()
    });
    let scores = [word(state, 148), word(state, 150)];
    ensure!(mode != "slayer" || scores == kills, "slayer score mismatch");
    let winner = match state[145] {
        0 => "inProgress",
        1 => "blue",
        2 => "gold",
        3 => "draw",
        _ => anyhow::bail!("invalid winner"),
    };
    Ok(
        json!({"result":winner,"score":scores,"eliminations":kills,"shots":word(state,165),"hits":word(state,167),
            "cartProgress":word(state,162)-200,"contestedTicks":word(state,169),"pickups":word(state,171),"drops":word(state,173),"returns":word(state,175)}),
    )
}

pub fn benchmark(seed: u64, ticks: u32, battle: bool, heroes: bool) -> Result<Value> {
    let clean = Profile {
        uplink_pct: 50,
        max_rewind_ms: 250,
        ..Profile::default()
    };
    let profiles = [
        ("clean", clean),
        (
            "jitter",
            Profile {
                rtt_ms: 80,
                jitter_ms: 15,
                ..clean
            },
        ),
        (
            "impaired",
            Profile {
                rtt_ms: 150,
                jitter_ms: 35,
                uplink_pct: 60,
                loss_pct: 5,
                reorder_pct: 10,
                ..clean
            },
        ),
    ];
    let mut runs = Vec::new();
    let modes: &[&str] = if battle {
        &["royale"]
    } else {
        &["slayer", "ctf", "payload"]
    };
    for &mode in modes {
        for (name, profile) in profiles {
            let mut result = run(mode, seed, profile, ticks, Workload::Play, heroes)
                .with_context(|| format!("{mode} on {name}"))?;
            result["profile"] = json!(name);
            if battle {
                let control = run(mode, seed, profile, ticks, Workload::Broadcast, false)?;
                ensure!(
                    control["stateHash"] == result["stateHash"]
                        && control["inputHash"] == result["inputHash"]
                        && control["ticks"] == result["ticks"]
                        && control["traffic"]["inputBytes"] == result["traffic"]["inputBytes"],
                    "broadcast comparison diverged"
                );
                let ratio = result["traffic"]["snapshotBytes"].as_f64().unwrap()
                    / control["traffic"]["snapshotBytes"].as_f64().unwrap();
                result["interest"]["bandwidthSavingsPct"] = json!(100. * (1. - ratio));
                result["broadcast"] = json!({"stateHash":control["stateHash"],"inputHash":control["inputHash"],"performance":control["performance"],
                    "traffic":control["traffic"],"interest":control["interest"]});
                result["assertions"]["sameWorldAsBroadcast"] = json!(true);
                let continuous = run(mode, seed, profile, ticks, Workload::Continuous, false)?;
                ensure!(
                    continuous["activeStateHash"] == result["activeStateHash"]
                        && continuous["inputTicks"] == result["inputTicks"],
                    "continuous-input comparison diverged"
                );
                let bytes = |report: &Value| -> u64 {
                    ["inputBytes", "snapshotBytes", "webSocketHeaderBytes"]
                        .into_iter()
                        .map(|k| report["traffic"][k].as_u64().unwrap())
                        .sum()
                };
                let regular = bytes(&continuous);
                let actual = bytes(&result);
                result["idleSnapshots"]["framedBytes"] = json!(actual);
                result["idleSnapshots"]["framedSavingsPct"] =
                    json!(100. * (1. - actual as f64 / regular as f64));
                result["continuous"] = json!({"activeStateHash":continuous["activeStateHash"],
                    "ticks":continuous["ticks"],"inputTicks":continuous["inputTicks"],
                    "framedBytes":regular,"traffic":continuous["traffic"],"performance":continuous["performance"]});
                result["assertions"]["sameActiveWorldAsContinuous"] = json!(true);
            }
            runs.push(result);
        }
    }
    Ok(json!({"ok":true,"seed":seed,"tickLimit":ticks,"runs":runs}))
}

pub fn print_matrix(matrix: &Value) {
    let battle = matrix["runs"][0]["example"] == "royale";
    let label = if battle { "100 players" } else { "6v6" };
    println!("{label} · 30 Hz · server work and simulated ACK latency · room payload rates");
    println!(
        "Mode      Network    Ticks  p95 µs  p95 ACK ms    Hz/seat   Up kb/s   Down kb/s   Delta"
    );
    for r in matrix["runs"].as_array().unwrap() {
        let perf = &r["performance"];
        let net = &r["traffic"];
        println!(
            "{:9} {:10} {:5} {:7.1} {:9.1} {:10.1} {:9.1} {:11.1} {:6.1}%",
            r["mode"]
                .as_str()
                .unwrap_or_else(|| r["example"].as_str().unwrap()),
            r["profile"].as_str().unwrap(),
            r["inputTicks"].as_u64().unwrap(),
            perf["stepUs"]["p95"].as_f64().unwrap(),
            perf["ackMs"]["p95"].as_f64().unwrap(),
            perf["snapshotHzPerClient"].as_f64().unwrap(),
            net["upKbps"].as_f64().unwrap(),
            net["downKbps"].as_f64().unwrap(),
            net["snapshotSavingsPct"].as_f64().unwrap()
        );
        if battle {
            println!(
                "  Grid · {:.1} mean opponents · {:.1}% fewer snapshot bytes vs broadcast ({:.1} kb/s)",
                r["interest"]["meanVisible"].as_f64().unwrap(),
                r["interest"]["bandwidthSavingsPct"].as_f64().unwrap(),
                r["broadcast"]["traffic"]["downKbps"].as_f64().unwrap()
            );
            println!(
                "  Idle · {} inputs avoided · {} snapshots skipped · {:.1}% framed bytes saved vs continuous play",
                r["idleSnapshots"]["avoidedInputs"],
                r["idleSnapshots"]["skipped"],
                r["idleSnapshots"]["framedSavingsPct"].as_f64().unwrap()
            );
        }
    }
}

// Reuse the benchmark transport for arbitrary project fixtures. No knowledge
// of a game's command or view format is required for this clean-link check.
pub(super) struct Fixture {
    clients: Vec<Client>,
    steps: Vec<f64>,
}
impl Fixture {
    pub fn join(seats: &mut [Seat], p: &Project) -> Result<Self> {
        let options = Options::for_simulation(
            42,
            Profile {
                uplink_pct: 50,
                max_rewind_ms: 250,
                ..Profile::default()
            },
        );
        Self::join_with(seats, p, options)
    }
    fn join_with(seats: &mut [Seat], p: &Project, options: Options) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let key = token()?;
        let mut clients = Vec::with_capacity(seats.len());
        for id in 0..seats.len() {
            clients.push(Client::join(&listener, key, seats, p, options, id, false)?);
        }
        Ok(Self {
            clients,
            steps: vec![],
        })
    }
    pub fn step(
        &mut self,
        game: &mut Game,
        seats: &mut [Seat],
        tick: u32,
        inputs: &[Vec<u8>],
    ) -> Result<()> {
        for (client, input) in self.clients.iter_mut().zip(inputs) {
            if input.is_empty() {
                continue;
            }
            let mut msg = Vec::with_capacity(5 + input.len());
            msg.push(5);
            msg.extend((client.ack + 1).to_le_bytes());
            msg.extend(input);
            client.traffic.input(msg.len());
            client.ws.send(Message::binary(msg))?;
        }
        let started = Instant::now();
        for (seat, input) in seats.iter_mut().zip(inputs) {
            if !input.is_empty() {
                ensure!(
                    seat.input(tick - 1, &game.layout, false)?,
                    "missing socket input"
                );
                seat.advance(tick - 1);
                ensure!(
                    seat.pending.as_deref() == Some(input),
                    "command failed to reach game"
                );
            }
        }
        game.commit(tick, seats)?;
        self.steps.push(started.elapsed().as_secs_f64() * 1e6);
        for (client, seat) in self.clients.iter_mut().zip(seats) {
            ensure!(seat.socket.is_some(), "seat {} disconnected", client.id);
            let delivered = seat.timeline.as_ref().map_or_else(
                || client.view != seat.view || client.ack != seat.ack,
                |timeline| timeline.last_sent() > client.tick,
            );
            if delivered {
                (client.tick, client.ack) = client.decode(tick, seat.ack)?;
                ensure!(
                    client.view == seat.view,
                    "seat {} diverged at {tick}",
                    client.id
                );
            }
            ensure!(
                client.ack == seat.ack,
                "undelivered ACK at seat {}",
                client.id
            );
            ensure!(
                client.traffic == seat.traffic,
                "traffic mismatch at seat {}",
                client.id
            );
        }
        Ok(())
    }
    // Drive invalid transitions only after the last valid snapshot. No
    // negative test command is allowed to cross the worker boundary.
    pub(super) fn challenge(
        &mut self,
        seats: &mut [Seat],
        p: &Project,
        tick: u32,
        input: &[u8],
    ) -> Result<()> {
        let contract = p.contract();
        let mut wrong = contract.id;
        wrong[0] ^= 1;
        let mut hello = super::hello::Hello {
            contract: Some(wrong),
            attempt: Some([1; 16]),
            sparse: true,
            rematch: false,
            finished: false,
            resume: None,
        };
        for resume in [None, Some((0, [2; 16]))] {
            hello.resume = resume;
            hello.contract = Some(wrong);
            ensure!(
                !hello.matches(contract),
                "P002: incompatible contract accepted"
            );
            hello.contract = None;
            ensure!(
                !contract.required || !hello.matches(contract),
                "P002: missing contract accepted"
            );
        }
        let seat = &mut seats[0];
        let ack = seat.ack;
        for (seq, finished) in [(ack, false), (ack + 1, true), (ack + 2, false)] {
            let mut frame = vec![5];
            frame.extend(seq.to_le_bytes());
            frame.extend(input);
            self.clients[0].ws.send(Message::binary(frame))?;
            let outcome = seat.input(tick, &p.layout, finished);
            if seq == ack + 2 {
                ensure!(outcome.is_err(), "P005: accepted sequence gap");
            } else {
                ensure!(outcome?, "missing negative probe input");
            }
            seat.advance(tick);
            ensure!(
                seat.pending.is_none() && seat.ack == ack,
                "P003/P012: duplicate or post-finish input became executable"
            );
        }
        Ok(())
    }

    pub fn report(&mut self, hz: u8) -> Value {
        let mut total = Traffic::default();
        for c in &self.clients {
            total.add(&c.traffic);
        }
        let mut traffic = total.report(self.steps.len().max(1) as f64 / f64::from(hz.max(1)));
        if hz == 0 || self.steps.is_empty() {
            for key in ["upKbps", "downKbps", "withWebSocketKbps"] {
                traffic[key] = Value::Null;
            }
        }
        json!({"participants":self.clients.len(),"stepUs":(!self.steps.is_empty()).then(||distribution(&mut self.steps,1.)),
            "traffic":traffic,"acks":self.clients.iter().map(|c|c.ack).collect::<Vec<_>>(),
            "allPrivateViewsVerified":true})
    }
}

mod load;
pub use load::{Budgets, load};

/// Decode the actual delivered wire format, independently of the sender.
pub(crate) fn reconstruct(view: &mut Vec<u8>, msg: &[u8]) -> Result<()> {
    ensure!((9..=8201).contains(&msg.len()), "invalid snapshot size");
    match msg[0] {
        3 => {
            view.clear();
            view.extend_from_slice(&msg[9..]);
        }
        4 => {
            ensure!(!view.is_empty(), "delta before baseline");
            let mut at = 9 + view.len().div_ceil(8);
            ensure!(msg.len() >= at, "short mask");
            for (i, byte) in view.iter_mut().enumerate() {
                if msg[9 + i / 8] & (1 << (i % 8)) != 0 {
                    *byte = *msg.get(at).context("missing delta value")?;
                    at += 1;
                }
            }
            ensure!(at == msg.len(), "extra delta fields");
        }
        9 => {
            ensure!((msg.len() - 9).is_multiple_of(3), "truncated sparse patch");
            ensure!(!view.is_empty(), "patch before baseline");
            let mut cursor = 0;
            for field in msg[9..].as_chunks::<3>().0 {
                let i = usize::from(word(field, 0));
                ensure!(i >= cursor && i < view.len(), "invalid sparse index");
                view[i] = field[2];
                cursor = i + 1;
            }
        }
        _ => anyhow::bail!("unexpected message"),
    }

    Ok(())
}
