// SPDX-License-Identifier: MPL-2.0
//! An opaque schedule for v2. Clients know neither a game's rules nor the
//! authoritative clock. Keep only digests in the retrospective verifier.
use super::{Fixture, Game, Options, Seat, Traffic, check_interrupted, distribution, project};
use crate::{
    live::{Case, INPUT},
    process,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::VecDeque, path::Path, time::Instant};
use tungstenite::Message;

#[derive(Default)]
struct Probe {
    submitted: u32,
    inflight: VecDeque<u32>,
    sent: VecDeque<Instant>,
    frames: VecDeque<(u32, u32, blake3::Hash)>,
}

// Ack ages are integral virtual ticks. This histogram stays bounded even
// when the schedule sends to all 128 seats on every tick.
fn latency(hist: &[u32], hz: u32) -> Value {
    let total: u64 = hist.iter().copied().map(u64::from).sum();
    if total == 0 {
        return Value::Null;
    }
    let ms = 1000. / f64::from(hz);
    let quantile = |pct: u64| {
        let mut sum = 0;
        for (i, &count) in hist.iter().enumerate() {
            sum += u64::from(count);
            if sum * 100 >= pct * total {
                return i as f64 * ms;
            }
        }
        unreachable!()
    };
    let weighted: u64 = hist
        .iter()
        .enumerate()
        .map(|(i, &n)| i as u64 * u64::from(n))
        .sum();
    json!({"count":total,"p50":quantile(50),"p95":quantile(95),"p99":quantile(99),"max":quantile(100),"mean":weighted as f64*ms/total as f64})
}

#[derive(clap::Args, Default, Clone, Copy, PartialEq)]
pub struct Budgets {
    /// Fail when measured server p95 exceeds this many microseconds.
    #[arg(long)]
    pub max_p95_us: Option<u32>,
    /// Fail when aggregate mean snapshot traffic exceeds this many kb/s.
    #[arg(long)]
    pub max_down_kbps: Option<u32>,
    /// Fail if sampled game process RSS exceeds this many MiB or is unavailable.
    #[arg(long)]
    pub max_worker_rss_mib: Option<u32>,
}

