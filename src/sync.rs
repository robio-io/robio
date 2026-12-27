// SPDX-License-Identifier: MPL-2.0
//! Client presentation state is deliberately separate from the delta baseline.
use crate::duel::{MAX_X, Player};
use anyhow::{Result, ensure};
use std::collections::VecDeque;

pub struct Prediction {
    pub player: Player,
    pending: VecDeque<u8>,
    wall: i16,
    active: bool,
    pub ack: u32,
    pub peak_pending: u32,
    pub replayed: u32,
    pub corrections: u32,
    pub max_correction_mm: u32,
    pub max_ack_ticks: u32,
}

impl Prediction {
    pub fn new(player: Player, wall_error_mm: u16) -> Self {
        Self {
            player,
            active: true,
            wall: MAX_X + wall_error_mm as i16,
            pending: VecDeque::new(),
            ack: 0,
            peak_pending: 0,
            replayed: 0,
            corrections: 0,
            max_correction_mm: 0,
            max_ack_ticks: 0,
        }
    }

    pub fn predict(&mut self, command: u8) {
        self.pending.push_back(command);
        self.peak_pending = self.peak_pending.max(self.pending.len() as u32);
        if self.active {
            self.player.step(command, self.wall);
        }
    }

    // Preserve the sequence count, but never replay pre-elimination commands
    // across an authoritative life boundary or a completed round.
    pub fn reset_life(&mut self, pose: Player, active: bool) {
        self.player = pose;
        self.active = active;
        for command in &mut self.pending {
            *command = 0;
        }
    }

    pub fn reconcile(&mut self, now: u32, ack: u32, confirmed: Player) -> Result<()> {
        ensure!(
            (self.ack..=self.ack + self.pending.len() as u32).contains(&ack),
            "input acknowledgement outside prediction window"
        );
        if ack > self.ack {
            // Oldest newly acknowledged input was predicted at tick old_ack + 1.
            self.max_ack_ticks = self.max_ack_ticks.max(now - (self.ack + 1));
        }
        self.pending.drain(..(ack - self.ack) as usize);
        self.ack = ack;
        if confirmed.at_wall() {
            // The optional test bias lasts only until the server confirms contact.
            self.wall = MAX_X;
        }
        let before = self.player;
        self.player = confirmed;
        if !self.active {
            return Ok(());
        }
        for &command in &self.pending {
            self.player.step(command, self.wall);
        }
        self.replayed += self.pending.len() as u32;
        if before != self.player {
            self.corrections += 1;
            self.max_correction_mm = self.max_correction_mm.max(before.distance_mm(self.player));
        }
        Ok(())
    }

    pub fn settled(&self) -> bool {
        self.pending.is_empty()
    }
}

pub struct Remote {
    samples: VecDeque<(u32, Player, u8, bool)>,
    delay: u32,
    pub interpolated: u32,
    pub underruns: u32,
}

impl Remote {
    pub fn new(initial: Player, delay: u32) -> Self {
        Self {
            samples: VecDeque::from([(0, initial, 1, true)]),
            delay,
            interpolated: 0,
            underruns: 0,
        }
    }

    pub fn push(&mut self, tick: u32, player: Player, generation: u8, alive: bool) -> Result<()> {
        ensure!(
            tick > self.samples.back().unwrap().0,
            "stale remote snapshot"
        );
        self.samples.push_back((tick, player, generation, alive));
        Ok(())
    }

    pub fn generation(&self) -> u8 {
        self.samples[0].2
    }

    pub fn sample(&mut self, now: u32) -> Player {
        let target = now.saturating_sub(self.delay);
        // Retain the left bracket. With no right bracket, hold rather than
        // extrapolating through a collision or a landing.
        while self.samples.get(1).is_some_and(|(t, ..)| *t <= target) {
            self.samples.pop_front();
        }
        let (left, a, generation, alive) = self.samples[0];
        if target <= left {
            return a;
        }
        let Some(&(right, b, next_generation, next_alive)) = self.samples.get(1) else {
            self.underruns += 1;
            return a;
        };
        if generation != next_generation || alive != next_alive {
            return a;
        }
        self.interpolated += 1;
        a.interpolate(b, target - left, right - left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duel::{JUMP, MOVE, TURN};
    use crate::wire::State;

    fn player(x: i16, yaw: i16) -> Player {
        let mut state = State::default();
        state[0] = x;
        state[3] = yaw;
        Player::from_state(&state, 0)
    }

    #[test]
    fn predicts_before_ack_and_replays_only_unconfirmed_inputs() {
        let mut p = Prediction::new(Player::default(), 0);
        p.predict(MOVE);
        assert_eq!(p.player.distance_mm(Player::default()), 50);
        p.predict(JUMP);
        p.predict(TURN);
        let confirmed = player(10, 0);
        let mut expected = confirmed;
        expected.step(JUMP, MAX_X);
        expected.step(TURN, MAX_X);
        p.reconcile(3, 1, confirmed).unwrap();
        assert_eq!(p.player, expected);
        assert_eq!((p.replayed, p.max_correction_mm), (2, 40));
        p.reconcile(4, 1, confirmed).unwrap();
        assert_eq!(p.player, expected);
        assert!(p.reconcile(5, 0, confirmed).is_err());
        assert!(p.reconcile(5, 4, confirmed).is_err());
        p.reconcile(6, 3, expected).unwrap();
        assert!(p.settled());
        assert_eq!(p.corrections, 1);
    }

    #[test]
    fn confirmed_wall_blocks_even_pending_motion() {
        let mut p = Prediction::new(player(MAX_X - 50, 0), 200);
        for _ in 0..4 {
            p.predict(MOVE);
        }
        let stop = player(MAX_X, 0);
        p.reconcile(4, 1, stop).unwrap();
        assert_eq!(p.player, stop);
        assert_eq!((p.max_correction_mm, p.replayed), (150, 3));
        p.predict(MOVE);
        assert_eq!(p.player, stop);
    }

    #[test]
    fn interpolates_position_and_shortest_turn_then_holds_on_underrun() {
        let mut remote = Remote::new(player(10, 358), 3);
        remote.push(4, player(110, 2), 1, true).unwrap();
        assert!(remote.push(3, Player::default(), 1, true).is_err());
        assert_eq!(remote.sample(1), player(10, 358));
        assert_eq!(remote.sample(5), player(60, 0));
        assert_eq!(remote.sample(7), player(110, 2));
        assert_eq!(remote.sample(8), player(110, 2));
        assert_eq!((remote.interpolated, remote.underruns), (1, 1));
        remote.push(8, player(210, 2), 1, true).unwrap();
        assert_eq!(remote.sample(9), player(160, 2));
    }
}
