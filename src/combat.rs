// SPDX-License-Identifier: MPL-2.0
//! The reference duel's rules. Inputs describe a point on the arena's XY plane.
//! Only the game process tests overlap, applies damage and changes the score.
use crate::{
    duel::Player,
    wire::{HZ, SEATS, State},
};
use anyhow::{Result, ensure};
use std::collections::VecDeque;

pub const RADIUS: i16 = 300;
pub const LIMIT: u8 = 2;
pub const DAMAGE: u8 = 50;
const RESPAWN: u32 = 12;
const HISTORY: usize = (HZ / 2 + 1) as usize;
const MOTION: usize = 12;
pub const ACTION_SIZE: usize = 7;
pub const DECISION_SIZE: usize = 11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Life {
    pub hp: u8,
    pub generation: u8,
    pub score: u8,
    pub respawn_at: u8,
}

impl Default for Life {
    fn default() -> Self {
        Self {
            hp: 100,
            generation: 1,
            score: 0,
            respawn_at: 0,
        }
    }
}

impl Life {
    pub fn read(state: &State, seat: usize) -> Self {
        let i = MOTION + seat * 2;
        let [hp, generation] = state[i].to_le_bytes();
        let [score, respawn_at] = state[i + 1].to_le_bytes();
        Self {
            hp,
            generation,
            score,
            respawn_at,
        }
    }

    pub fn write(self, state: &mut State, seat: usize) {
        let i = MOTION + seat * 2;
        state[i] = i16::from_le_bytes([self.hp, self.generation]);
        state[i + 1] = i16::from_le_bytes([self.score, self.respawn_at]);
    }

