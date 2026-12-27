// SPDX-License-Identifier: MPL-2.0
//! Seeded per-direction delivery shared by the virtual duel and live project clocks.
use crate::combat::{Action, Command};
use crate::wire::{BATCH, HZ, State, full};
use clap::Args;
use std::collections::VecDeque;

#[derive(Args, serde::Serialize, serde::Deserialize, Debug, Default, Clone, Copy)]
pub struct Profile {
    /// Percentage of first transmissions lost. Reliable inputs and receipts retry.
    #[arg(long,default_value_t=0,value_parser=clap::value_parser!(u8).range(0..=100))]
    pub loss_pct: u8,
    /// Percentage of messages held back by 100 ms.
    #[arg(long,default_value_t=0,value_parser=clap::value_parser!(u8).range(0..=100))]
    pub reorder_pct: u8,
    /// Duel only. Replace seat B's connection at the first snapshot on or after this tick.
    #[arg(long,value_parser=clap::value_parser!(u32).range(1..=180))]
    pub disconnect_tick: Option<u32>,
    /// Simulated round-trip delay in milliseconds, split evenly between directions.
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=1000))]
    pub rtt_ms: u32,
    /// Uplink share of RTT, in percent. Each direction is capped at one second.
    #[arg(long, default_value_t=50,value_parser=clap::value_parser!(u8).range(0..=100))]
    pub uplink_pct: u8,
    /// Uniform one-way variation in milliseconds (negative delays clamp to zero).
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=500))]
    pub jitter_ms: u32,
    /// Override the remote view delay, in milliseconds. Defaults to a jitter-safe buffer.
    #[arg(long, value_parser = clap::value_parser!(u32).range(0..=2000))]
    pub interpolation_ms: Option<u32>,
    /// Maximum historical lookback in milliseconds. Set to zero for current-state checks.
    #[arg(long, default_value_t = 250, value_parser = clap::value_parser!(u32).range(0..=500))]
    pub max_rewind_ms: u32,
    /// Duel only. Overestimate A's wall position until the first authoritative collision.
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u16).range(0..=1000))]
    pub wall_error_mm: u16,
}

fn ticks(half_ms: u32) -> u32 {
    (half_ms * HZ).div_ceil(2000)
}

impl Profile {
    pub fn resume(self, end: u32) -> bool {
        self.disconnect_tick
            .is_some_and(|t| t.div_ceil(BATCH as u32) * BATCH as u32 == end)
    }
    pub fn faults(self) -> bool {
        self.loss_pct != 0 || self.reorder_pct != 0
    }
    fn base_delay(self, up: bool) -> u32 {
        let up_ms = (self.rtt_ms * 2 * u32::from(self.uplink_pct)).div_ceil(100);
        if up { up_ms } else { self.rtt_ms * 2 - up_ms }
    }
    pub fn max_delay(self) -> u32 {
        (ticks(self.base_delay(true).max(self.base_delay(false)) + 2 * self.jitter_ms)
            + if self.faults() { 6 } else { 0 })
        .min(HZ)
    }

    pub fn interpolation_ticks(self) -> u32 {
        self.interpolation_ms
            .map_or(self.max_delay() + BATCH as u32, |ms| ticks(2 * ms))
    }
}

#[derive(Default)]
pub struct Link {
    last_delivery: u32,
    fence: u32,
    pub lost: u32,
    pub retries: u32,
    pub reordered: u32,
    pub max_ticks: u32,
    pub total_ticks: u64,
}

impl Link {
    // Counter-based sampling: changing process order or the number of samples
    // on one path cannot perturb another path's jitter.
    fn schedule(
        &mut self,
        now: u32,
        profile: Profile,
        seed: u64,
        path: u8,
        barrier: bool,
    ) -> Transit {
        self.schedule_at(now, profile, seed, path, barrier, HZ)
    }