pub fn load(
    root: &Path,
    file: &Path,
    limit: Option<u32>,
    network: Options,
    budgets: Budgets,
    restricted: bool,
    paced: bool,
) -> Result<Value> {
    let Budgets {
        max_p95_us: max_us,
        max_down_kbps: max_down,
        max_worker_rss_mib: max_rss_mib,
    } = budgets;
    let p = project::load(root)?;
    ensure!(
        p.protocol == 2,
        "load requires a v2 project. Use test --wire for event-driven games"
    );
    let hz = u32::from(p.tick_hz);
    let count = usize::from(p.seats);
    let cases: Vec<Case> =
        serde_json::from_slice(&project::read_bounded(&root.join(file), 1024 * 1024)?)?;
    let period = cases.last().context("empty input schedule")?.tick;
    ensure!(
        (1..=36000).contains(&period) && cases.windows(2).all(|c| c[0].tick < c[1].tick),
        "use increasing ticks with last tick in 1..36000"
    );
    let mut schedule = vec![&[][..]; period as usize + 1];
    for case in &cases {
        ensure!(
            case.inputs.len() <= count
                && (case.tick != 0 || case.inputs.is_empty())
                && case.inputs.iter().all(|i| i.len() <= INPUT),
            "bad input at tick {}",
            case.tick
        );
        schedule[case.tick as usize] = case.inputs.as_slice();
    }
    let limit = limit.unwrap_or(period);
    process::trap_signals()?;
    let mut seats: Vec<_> = (0..count).map(|_| Seat::default()).collect();
    let mut game = Game::launch(root, &p, restricted.then(process::worker::Limits::default))?;
    game.commit(0, &mut seats)?;
    let mut fixture = Fixture::join_with(&mut seats, &p, network)?;
    let mut probes: Vec<Probe> = (0..count).map(|_| Probe::default()).collect();
    let mut hist = vec![0; (4 * hz + 8) as usize];
    let mut digest = blake3::Hasher::new();
    let mut tick = 0;
    let initial = game.worker.usage();
    let mut peak_rss = initial.map(|s| s.resident_bytes);
    let mut samples = u32::from(initial.is_some());
    let mut missed = u32::from(initial.is_none());
    let mut last = initial;
    let mut wall_ack = Vec::new();
    let mut phases: [Vec<f64>; 4] = std::array::from_fn(|_| Vec::with_capacity(limit as usize));
    let mut widest = [0u32; 4];
    let start = Instant::now();
    let wait_until = |ticks: f64| {
        let deadline = start + std::time::Duration::from_secs_f64(ticks / f64::from(hz));
        crate::pacing::wait_until(deadline);
        deadline
    };
    let mut peak = 0;
    let mut down = vec![0; hz as usize];
    loop {
        check_interrupted()?;
        ensure!(
            tick < limit + 3 * hz + 4,
            "acknowledgement deadline exceeded"
        );
        let active = tick < limit;
        let inputs = if active {
            schedule[(1 + tick % period) as usize]
        } else {
            &[]
        };
        if paced {
            // Sweep send phase across the tick, using identical phases for repeated runs.
            wait_until(f64::from(tick) + f64::from((tick * 37) % 101) / 101.);
        }
        for ((client, probe), data) in fixture.clients.iter_mut().zip(&mut probes).zip(inputs) {
            if data.is_empty() {
                continue;
            }
            probe.submitted += 1;
            probe.inflight.push_back(tick);
            let mut msg = Vec::with_capacity(data.len() + 5);
            msg.push(5);
            msg.extend(probe.submitted.to_le_bytes());
            msg.extend(data);
            client.traffic.input(msg.len());
            if paced {
                probe.sent.push_back(Instant::now());
            }
            client.ws.send(Message::binary(msg))?;
        }
        let deadline = if paced {
            wait_until(f64::from(tick + 1))
        } else {
            start
        };
        let work = Instant::now();
        for (id, s) in seats.iter_mut().enumerate() {
            if inputs.get(id).is_some_and(|v| !v.is_empty()) {
                ensure!(
                    s.input(tick, &p.layout, false)?,
                    "missing input for seat {id}"
                );
            }
            s.advance(tick);
        }
        tick += 1;
        let read = Instant::now();
        game.encode(tick, &seats);
        game.exchange()
            .with_context(|| format!("load tick {tick}"))?;
        let simulated = Instant::now();
        game.publish(tick, &mut seats, false);
        let sent = Instant::now();
        if active {
            let step = (sent - work).as_secs_f64() * 1e6;
            fixture.steps.push(step);
            let costs = [
                if paced {
                    work.saturating_duration_since(deadline).as_secs_f64() * 1e6
                } else {
                    0.
                },
                (read - work).as_secs_f64() * 1e6,
                (simulated - read).as_secs_f64() * 1e6,
                (sent - simulated).as_secs_f64() * 1e6,
            ];
            for (samples, v) in phases.iter_mut().zip(costs) {
                samples.push(v);
            }
            if step > 1e6 / f64::from(hz) {
                let largest = (1..4)
                    .max_by(|&i, &j| costs[i].total_cmp(&costs[j]))
                    .unwrap();
                widest[largest] += 1;
            }
        }
        let mut complete = tick >= limit;
        let mut bytes = 0;
        for ((s, c), probe) in seats.iter().zip(&mut fixture.clients).zip(&mut probes) {
            ensure!(s.socket.is_some(), "seat {} disconnected", c.id);
            let hash = blake3::hash(&s.view);
            digest.update(hash.as_bytes());
            if probe.frames.len() > hz as usize {
                probe.frames.pop_front();
            }
            probe.frames.push_back((tick, s.ack, hash));
            let sent = s.timeline.as_ref().unwrap().last_sent();
            if sent > c.tick {
                let index = probe
                    .frames
                    .len()
                    .checked_sub(1 + (tick - sent) as usize)
                    .context("view history exhausted")?;
                let (revision, expected, hash) = probe.frames[index];
                let (actual, ack) = c.decode(revision, expected)?;
                ensure!(
                    blake3::hash(&c.view) == hash,
                    "seat {} private view mismatch at {actual}",
                    c.id
                );
                for _ in c.ack..ack {
                    if paced {
                        wall_ack.push(
                            probe
                                .sent
                                .pop_front()
                                .context("missing send time")?
                                .elapsed()
                                .as_secs_f64()
                                * 1e3,
                        );
                    }
                    let when = probe.inflight.pop_front().context("unexpected ACK")?;
                    *hist.get_mut((tick - when) as usize).context("late ACK")? += 1;
                }
                c.tick = actual;
                c.ack = ack;
            }
            bytes += c.traffic.down;
            complete &= c.ack == probe.submitted && c.tick >= limit;
        }
        let previous = &mut down[(tick % hz) as usize];
        if tick >= hz {
            peak = peak.max(bytes - *previous);
        }
        *previous = bytes;
        if complete || tick.is_multiple_of(hz) {
            last = game.worker.usage();
            if let Some(sample) = last {
                samples += 1;
                peak_rss = Some(sample.resident_bytes.max(peak_rss.unwrap_or(0)));
            } else {
                missed += 1;
            }
        }
        if complete {
            break;
        }
    }
    let elapsed = start.elapsed().as_secs_f64();
    let measured = (!wall_ack.is_empty()).then(|| distribution(&mut wall_ack, 1.));
    let [wake, receive, exchange, publish] = phases.each_mut().map(|v| distribution(v, 1.));
    let seconds = tick as f64 / f64::from(hz);
    let mut traffic = Traffic::default();
    let mut players = Vec::new();
    for (s, c) in seats.iter().zip(&fixture.clients) {
        ensure!(c.traffic == s.traffic, "traffic mismatch at seat {}", c.id);
        traffic.add(&c.traffic);
        players.push(
            json!({"seat":c.id,"acknowledgedInputs":c.ack,"lastViewTick":c.tick,
            "traffic":c.traffic.report(seconds),"link":s.timeline.as_ref().unwrap().stats()}),
        );
    }
    let budget = 1e6 / f64::from(hz);
    let misses = fixture.steps.iter().filter(|&&v| v > budget).count();
    let perf = distribution(&mut fixture.steps, 1.);
    let rates = traffic.report(seconds);
    let mut violations = Vec::new();
    if max_us.is_some_and(|v| perf["p95"].as_f64().unwrap() > f64::from(v)) {
        violations.push("max_p95_us");
    }
    if max_down.is_some_and(|v| rates["downKbps"].as_f64().unwrap() > f64::from(v)) {
        violations.push("max_down_kbps");
    }
    if let Some(max) = max_rss_mib {
        if missed > 0 {
            violations.push("worker_rss_unavailable");
        }
        if peak_rss.is_some_and(|v| v > u64::from(max) << 20) {
            violations.push("max_worker_rss_mib");
        }
    }
    let cpu = initial
        .zip(last)
        .and_then(|(start, end)| end.cpu_micros.checked_sub(start.cpu_micros));
    Ok(
        json!({"ok":violations.is_empty(),"code":if violations.is_empty(){"passed"}else{"budget_exceeded"},"violations":violations,
        "contractId":p.contract().hex(),"participants":count,"workerIsolation":p.isolated(),"tickHz":hz,"inputTicks":limit,"period":period,"ticks":tick,
        "network":network.report(p.tick_hz),"idleSnapshots":p.layout.idle,"traffic":rates,"clients":players,
        "workerUsage":{"samples":samples,"missedSamples":missed,"sampledMaxResidentBytes":peak_rss,
        "cpuMicros":cpu,"residentBytes":last.map(|s| s.resident_bytes)},
        "performance":{"simulatedSeconds":seconds,"wallSeconds":elapsed,"paced":paced,"wallAckMs":measured,
            "peakOneSecondDownKbps":(tick>=hz).then_some(peak as f64*0.008),
            "phasesUs":{"wakeLate":wake,"receive":receive,"exchange":exchange,"publish":publish},
            "largestPhaseOnMiss":{"receive":widest[1],"exchange":widest[2],"publish":widest[3]},
            "stepUs":perf,"ackMs":latency(&hist,hz),"budgetUs":budget,"overBudgetTicks":misses},
        "trajectoryHash":digest.finalize().to_string(),
        "assertions":{"allInputsAcknowledged":true,"allDeliveredViewsVerified":true,
                      "trafficVerified":true,"scenarioExpectationsChecked":false}}),
    )
}
