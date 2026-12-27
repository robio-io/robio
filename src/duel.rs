// SPDX-License-Identifier: MPL-2.0
//! Reference game. A millimetre grid and whole-tick integration make the
//! fixture reproducible across machines without floating-point tolerances.
use crate::{
    combat::{Action, Command, Decision, RADIUS, Round},
    wire::{SEATS, State},
};
use anyhow::{Result, ensure};

pub const TICKS: u32 = 180;
pub const MOVE: u8 = 1;
pub const TURN: u8 = 2;
pub const JUMP: u8 = 4;
const WALL: i16 = 4_000;

const GROUND: i16 = 0;
const GRAVITY: i16 = 3;
const JUMP_SPEED: i16 = 72;
const STRIDE: i16 = 50;
pub const MAX_X: i16 = WALL - RADIUS;
const PLAYER_WORDS: usize = 6;
const _: () = assert!(SEATS * PLAYER_WORDS + 2 * SEATS == crate::wire::WORDS);

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Player {
    pub x: i16,
    pub y: i16,
    z: i16,
    yaw: i16,
    vx: i16,
    vy: i16,
}

impl Player {
    pub fn from_state(state: &State, seat: usize) -> Self {
        let [x, y, z, yaw, vx, vy] = state.as_chunks::<PLAYER_WORDS>().0[seat];
        Self {
            x,
            y,
            z,
            yaw,
            vx,
            vy,
        }
    }

    // Shared fixed-step movement for authority, prediction and input replay.
    pub fn step(&mut self, command: u8, max_x: i16) {
        if command & TURN != 0 {
            self.yaw = (self.yaw + 2) % 360;
        }
        if command & JUMP != 0 && self.y == GROUND {
            self.vy = JUMP_SPEED;
        }
        let speed = if command & MOVE != 0 { STRIDE } else { 0 };
        self.x = (self.x + speed).min(max_x);
        self.vx = if self.x == max_x { 0 } else { speed };
        self.vy -= GRAVITY;
        self.y = (self.y + self.vy).max(GROUND);
        if self.y == GROUND {
            self.vy = 0;
        }
    }

    pub fn at_wall(self) -> bool {
        self.x == MAX_X && self.vx == 0
    }

    pub fn distance_mm(self, other: Self) -> u32 {
        let sum = [(self.x, other.x), (self.y, other.y), (self.z, other.z)]
            .into_iter()
            .map(|(a, b)| i64::from(a.abs_diff(b)).pow(2))
            .sum::<i64>();
        sum.isqrt() as u32
    }

    pub fn interpolate(self, other: Self, elapsed: u32, span: u32) -> Self {
        let blend = |a: i16, b: i16| {
            let diff = i64::from(b) - i64::from(a);
            (i64::from(a) + diff * i64::from(elapsed) / i64::from(span)) as i16
        };
        let turn = (other.yaw - self.yaw + 180).rem_euclid(360) - 180;
        Self {
            x: blend(self.x, other.x),
            y: blend(self.y, other.y),
            z: blend(self.z, other.z),
            yaw: (self.yaw + blend(0, turn)).rem_euclid(360),
            vx: blend(self.vx, other.vx),
            vy: blend(self.vy, other.vy),
        }
    }
}

pub struct Arena {
    players: [Player; SEATS],
    spawns: [Player; SEATS],
    round: Round,
}

impl Arena {
    pub fn new(seed: u64, rewind_ms: u32) -> Self {
        // Seed affects spawn locations, independent of process timing.
        let digest = blake3::hash(&seed.to_le_bytes());
        let offsets = digest.as_bytes();
        let players = [
            Player {
                x: i16::from(offsets[0]),
                z: -1000,
                ..Player::default()
            },
            Player {
                x: -i16::from(offsets[1]),
                z: 1000,
                ..Player::default()
            },
        ];
        Self {
            players,
            spawns: players,
            round: Round::new(players, rewind_ms),
        }
    }