    pub fn schedule_at(
        &mut self,
        now: u32,
        profile: Profile,
        seed: u64,
        path: u8,
        barrier: bool,
        hz: u32,
    ) -> Transit {
        let spread = profile.jitter_ms;
        let jitter = if spread == 0 {
            0
        } else {
            let mut sample = [0; 13];
            sample[..8].copy_from_slice(&seed.to_le_bytes());
            sample[8..12].copy_from_slice(&now.to_le_bytes());
            sample[12] = path;
            let hash = blake3::hash(&sample);
            let word = u32::from_le_bytes(hash.as_bytes()[..4].try_into().unwrap());
            (word % (2 * spread + 1)) as i32 - spread as i32
        };
        let delay = (hz
            * profile
                .base_delay(path.is_multiple_of(2))
                .saturating_add_signed(2 * jitter))
        .div_ceil(2000);
        let sample = |salt: u8, pct: u8| {
            if pct == 0 {
                return false;
            }
            let mut data = [0; 14];
            data[..8].copy_from_slice(&seed.to_le_bytes());
            data[8..12].copy_from_slice(&now.to_le_bytes());
            data[12] = path;
            data[13] = salt;
            let hash = blake3::hash(&data);
            u32::from_le_bytes(hash.as_bytes()[..4].try_into().unwrap()) % 100 < u32::from(pct)
        };
        let lost = sample(1, profile.loss_pct);
        self.lost += u32::from(lost);
        if lost && path % 2 == 1 && !barrier {
            return Transit { due: None, lost };
        }
        self.retries += u32::from(lost);
        let extra = if lost || sample(2, profile.reorder_pct) {
            hz.div_ceil(10)
        } else {
            0
        };
        let mut due = now.saturating_add((delay + extra).min(hz)).max(self.fence);
        // A reliable receipt is an ordering barrier. Acknowledgements after
        // it must never retire the corresponding action before its result.
        if barrier || !profile.faults() {
            due = due.max(self.last_delivery);
        }
        if barrier {
            self.fence = due;
        }
        self.reordered += u32::from(due < self.last_delivery);
        self.last_delivery = self.last_delivery.max(due);
        self.max_ticks = self.max_ticks.max(due - now);
        self.total_ticks += u64::from(due - now);
        Transit {
            due: Some(due),
            lost,
        }
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Transit {
    pub due: Option<u32>,
    pub lost: bool,
}

#[derive(Default)]
pub struct Path {
    pub up: Link,
    pub down: Link,
    // Sequence order is independent of arrival order. A late command
    // blocks its successors until its original or retry is available.
    commands: VecDeque<(u32, Command)>,
    deliveries: VecDeque<(u32, u32, State)>,
    previous_due: Option<u32>,
    visible: u32,
    pub ack: u32,
    pub stale: u32,
    pub repairs: u32,
    history: blake3::Hasher,
}

impl Path {
    pub fn start(&mut self, initial: &State) {
        self.history.update(&full(0, initial));
        self.previous_due = Some(0);
    }
    fn advance(&mut self, now: u32) {
        while let Some((_, tick, state)) = self.deliveries.pop_front_if(|(due, ..)| *due <= now) {
            if tick <= self.visible {
                self.stale += 1;
                continue;
            }
            self.visible = tick;
            self.history.update(&full(tick, &state));
        }
    }

    pub fn finish(&mut self) -> blake3::Hash {
        self.advance(u32::MAX);
        self.history.finalize()
    }

    pub fn enqueue(
        &mut self,
        start: u32,
        commands: [u8; BATCH],
        action: Option<Action>,
        profile: Profile,
        seed: u64,
        seat: usize,
    ) -> Transit {
        let transit = self
            .up
            .schedule(start, profile, seed, 2 * seat as u8, false);
        let due = transit.due.unwrap();
        self.advance(start);
        let view = start
            .saturating_sub(profile.interpolation_ticks())
            .min(self.visible);
        let mut event = action.map(|a| (a, view));
        for (i, motion) in commands.into_iter().enumerate() {
            self.commands.push_back((
                due + 1 + i as u32,
                Command {
                    motion,
                    action: event.take(),
                },
            ));
        }
        transit
    }

    pub fn snapshot(
        &mut self,
        now: u32,
        state: State,
        profile: Profile,
        seed: u64,
        seat: usize,
        barrier: bool,
    ) -> (Transit, bool) {
        let transit = self
            .down
            .schedule(now, profile, seed, 2 * seat as u8 + 1, barrier);
        let previous = self.previous_due;
        self.previous_due = transit.due;
        let Some(due) = transit.due else {
            return (transit, false);
        };
        // Never form a delta against a missing or still-in-flight predecessor.
        let repair = previous.is_none_or(|prev| prev > due) || barrier && profile.faults();
        self.repairs += u32::from(repair);
        self.advance(now);
        let i = self.deliveries.partition_point(|(d, ..)| *d <= due);
        self.deliveries.insert(i, (due, now, state));
        (transit, repair)
    }

    // Apply at most one command per server tick, even when batches bunch up.
    pub fn take(&mut self, tick: u32) -> Command {
        if let Some((_, cmd)) = self.commands.pop_front_if(|(due, _)| *due <= tick) {
            self.ack += 1;
            cmd
        } else {
            Command::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_is_ordered_bounded_seeded_and_independent() {
        let profile = Profile {
            rtt_ms: 100,
            uplink_pct: 50,
            jitter_ms: 100,
            ..Profile::default()
        };
        let schedule = |seed, id| {
            let mut link = Link::default();
            (0..180)
                .step_by(3)
                .map(|now| {
                    let due = link.schedule(now, profile, seed, id, false).due.unwrap();
                    assert!((now..=now + profile.max_delay()).contains(&due));
                    due
                })
                .collect::<Vec<_>>()
        };
        let first = schedule(42, 0);
        assert!(first.is_sorted());
        assert!(first.windows(2).any(|pair| pair[0] == pair[1]));
        assert_eq!(first, schedule(42, 0));
        assert_ne!(first, schedule(43, 0));
        assert_ne!(first, schedule(42, 1));
    }

    #[test]
    fn neutral_ticks_never_ack_a_late_input() {
        let mut path = Path::default();
        path.enqueue(
            0,
            [1, 2, 4],
            None,
            Profile {
                rtt_ms: 100,
                uplink_pct: 50,
                ..Profile::default()
            },
            42,
            0,
        );
        for t in 1..=3 {
            assert_eq!(path.take(t).motion, 0);
            assert_eq!(path.ack, 0);
        }
        assert_eq!(
            [path.take(4), path.take(5), path.take(6)].map(|cmd| cmd.motion),
            [1, 2, 4]
        );
        assert_eq!(path.ack, 3);
    }
}
