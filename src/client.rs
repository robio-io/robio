// SPDX-License-Identifier: MPL-2.0
use crate::{
    combat::{Life, Verdict},
    duel::{self, Player, TICKS},
    net::Peer,
    sync::{Prediction, Remote},
    wire::*,
};
use anyhow::{Result, ensure};
use std::collections::VecDeque;
use tungstenite::Bytes;

struct Delivery {
    due: u32,
    ack: u32,
    snapshot: Bytes,
    receipt: Option<(u8, Verdict)>,
}

// Received packets stay opaque until their scheduled virtual delivery tick.
// Prediction and rendering never read ahead into queued snapshots.
struct View {
    seat: usize,
    queue: VecDeque<Delivery>,
    pending_actions: VecDeque<(u32, u8)>,
    confirmed: State,
    confirmed_tick: u32,
    history: blake3::Hasher,
    local: Prediction,
    remote: Remote,
    rendered: Player,
}

impl View {
    fn new(seat: usize, initial: State, delay: u32, wall_error_mm: u16) -> Self {
        let mut history = blake3::Hasher::new();
        history.update(&full(0, &initial));
        let other = Player::from_state(&initial, 1 - seat);
        Self {
            seat,
            queue: VecDeque::new(),
            pending_actions: VecDeque::new(),
            confirmed: initial,
            confirmed_tick: 0,
            history,
            local: Prediction::new(
                Player::from_state(&initial, seat),
                if seat == 0 { wall_error_mm } else { 0 },
            ),
            remote: Remote::new(other, delay),
            rendered: other,
        }
    }

    fn enqueue(&mut self, bytes: Bytes, now: u32) -> Result<()> {
        let (receipt, bytes) = match bytes.as_ref() {
            [RECEIPT, id, code, ..] => (Some((*id, Verdict::try_from(*code)?)), bytes.slice(3..)),
            _ => (None, bytes),
        };
        let (due, ack) = timing(&bytes, now)?;
        let index = self.queue.partition_point(|d| d.due <= due);
        self.queue.insert(
            index,
            Delivery {
                due,
                ack,
                receipt,
                snapshot: bytes.slice(..bytes.len() - TIMING_BYTES),
            },
        );
        Ok(())
    }

    fn advance(&mut self, now: u32) -> Result<()> {
        while let Some(d) = self.queue.pop_front_if(|d| d.due <= now) {
            let tick = tick(&d.snapshot)?;
            if tick <= self.confirmed_tick {
                ensure!(d.receipt.is_none(), "stale receipt");
                continue;
            }
            ensure!(
                d.snapshot[0] == FULL || tick == self.confirmed_tick + BATCH as u32,
                "missing delta base"
            );
            let state = decode(&d.snapshot, tick, Some(&self.confirmed))?;

            let expected = self.pending_actions.pop_front_if(|(seq, _)| *seq <= d.ack);
            ensure!(
                expected.map(|(_, id)| id) == d.receipt.map(|(id, _)| id),
                "missing or mismatched action receipt"
            );
            if let Some((_, verdict)) = d.receipt {
                let old = Life::read(&self.confirmed, 1 - self.seat);
                let new = Life::read(&state, 1 - self.seat);
                if old.generation == new.generation {
                    ensure!(
                        (verdict == Verdict::Hit) == (old.hp > new.hp),
                        "action receipt disagrees with health"
                    );
                }
            }
            let prior = Life::read(&self.confirmed, self.seat);
            let life = Life::read(&state, self.seat);
            let pose = Player::from_state(&state, self.seat);
            let over =
                (0..SEATS).any(|seat| Life::read(&state, seat).score >= crate::combat::LIMIT);
            if prior.generation != life.generation || prior.alive() != life.alive() || over {
                self.local.reset_life(pose, life.alive() && !over);
            }
            self.local.reconcile(now, d.ack, pose)?;
            let other = Life::read(&state, 1 - self.seat);
            self.remote.push(
                tick,
                Player::from_state(&state, 1 - self.seat),
                other.generation,
                other.alive(),
            )?;
            self.history.update(&full(tick, &state));
            self.confirmed = state;
            self.confirmed_tick = tick;
        }
        self.rendered = self.remote.sample(now);
        Ok(())
    }

    fn finish(mut self, last_tick: u32, delay: u32) -> Result<Vec<u8>> {
        let last_due = self.queue.back().map_or(last_tick, |d| d.due);
        for now in last_tick + 1..=last_due.max(last_tick + delay) {
            self.advance(now)?;
        }
        ensure!(self.pending_actions.is_empty(), "unresolved actions");
        ensure!(
            self.confirmed_tick == last_tick && self.local.ack == TICKS && self.local.settled(),
            "unconfirmed inputs"
        );
        ensure!(
            self.local.player == Player::from_state(&self.confirmed, self.seat),
            "prediction diverged"
        );
        ensure!(
            self.rendered == Player::from_state(&self.confirmed, 1 - self.seat),
            "remote view diverged"
        );
        let stats: [u32; METRICS] = [
            self.local.ack,
            self.local.peak_pending,
            self.local.replayed,
            self.local.corrections,
            self.local.max_correction_mm,
            self.local.max_ack_ticks,
            self.remote.interpolated,
            self.remote.underruns,
        ];
        let mut done = vec![FINISHED];
        done.extend(last_tick.to_le_bytes());
        done.extend(self.history.finalize().as_bytes());
        for value in stats {
            done.extend(value.to_le_bytes());
        }
        Ok(done)
    }
}