    pub fn step(
        &mut self,
        tick: u32,
        commands: [Command; SEATS],
    ) -> Result<[Option<Decision>; SEATS]> {
        ensure!(
            commands
                .iter()
                .all(|c| c.motion & !(MOVE | TURN | JUMP) == 0),
            "unknown input flag"
        );
        self.round.begin(tick, &mut self.players, &self.spawns);
        if !self.round.over() {
            for (seat, command) in commands.iter().enumerate() {
                if self.round.lives[seat].alive() {
                    self.players[seat].step(command.motion, MAX_X);
                }
            }
        }
        self.round.resolve(tick, self.players, commands)
    }

    pub fn state(&self) -> State {
        let mut state = State::default();
        for (p, words) in self
            .players
            .iter()
            .zip(state.as_chunks_mut::<PLAYER_WORDS>().0.iter_mut())
        {
            words.copy_from_slice(&[p.x, p.y, p.z, p.yaw, p.vx, p.vy]);
        }
        for (seat, life) in self.round.lives.iter().enumerate() {
            life.write(&mut state, seat);
        }
        state
    }
}

pub fn script(seat: usize, tick: u32) -> u8 {
    match seat {
        0 => MOVE,
        1 => (if tick <= 45 { TURN } else { 0 }) | (if tick == 16 { JUMP } else { 0 }),
        _ => unreachable!("invalid seat"),
    }
}

// The opponent is on the other Z lane. A tag is a point picked on the
// displayed XY plane, never a client claim about health or the outcome.
pub fn interaction(
    seat: usize,
    start: u32,
    displayed: Player,
    actor: u8,
    target: u8,
) -> Option<Action> {
    let (id, offset) = match (seat, start) {
        (1, 30) => (1, 1 - RADIUS),
        (1, 45) => (2, -1 - RADIUS),
        (0, 120) => (1, 0),
        (0, 132 | 135) => (2, 0), // intentional retry of a potentially lethal action
        (0, 162) => (3, 0),
        (0, 174) => (4, 0),
        _ => return None,
    };
    Some(Action {
        id,
        actor,
        target,
        x: displayed.x + offset,
        y: displayed.y,
    })
}

#[derive(Default)]
pub struct Checks {
    moved: bool,
    blocked: bool,
    jumped: bool,
    landed: bool,
    turned: bool,
}

impl Checks {
    pub fn observe(&mut self, tick: u32, state: &State) -> Result<()> {
        let [x, _, _, _, vx, _, _, y, _, yaw, _, vy, ..] = *state;
        ensure!(x <= WALL - RADIUS && y >= GROUND, "arena boundary violated");
        self.moved |= vx == STRIDE && x > 0;
        self.blocked |= self.moved && x == WALL - RADIUS && vx == 0;
        self.jumped |= y > GROUND && vy > 0;
        self.landed |= self.jumped && y == GROUND && vy == 0;
        self.turned |= yaw == 90;
        if tick >= TICKS {
            ensure!(
                self.blocked && self.landed && self.turned && x == WALL - RADIUS && y == GROUND,
                "duel movement incomplete"
            );
        }
        Ok(())
    }

    pub fn report(&self) -> serde_json::Value {
        serde_json::json!({
            "moved":self.moved,"wallCollision":self.blocked,"turned":self.turned,
            "jumped":self.jumped,"landed":self.landed
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn motion(bits: [u8; SEATS]) -> [Command; SEATS] {
        bits.map(|motion| Command {
            motion,
            action: None,
        })
    }

    #[test]
    fn jump_cannot_repeat_in_air_or_cross_floor() {
        let mut a = Arena::new(42, 250);
        a.step(1, motion([0, JUMP])).unwrap();
        a.step(2, motion([0, JUMP])).unwrap();
        assert_eq!(a.players[1].vy, JUMP_SPEED - 2 * GRAVITY);
        for t in 3..63 {
            a.step(t, motion([0, 0])).unwrap();
        }
        assert_eq!((a.players[1].y, a.players[1].vy), (0, 0));
    }

    #[test]
    fn unknown_bits_reject_the_whole_step() {
        let mut arena = Arena::new(0, 250);
        let before = arena.state();
        assert!(arena.step(1, motion([MOVE, 128])).is_err());
        assert_eq!(before, arena.state());
    }
}
