// SPDX-License-Identifier: MPL-2.0
use crate::{
    audit::Audit,
    combat::{ACTION_SIZE, Action},
    duel::{Checks, TICKS},
    latency::{Path, Profile},
    net::{Peer, Room},
    process::{Game, Worker, check_interrupted},
    replay::{Input, Recording},
    wire::*,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{process::Stdio, thread};

const _: () = assert!(TICKS.is_multiple_of(BATCH as u32));

#[derive(Default)]
struct Traffic {
    snapshots: usize,
    deltas: usize,
    snapshot_bytes: usize,
    receipt_bytes: usize,
    input_bytes: usize,
    refused_writes: usize,
}

fn collect(
    peer: &mut Peer,
    tick: u32,
    traffic: &mut Traffic,
) -> Result<([u8; BATCH], Option<Action>)> {
    let mut frame = peer.read()?;
    if matches!(frame.first(), Some(&FULL) | Some(&DELTA)) {
        peer.send(vec![READ_ONLY])?;
        traffic.refused_writes += 1;
        frame = peer.read()?;
    }
    let size = 5 + BATCH;
    let action = if frame.len() == size + ACTION_SIZE {
        Some(Action::decode(frame[size..].try_into()?)?)
    } else {
        None
    };
    let commands = parse_inputs(
        if action.is_some() {
            &frame[..size]
        } else {
            &frame
        },
        tick,
    )?;
    ensure!(
        commands.iter().all(|b| b & 0x80 == 0),
        "reserved input flag"
    );
    traffic.input_bytes += frame.len();
    Ok((commands, action))
}

fn final_ack(frame: &[u8], expected: &blake3::Hash, last_tick: u32) -> Result<[u32; METRICS]> {
    ensure!(
        frame.len() == 37 + 4 * METRICS && frame[0] == FINISHED && tick(frame)? == last_tick,
        "missing final acknowledgement"
    );
    ensure!(
        &frame[5..37] == expected.as_bytes(),
        "client snapshot history diverged"
    );
    let (words, _) = frame[37..].as_chunks::<4>();
    Ok(std::array::from_fn(|i| u32::from_le_bytes(words[i])))
}

pub fn simulate(seed: u64, profile: Profile, record: Option<&std::path::Path>) -> Result<Value> {
    let delay = profile.interpolation_ticks();
    let (mut game, mut state) =
        Game::launch(seed, profile.max_rewind_ms).context("starting duel game")?;
    let mut trace = record
        .map(|f| Recording::new(f, seed, profile, state))
        .transpose()?;
    let mut room = Room::bind().context("binding loopback WebSocket")?;
    let port = room.port()?;
    let mut workers = Vec::with_capacity(SEATS);
    for seat in 0..SEATS {
        workers.push(Worker::spawn(
            &[
                "__client",
                &port.to_string(),
                &delay.to_string(),
                &profile.wall_error_mm.to_string(),
            ],
            Stdio::null(),
        )?);
        ensure!(
            room.admit()
                .with_context(|| format!("joining seat {seat}"))?,
            "seat refused"
        );
    }
    // Probe the full room through the same public connection path.
    let probe = thread::spawn(move || -> Result<bool> {
        let mut extra = Peer::connect(port)?;
        Ok(extra.read()?[..] == [FULL_ROOM])
    });
    let admitted = room.admit()?;
    let rejected = probe
        .join()
        .map_err(|_| anyhow::anyhow!("admission probe failed"))??;
    ensure!(!admitted && rejected, "third client admitted");

    if profile.disconnect_tick.is_some() {
        room.issue_ticket()?;
    }
    let mut audit = Audit::default();
    let mut traffic = Traffic::default();
    let mut checks = Checks::default();
    let mut simulation = blake3::Hasher::new();
    let mut visible = blake3::Hasher::new();
    let initial = full(0, &state);
    simulation.update(&initial);
    visible.update(&initial);
    for client in &mut room.clients {
        client.send(initial.to_vec())?;
        traffic.snapshots += 1;
        traffic.snapshot_bytes += initial.len();
    }

    let mut paths: [Path; SEATS] = Default::default();
    for path in &mut paths {
        path.start(&state);
    }
    let mut start = 0;
    while paths.iter().any(|path| path.ack < TICKS) {
        check_interrupted()?;
        ensure!(
            start < TICKS + profile.max_delay(),
            "input queue did not drain"
        );
        let mut batch = trace.as_mut().map(Recording::batch);
        if start < TICKS {
            for (seat, client) in room.clients.iter_mut().enumerate() {
                let (commands, action) = collect(client, start, &mut traffic)
                    .with_context(|| format!("seat {seat} input at tick {start}"))?;
                let transit = paths[seat].enqueue(start, commands, action, profile, seed, seat);
                if let Some(b) = batch.as_mut() {
                    b.up[seat] = Some(Input {
                        commands,
                        action,
                        transit,
                    });
                }
            }
        }
        let base = state;
        let mut receipts = [None; SEATS];
        for tick in start + 1..=start + BATCH as u32 {
            let inputs = paths.each_mut().map(|path| path.take(tick));
            let (next, decisions) = game
                .step(tick, inputs)
                .with_context(|| format!("game step at tick {tick}"))?;
            if let Some(b) = batch.as_mut() {
                Recording::step(b, inputs, next, decisions);
            }
            audit.record(tick, &state, &next, inputs, decisions)?;
            for (seat, command) in inputs.iter().enumerate() {
                if let (Some((action, _)), Some(d)) = (command.action, decisions[seat]) {
                    ensure!(
                        receipts[seat].is_none(),
                        "multiple actions per snapshot interval"
                    );
                    receipts[seat] = Some([RECEIPT, action.id, d.verdict as u8]);
                }
            }
            state = next;
            checks
                .observe(tick, &state)
                .with_context(|| format!("assertion at tick {tick}"))?;
            simulation.update(&full(tick, &state));
        }
        start += BATCH as u32;
        visible.update(&full(start, &state));
        let reconnect = profile.resume(start);
        if reconnect {
            room.reconnect()?;
        }
        let done = paths.iter().all(|s| s.ack == TICKS);
        let delta = update(start, &base, &state);
        let keyframe = full(start, &state);
        for (seat, client) in room.clients.iter_mut().enumerate() {
            let path = &mut paths[seat];
            let resume = reconnect && seat == 1;
            let barrier = done || receipts[seat].is_some() || resume;
            let (transit, repair) = path.snapshot(start, state, profile, seed, seat, barrier);
            if let Some(b) = batch.as_mut() {
                b.down[seat] = Some(transit);
                b.reconnect = reconnect;
            }
            let Some(due) = transit.due else {
                client.send(vec![GAP])?;
                continue;
            };
            let frame = if repair || resume {
                &keyframe[..]
            } else {
                &delta
            };
            let mut packet = timed(frame, due, path.ack)?;
            if let Some(receipt) = receipts[seat] {
                packet.splice(..0, receipt);
                traffic.receipt_bytes += receipt.len();
            }
            client.send(packet)?;
            traffic.snapshots += 1;
            traffic.deltas += usize::from(frame[0] == DELTA);
            traffic.snapshot_bytes += frame.len();
        }
    }
    let view_hash = visible.finalize();
    let mut clients = Vec::with_capacity(SEATS);
    for (seat, client) in room.clients.iter_mut().enumerate() {
        let expected = paths[seat].finish();
        client.send(vec![END])?;
        let [
            ack,
            peak,
            replays,
            corrections,
            max_mm,
            max_age,
            interpolated,
            underruns,
        ] = client
            .read()
            .and_then(|frame| final_ack(&frame, &expected, start))
            .with_context(|| format!("final acknowledgement from seat {seat}"))?;
        ensure!(
            ack == TICKS && peak >= BATCH as u32,
            "seat {seat} did not settle"
        );
        if profile.interpolation_ms.is_none() && !profile.faults() {
            ensure!(
                underruns == 0 && interpolated > 0,
                "automatic interpolation failed for seat {seat}"
            );
        }
        if seat == 0 && profile.wall_error_mm > 0 {
            ensure!(corrections > 0, "wall correction missing");
        }
        let path = &paths[seat];
        clients.push(json!({
            "viewHash":expected.to_string(),"lostInputs":path.up.lost,"lostSnapshots":path.down.lost,
            "inputRetries":path.up.retries,"snapshotRetries":path.down.retries,
            "reorderedInputs":path.up.reordered,"reorderedSnapshots":path.down.reordered,
            "staleSnapshots":path.stale,"repairFrames":path.repairs,
            "seat":seat, "acknowledgedInputs":ack,"peakPendingInputs":peak,
            "replayedInputs":replays, "corrections":corrections,
            "maxCorrectionMm":max_mm, "maxAckTicks":max_age,
            "interpolatedFrames":interpolated,"bufferUnderruns":underruns,
            "maxUplinkTicks":path.up.max_ticks, "maxDownlinkTicks":path.down.max_ticks,
            "totalUplinkTicks":path.up.total_ticks, "totalDownlinkTicks":path.down.total_ticks
        }));
    }
    ensure!(traffic.refused_writes == 1, "missing state write probe");
    for worker in &mut workers {
        worker.finish()?;
    }
    game.stop()?;

    if let Some(trace) = trace {
        trace.finish(simulation.finalize())?;
    }
    let round = audit.finish(&state, profile.max_rewind_ms)?;
    let mut assertions = checks.report();
    assertions["thirdClientRejected"] = json!(rejected);
    assertions["stateWriteRejected"] = json!(traffic.refused_writes == 1);
    // Finished is only emitted after local prediction and the remote
    // presentation have converged to the last validated snapshot.
    assertions["bothViewsVerified"] = json!(true);
    assertions["bothClientsSettled"] = json!(true);
    assertions["actionReceiptsVerified"] = json!(true);
    assertions["scoreMatchesEliminations"] = json!(true);
    if profile.disconnect_tick.is_some() {
        assertions["seatResumed"] = json!(true);
    }
    Ok(json!({
        "ok":true, "example":"duel", "seed":seed, "protocol": VERSION,
        "round":round,
        "ticks":start,"inputTicks":TICKS,
        "network":{"uplinkPct":profile.uplink_pct,"lossPct":profile.loss_pct,"reorderPct":profile.reorder_pct,"disconnectTick":profile.disconnect_tick,"rttMs":profile.rtt_ms,"jitterMs":profile.jitter_ms,"interpolationTicks":delay},
        "wallErrorMm":profile.wall_error_mm,"clients":clients, "tickHz":HZ, "snapshotHz": HZ / BATCH as u32,
        "participants":room.clients.len(), "assertions":assertions,
        "stateHash":simulation.finalize().to_hex().as_str(),
        "viewHash":view_hash.to_hex().as_str(),
        "traffic":{
            "snapshotFrames":traffic.snapshots, "deltaFrames":traffic.deltas,
            "snapshotPayloadBytes":traffic.snapshot_bytes,
            "fullSnapshotPayloadBytes":traffic.snapshots * FULL_SIZE,
            "inputPayloadBytes":traffic.input_bytes,
            "receiptBytes":traffic.receipt_bytes,
            "timingBytes":(traffic.snapshots-SEATS)*TIMING_BYTES
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_ack_requires_tick_and_complete_matching_digest() {
        let hash = blake3::hash(b"test");
        let mut frame = vec![FINISHED];
        frame.extend(TICKS.to_le_bytes());
        assert!(final_ack(&frame, &hash, TICKS).is_err());
        frame.extend(hash.as_bytes());
        frame.extend([0; METRICS * 4]);
        final_ack(&frame, &hash, TICKS).unwrap();
        frame[1] ^= 1;
        assert!(final_ack(&frame, &hash, TICKS).is_err());
        frame[1] ^= 1;
        frame[5] ^= 1;
        assert!(final_ack(&frame, &hash, TICKS).is_err());
    }
}