    pub fn alive(self) -> bool {
        self.hp > 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Action {
    pub id: u8,
    pub actor: u8,
    pub target: u8,
    pub x: i16,
    pub y: i16,
}

impl Action {
    pub fn encode(self) -> [u8; ACTION_SIZE] {
        let [xl, xh] = self.x.to_le_bytes();
        let [yl, yh] = self.y.to_le_bytes();
        [self.id, self.actor, self.target, xl, xh, yl, yh]
    }
    pub fn decode(bytes: [u8; ACTION_SIZE]) -> Result<Self> {
        let [id, actor, target, xl, xh, yl, yh] = bytes;
        ensure!(id != 0, "zero action id");
        Ok(Self {
            id,
            actor,
            target,
            x: i16::from_le_bytes([xl, xh]),
            y: i16::from_le_bytes([yl, yh]),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Command {
    pub motion: u8,
    // The runtime derives the view tick. No client timestamp is accepted.
    pub action: Option<(Action, u32)>,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
#[repr(u8)]
pub enum Verdict {
    Hit = 1,
    Miss,
    Duplicate,
    Inactive,
    StaleLife,
    RoundOver,
}

impl TryFrom<u8> for Verdict {
    type Error = anyhow::Error;
    fn try_from(code: u8) -> Result<Self> {
        Ok(match code {
            1 => Verdict::Hit,
            2 => Verdict::Miss,
            3 => Verdict::Duplicate,
            4 => Verdict::Inactive,
            5 => Verdict::StaleLife,
            6 => Verdict::RoundOver,
            _ => anyhow::bail!("invalid verdict"),
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Decision {
    pub verdict: Verdict,
    pub age: u16,      // thousandths of a tick
    pub distance: u32, // micrometres
    pub current: u32,
}

impl Decision {
    fn rejected(verdict: Verdict) -> Self {
        Self {
            verdict,
            age: 0,
            distance: 0,
            current: 0,
        }
    }

    pub fn encode(self) -> [u8; DECISION_SIZE] {
        let [a, b] = self.age.to_le_bytes();
        let [c, d, e, f] = self.distance.to_le_bytes();
        let [g, h, i, j] = self.current.to_le_bytes();
        [self.verdict as u8, a, b, c, d, e, f, g, h, i, j]
    }
    pub fn decode(bytes: [u8; DECISION_SIZE]) -> Result<Self> {
        let [code, a, b, c, d, e, f, g, h, i, j] = bytes;
        let verdict = Verdict::try_from(code)?;
        Ok(Self {
            verdict,
            age: u16::from_le_bytes([a, b]),
            distance: u32::from_le_bytes([c, d, e, f]),
            current: u32::from_le_bytes([g, h, i, j]),
        })
    }
}

#[derive(Clone, Copy)]
struct Sample {
    players: [Player; SEATS],
    lives: [Life; SEATS],
}

pub struct Round {
    pub lives: [Life; SEATS],
    history: VecDeque<Sample>,
    // One bit per nonzero action ID per seat, scoped to this short round.
    seen: [[u64; 4]; SEATS],
    max_age: u32,
}

impl Round {
    pub fn new(players: [Player; SEATS], rewind_ms: u32) -> Self {
        let lives = [Life::default(); SEATS];
        let mut history = VecDeque::with_capacity(HISTORY);
        history.push_back(Sample { players, lives });
        Self {
            lives,
            history,
            seen: [[0; 4]; SEATS],
            max_age: rewind_ms * HZ,
        }
    }

    pub fn over(&self) -> bool {
        self.lives.iter().any(|life| life.score >= LIMIT)
    }

    pub fn begin(&mut self, tick: u32, players: &mut [Player; SEATS], spawns: &[Player; SEATS]) {
        if self.over() {
            return;
        }
        for (seat, life) in self.lives.iter_mut().enumerate() {
            if !life.alive() && u32::from(life.respawn_at) == tick {
                *life = Life {
                    generation: life.generation + 1,
                    score: life.score,
                    ..Life::default()
                };
                players[seat] = spawns[seat];
            }
        }
    }

    fn judge(
        &mut self,
        seat: usize,
        action: Action,
        requested_age: u32,
        current: Sample,
    ) -> Decision {
        let word = &mut self.seen[seat][usize::from(action.id / 64)];
        let bit = 1u64 << (action.id % 64);
        if *word & bit != 0 {
            return Decision::rejected(Verdict::Duplicate);
        }
        *word |= bit;
        if self.over() {
            return Decision::rejected(Verdict::RoundOver);
        }
        let other = 1 - seat;
        let actor = current.lives[seat];
        let target = current.lives[other];
        if !actor.alive() || !target.alive() {
            return Decision::rejected(Verdict::Inactive);
        }
        if actor.generation != action.actor || target.generation != action.target {
            return Decision::rejected(Verdict::StaleLife);
        }

        // Age zero is this tick's post-movement, pre-damage pose. Older
        // entries are immutable commits. Never blend a death or respawn.
        let age = requested_age.min(self.max_age);
        if age.div_ceil(1000) as usize > self.history.len() {
            return Decision::rejected(Verdict::StaleLife);
        }
        let sample = |ago: usize| {
            if ago == 0 {
                current
            } else {
                self.history[self.history.len() - ago]
            }
        };
        let newer = sample((age / 1000) as usize);
        let older = sample(age.div_ceil(1000) as usize);
        for s in [newer, older] {
            if !s.lives[other].alive() || s.lives[other].generation != target.generation {
                return Decision::rejected(Verdict::StaleLife);
            }
        }
        // Keep fractional ticks in integer micrometres all the way through
        // the squared-distance comparison. Only round for diagnostics.
        let distance2 = |a: Player, b: Player, fraction: u32| {
            let axis = |from: i16, to: i16, point: i16| {
                let from = i64::from(from);
                (from - i64::from(point)) * 1000 + (i64::from(to) - from) * i64::from(fraction)
            };
            axis(a.x, b.x, action.x).pow(2) + axis(a.y, b.y, action.y).pow(2)
        };
        let squared = distance2(newer.players[other], older.players[other], age % 1000);
        let verdict = if squared <= (i64::from(RADIUS) * 1000).pow(2) {
            Verdict::Hit
        } else {
            Verdict::Miss
        };
        let ceil_distance = |d: i64| {
            let floor = d.isqrt();
            (floor + i64::from(floor * floor != d)) as u32
        };
        Decision {
            verdict,
            age: age as u16,
            distance: ceil_distance(squared),
            current: ceil_distance(distance2(current.players[other], current.players[other], 0)),
        }
    }

    pub fn resolve(
        &mut self,
        tick: u32,
        players: [Player; SEATS],
        commands: [Command; SEATS],
    ) -> Result<[Option<Decision>; SEATS]> {
        let current = Sample {
            players,
            lives: self.lives,
        };
        let mut outcomes = [None; SEATS];
        for (seat, c) in commands.iter().enumerate() {
            if let Some((action, view)) = c.action {
                ensure!(view < tick, "future action view");
                outcomes[seat] = Some(self.judge(seat, action, (tick - view) * 1000, current));
            }
        }
        // Both decisions see the same lives. Lethal trades are allowed.
        for (seat, outcome) in outcomes.iter().enumerate() {
            if outcome.is_some_and(|d| d.verdict == Verdict::Hit) {
                let target = &mut self.lives[1 - seat];
                target.hp = target.hp.saturating_sub(DAMAGE);
                if !target.alive() {
                    target.respawn_at = u8::try_from(tick + RESPAWN)?;
                    self.lives[seat].score += 1;
                }
            }
        }
        if self.over() {
            for life in &mut self.lives {
                life.respawn_at = 0;
            }
        }
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(Sample {
            players,
            lives: self.lives,
        });
        Ok(outcomes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duel::MOVE;

    fn tag(id: u8, x: i16, view: u32) -> Command {
        Command {
            motion: 0,
            action: Some((
                Action {
                    id,
                    actor: 1,
                    target: 1,
                    x,
                    y: 0,
                },
                view,
            )),
        }
    }

    // A advances 50 mm per tick. At tick 10 it is at 500 mm. The
    // centre at 125 ms of rewind is 125 mm, exactly between samples.
    fn crossing(point: i16, cap: u32) -> Decision {
        let mut players = [Player::default(); SEATS];
        let mut round = Round::new(players, cap);
        for tick in 1..=10 {
            players[0].step(MOVE, 3700);
            let mut commands = [Command::default(); SEATS];
            if tick == 10 {
                commands[1] = tag(1, point, 0);
            }
            let outcomes = round.resolve(tick, players, commands).unwrap();
            if let Some(d) = outcomes[1] {
                return d;
            }
        }
        unreachable!()
    }

    #[test]
    fn half_tick_boundary_and_one_mm_on_either_side() {
        for (x, result) in [
            (-176, Verdict::Miss),
            (-175, Verdict::Hit),
            (-174, Verdict::Hit),
        ] {
            let d = crossing(x, 125);
            assert_eq!(d.age, 7500);
            assert_eq!(d.verdict, result);
            assert!(d.current > 300_000);
        }
        // Inverse case: testing only the present would grant a false hit.
        let d = crossing(426, 125);
        assert_eq!(d.verdict, Verdict::Miss);
        assert_eq!((d.distance, d.current), (301_000, 74_000));
        assert_eq!(crossing(426, 0).verdict, Verdict::Hit);
    }

    #[test]
    fn exact_tick_boundary_changes_with_one_ms_of_rewind() {
        // At 100 ms the query lands exactly on tick 4.
        assert_eq!(crossing(-100, 100).distance, 300_000);
        assert_eq!(crossing(-100, 99).verdict, Verdict::Miss);
        assert_eq!(crossing(-100, 101).verdict, Verdict::Hit);
    }

    #[test]
    fn reordered_ids_and_duplicates_do_not_award_extra_points() -> Result<()> {
        let players = [Player::default(); SEATS];
        let mut round = Round::new(players, 250);
        for (tick, id, expected) in [
            (1, 7, Verdict::Hit),
            (2, 7, Verdict::Duplicate),
            (3, 3, Verdict::Hit),
            (4, 3, Verdict::Duplicate),
            (5, 9, Verdict::Inactive),
        ] {
            let d = round.resolve(tick, players, [tag(id, 0, tick - 1), Command::default()])?;
            assert_eq!(d[0].unwrap().verdict, expected);
        }
        assert_eq!(round.lives[1].hp, 0);
        assert_eq!(round.lives[0].score, 1);
        Ok(())
    }

    #[test]
    fn trade_respawn_stale_lives_and_terminal_tie() -> Result<()> {
        let spawns = [Player::default(); SEATS];
        let mut players = spawns;
        let mut round = Round::new(players, 500);
        for t in 1..=2 {
            let d = round.resolve(t, players, [tag(t as u8, 0, t - 1); SEATS])?;
            assert!(d.iter().flatten().all(|d| d.verdict == Verdict::Hit));
        }
        assert!(
            round
                .lives
                .iter()
                .all(|p| p.hp == 0 && p.score == 1 && p.respawn_at == 14)
        );
        for t in 3..=14 {
            round.begin(t, &mut players, &spawns);
            assert_eq!(round.lives[0].alive(), t == 14);
            let cmd = if t == 3 {
                tag(3, 0, t - 1)
            } else {
                Command::default()
            };
            let d = round.resolve(t, players, [cmd; SEATS])?;
            if t == 3 {
                assert_eq!(d[0].unwrap().verdict, Verdict::Inactive);
            }
        }
        assert!(round.lives.iter().all(|p| p.hp == 100 && p.generation == 2));
        let current = |id, view| {
            let mut cmd = tag(id, 0, view);
            let action = &mut cmd.action.as_mut().unwrap().0;
            action.actor = 2;
            action.target = 2;
            cmd
        };
        for (t, cmd) in [
            (15, tag(4, 0, 14)),
            (16, current(5, 1)),
            (17, current(6, 12)),
        ] {
            let d = round.resolve(t, players, [cmd; SEATS])?;
            assert_eq!(d[0].unwrap().verdict, Verdict::StaleLife);
            assert_eq!(round.lives[1].hp, 100);
        }
        for t in 18..=19 {
            round.resolve(t, players, [current(t as u8, t - 1); SEATS])?;
        }
        assert!(round.over());
        assert!(
            round
                .lives
                .iter()
                .all(|p| p.score == 2 && p.respawn_at == 0)
        );
        let d = round.resolve(20, players, [current(20, 19); SEATS])?;
        assert_eq!(d[0].unwrap().verdict, Verdict::RoundOver);
        Ok(())
    }

    #[test]
    fn oldest_retained_sample_survives_ring_wrap() -> Result<()> {
        let mut players = [Player::default(); SEATS];
        let mut round = Round::new(players, 500);
        for t in 1..=60 {
            players[0].step(MOVE, 3700);
            round.resolve(t, players, [Command::default(); SEATS])?;
        }
        let d = round.resolve(61, players, [Command::default(), tag(1, 1550, 0)])?[1].unwrap();
        assert_eq!((d.age, d.distance), (30000, 0));
        assert_eq!(round.history.len(), HISTORY);
        Ok(())
    }
}