pub fn run(port: u16, delay: u32, wall_error_mm: u16) -> Result<()> {
    ensure!(
        delay <= 2 * HZ && wall_error_mm <= 1000,
        "invalid client settings"
    );
    let mut peer = Peer::connect(port)?;
    let welcome = peer.read()?;
    ensure!(
        welcome.len() == 5
            && welcome[..2] == [WELCOME, VERSION]
            && welcome[3..] == [HZ as u8, BATCH as u8],
        "invalid welcome"
    );
    let seat = welcome[2] as usize;
    ensure!(seat < SEATS, "invalid seat");
    let mut baseline = peer.read()?;
    let mut ticket = None;
    if baseline.len() == 17 && baseline[0] == TICKET {
        ticket = Some(baseline.slice(1..));
        baseline = peer.read()?;
    }
    let initial = decode(&baseline, 0, None)?;
    let mut view = View::new(seat, initial, delay, wall_error_mm);
    if seat == 0 {
        let mut forged = initial;
        forged[0] = 30_000;
        peer.send(full(0, &forged).to_vec())?;
        ensure!(
            peer.read()?[..] == [READ_ONLY],
            "server accepted a state write"
        );
    }

    let mut start = 0;
    loop {
        let end = start + BATCH as u32;
        if start < TICKS {
            let commands = std::array::from_fn(|i| duel::script(seat, start + 1 + i as u32));
            // The fixture has a pre-scripted batch. Schedule it at 'start',
            // then predict each tick before consuming its server response.
            let mut frame = inputs(start, commands).to_vec();
            let life = Life::read(&view.confirmed, seat);
            if let Some(action) = duel::interaction(
                seat,
                start,
                view.rendered,
                life.generation,
                view.remote.generation(),
            ) {
                frame.extend(action.encode());
                view.pending_actions.push_back((start + 1, action.id));
            }
            peer.send(frame)?;
            for (i, command) in commands.iter().enumerate() {
                view.local
                    .predict(if Life::read(&view.confirmed, seat).alive() {
                        *command
                    } else {
                        0
                    });
                let now = start + 1 + i as u32;
                if now == 1 {
                    ensure!(
                        view.local.player != Player::from_state(&initial, seat),
                        "local input had no effect before the first snapshot"
                    );
                }
                if now < end {
                    view.advance(now)?;
                }
            }
        }
        let mut frame = peer.read()?;
        if frame[..] == [RECONNECT] {
            let key = ticket
                .take()
                .ok_or_else(|| anyhow::anyhow!("no resume ticket"))?;
            drop(peer);
            peer = Peer::open(port, [&[RESUME, VERSION, seat as u8][..], &key].concat())?;
            let rotated = peer.read()?;
            ensure!(
                rotated.len() == 17 && rotated[0] == TICKET && rotated[1..] != key[..],
                "ticket not rotated"
            );
            ticket = Some(rotated.slice(1..));
            frame = peer.read()?;
            ensure!(
                frame.first() == Some(&FULL)
                    || (frame.first() == Some(&RECEIPT) && frame.get(3) == Some(&FULL)),
                "resume needs full state"
            );
        }
        if frame[..] == [END] {
            ensure!(start >= TICKS, "premature end");
            return peer.send(view.finish(start, delay)?);
        }
        // No new local inputs during the final server drain.
        if start >= TICKS {
            for now in start + 1..end {
                view.advance(now)?;
            }
        }
        if frame[..] != [GAP] {
            view.enqueue(frame, end)?;
        }
        view.advance(end)?;
        start = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_delta_stays_invisible_then_drives_remote_presentation() -> Result<()> {
        let mut initial = State::default();
        Life::default().write(&mut initial, 1);
        let mut next = initial;
        next[6] = 150;
        let mut view = View::new(0, initial, 5, 0);
        let frame = timed(&update(3, &initial, &next), 5, 0)?;
        view.enqueue(frame.into(), 3)?;
        view.advance(4)?;
        assert_eq!(view.confirmed, initial);
        view.advance(5)?;
        assert_eq!(view.confirmed, next);
        assert_eq!(view.rendered, Player::default());
        view.advance(6)?;
        assert_eq!(view.rendered.distance_mm(Player::default()), 50);
        view.advance(7)?;
        assert_eq!(view.rendered.distance_mm(Player::default()), 100);
        view.advance(8)?;
        assert_eq!(view.rendered, Player::from_state(&next, 1));
        Ok(())
    }
}
