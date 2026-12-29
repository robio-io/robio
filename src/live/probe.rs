// SPDX-License-Identifier: MPL-2.0
//! Engine-owned traffic. A project can declare its grammar but cannot supply a verdict.
use super::*;
use crate::conformance::Binding;

pub(crate) fn protocol_probe(
    root: &Path,
    p: &project::Project,
    actions: &[Binding],
) -> Result<Value> {
    let mut seats: Vec<_> = (0..p.seats).map(|_| Seat::default()).collect();
    let launch = || Game::launch(root, p, Some(Limits::default()));
    let mut game = launch()?;
    let mut replay = launch()?;
    game.commit(0, &mut seats)?;
    replay.request.clone_from(&game.request);
    replay.exchange()?;
    compare(&seats, &replay, 0)?;
    let mut peers = scrimmage::Fixture::join(&mut seats, p)?;
    // For each declared binding replay exactly the same prefix in a
    // separate worker. Only replace this press with its neutral release.
    // A working movement key must never mask a worker that ignores fire.
    let mut history = vec![game.request.clone()];
    let mut shadow = None;
    let mut effects = 0;
    let mut restored = false;
    let mut last = 0;
    let mut code = vec![1];
    // Without a declared grammar, never guess an opaque worker's legal payload.
    // Exercise the transport separately, then use its scenario for gameplay.
    if let Some(record) = &p.layout.input {
        let samples = [record.sample(false), record.sample(true)];
        code.clone_from(&samples[0]);
        let ticks = if actions.is_empty() {
            4
        } else {
            actions.len() as u32 * 2
        };
        for tick in 1..=ticks {
            if game.finished {
                break;
            }
            let mut inputs: Vec<_> = (0..p.seats)
                .map(|i| samples[(i as usize + tick as usize) % 2].clone())
                .collect();
            let action = actions.get((tick - 1) as usize / 2);
            if let Some(a) = action {
                inputs.fill(a.release.clone());
                if tick % 2 == 1 {
                    inputs[0].clone_from(&a.press);
                    let mut control = launch()?;
                    for prior in &history {
                        control.request.clone_from(prior);
                        control.exchange()?;
                    }
                    compare(&seats, &control, tick - 1)?;
                    shadow = Some(control);
                }
            }
            for input in &inputs {
                p.layout.input(input)?;
            }
            peers.step(&mut game, &mut seats, tick, &inputs)?;
            last = tick;
            ensure!(
                seats.iter().all(|s| s.ack == tick),
                "P005: missing command acknowledgement"
            );
            // Recreate the worker frame from the intended seat order independently
            // of the live serializer. A misplaced action must fail even on a shared view.
            let frame = |neutral: Option<&[u8]>| {
                let mut bytes = tick.to_le_bytes().to_vec();
                bytes.push(p.seats);
                if p.presence {
                    bytes.extend(
                        &(u128::MAX >> (128 - p.seats)).to_le_bytes()
                            [..usize::from(p.seats).div_ceil(8)],
                    );
                }
                for input in &inputs {
                    let data = neutral.unwrap_or(input);
                    bytes.extend((data.len() as u16).to_le_bytes());
                    if p.protocol == 2 {
                        bytes.extend([0; 3]);
                    }
                    bytes.extend(data);
                }
                bytes
            };
            replay.request = frame(None);
            ensure!(
                game.request == replay.request,
                "P004: wrong actor or command at tick {tick}"
            );
            replay.exchange()?;
            compare(&seats, &replay, tick)?;
            if let Some(a) = action {
                history.push(replay.request.clone());
                if let Some(control) = shadow.as_mut() {
                    control.request = frame(Some(&a.release));
                    control.exchange()?;
                    if seats.iter().zip(&control.views).any(|(s, v)| s.view != *v) {
                        effects += 1;
                        shadow = None;
                    } else {
                        ensure!(
                            tick % 2 == 1 && !control.finished && !game.finished,
                            "P004: {} had no observable effect compared with neutral input",
                            a.code
                        );
                    }
                }
            }
            if tick == 1 && p.checkpoint.is_some() && !game.finished {
                let blob = game.save_game(tick)?;
                replay = launch()?;
                replay.load_game(tick, &blob)?;
                restored = true;
            }
        }
        ensure!(last > 0, "P012: game ended before accepting any command");
    }
    ensure!(
        effects == actions.len(),
        "P004: match ended before all control effects could be checked"
    );
    peers.challenge(&mut seats, p, last, &code)?;
    Ok(
        json!({"ticks":last,"input":if p.layout.input.is_some() {"layout"} else {"transport-only"},
        "checkpoint":restored,"actionEffect":effects>0,"effects":effects,"wire":["P002","P003","P005","P010","P012"],
        "replay":last>0,"actor":last>0}),
    )
}

fn compare(seats: &[Seat], game: &Game, tick: u32) -> Result<()> {
    ensure!(
        seats.iter().zip(&game.views).all(|(s, v)| s.view == *v),
        "P009: replay or checkpoint diverged at tick {tick}"
    );
    Ok(())
}

/// Only the canonical Fluxyard module has these exact pose semantics.
#[cfg(feature = "wasm")]
pub(crate) fn bot_handoff(root: &Path, p: &project::Project) -> Result<()> {
    let mut game = Game::launch(root, p, Some(Limits::default()))?;
    let seats: Vec<_> = (0..p.seats).map(|_| Seat::default()).collect();
    let all = u128::MAX >> (128 - p.seats);
    let grace = u32::from(p.tick_hz) * 3;
    let leave = grace + 3;
    let handoff = leave + grace;
    let mut initial = Vec::new();
    let mut resumed = Vec::new();
    for tick in 0..=handoff + 5 {
        let mask = if tick == 0 {
            0
        } else if (leave..=handoff).contains(&tick) {
            all - 1
        } else {
            all
        };
        game.encode_mask(tick, &seats, mask);
        game.exchange()?;
        let pose = game.views[0].get(..6).context("P011: missing pose")?;
        if tick == 0 {
            initial.extend_from_slice(pose);
        }
        if tick < handoff {
            ensure!(
                pose == initial,
                "P011: bot controlled a silent or reserved seat at tick {tick}"
            );
        }
        if tick == handoff {
            ensure!(
                pose != initial,
                "P011: bot failed to take an abandoned seat"
            );
            resumed.extend_from_slice(pose);
        }
        if tick > handoff {
            ensure!(pose == resumed, "P011: bot retained a rejoined seat");
        }
    }
    Ok(())
}

/// Advance the actual worker at its own clock, without waiting for wall time.
/// Keep seats human but silent. The finish predicate must agree for all views.
pub(crate) fn completion(
    root: &Path,
    p: &project::Project,
    neutral: &[u8],
    fps_seconds: Option<u32>,
) -> Result<Value> {
    if p.layout.finish.is_none() {
        ensure!(
            fps_seconds.is_none(),
            "P012: the FPS requires a finish condition"
        );
        return Ok(json!({"mode":"continuous"}));
    }
    let mut game = Game::launch(root, p, Some(Limits::default()))?;
    let mut seats: Vec<_> = (0..p.seats).map(|_| Seat::default()).collect();
    game.commit(0, &mut seats)?;
    ensure!(!game.finished, "P012: finished before joining");
    let mut peers = scrimmage::Fixture::join(&mut seats, p)?;
    let seconds = fps_seconds.unwrap_or(90);
    let bound = seconds * u32::from(p.tick_hz);
    for seat in &mut seats {
        seat.pending = Some(Bytes::copy_from_slice(neutral));
    }
    for tick in 1..=bound {
        process::check_interrupted()?;
        game.encode(tick, &seats);
        game.exchange()?;
        if game.finished {
            if fps_seconds.is_some() {
                ensure!(
                    tick == bound
                        && game
                            .views
                            .iter()
                            .all(|v| v.get(usize::from(p.seats) * 12 + 1) == Some(&3)),
                    "P012: expected a draw after {seconds} seconds of idle play"
                );
            }
            for seat in &mut seats {
                seat.pending = None;
            }
            peers.challenge(&mut seats, p, tick, neutral)?;
            return Ok(json!({"mode":"terminal","tick":tick,"lateInputRejected":true}));
        }
    }
    anyhow::bail!("P012: no completion within {seconds} seconds of simulated play")
}

/// Compare a private action against the same history with a neutral command.
/// Public effects may propagate, another player's inventory may not.
pub(crate) fn privacy(
    root: &Path,
    p: &project::Project,
    actions: &[Binding],
    fields: &[String],
    loadout: bool,
) -> Result<Value> {
    if fields.is_empty() {
        return Ok(json!({"mode":"shared"}));
    }
    let view = p
        .layout
        .view
        .as_ref()
        .context("missing private view layout")?;
    let mut comparisons = 0;
    for actor in 0..2 {
        let mut observed = vec![false; fields.len()];
        let mut control = Game::launch(root, p, Some(Limits::default()))?;
        let mut game = Game::launch(root, p, Some(Limits::default()))?;
        let mut seats: Vec<_> = (0..p.seats).map(|_| Seat::default()).collect();
        let mask = u128::MAX >> (128 - p.seats);
        for tick in 0..=actions.len() * 2 {
            let action = tick.checked_sub(1).map(|n| &actions[n / 2]);
            seats[actor].pending = action.map(|a| Bytes::copy_from_slice(&a.release));
            control.encode_mask(tick as u32, &seats, if tick == 0 { 0 } else { mask });
            control.exchange()?;
            if tick % 2 == 1 {
                seats[actor].pending = Some(Bytes::copy_from_slice(&action.unwrap().press));
            }
            game.encode_mask(tick as u32, &seats, if tick == 0 { 0 } else { mask });
            game.exchange()?;
            for (id, (a, b)) in game.views.iter().zip(&control.views).enumerate() {
                if loadout {
                    ensure!(
                        view.scalar("owner", a)? == id as i64,
                        "P004: incorrect inventory owner"
                    );
                }
                for (index, field) in fields.iter().enumerate() {
                    let same = view.field_bytes(field, a)? == view.field_bytes(field, b)?;
                    if id == actor {
                        observed[index] |= !same;
                    } else {
                        ensure!(same, "P004: private action changed another seat's {field}");
                        comparisons += 1;
                    }
                }
            }
        }
        for (field, changed) in fields.iter().zip(observed) {
            ensure!(
                changed,
                "P004: no tested action exercised seat {actor}'s {field}"
            );
        }
    }
    Ok(json!({"mode":"private","comparisons":comparisons}))
}
