// SPDX-License-Identifier: MPL-2.0
//! Checked seat v1. This specification depends only on std. It has no access
//! to the engine, game, or expected trace. One event is one room-thread step.
use std::fmt::Write;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Seat {
    // 0 = vacant, 1 = initial ticket, 2 = rotated beyond the ticket in the race.
    pub generation: u8,
    pub pending: u8,
    pub connected: bool,
    pub active: bool,
    pub epoch: u32,
    pub ack: u32,
    pub finished: bool,
}

pub const INITIAL: Seat = Seat {
    generation: 0,
    pending: 0,
    connected: false,
    active: true,
    epoch: 0,
    ack: 0,
    finished: false,
};

impl Seat {
    pub fn online(self) -> bool {
        self.connected && self.pending == 0
    }

    pub fn admit(mut self, attempt: u8, compatible: bool) -> Self {
        if self.active && compatible {
            let required = match attempt {
                1 | 2 => 0,
                3 | 4 => 1,
                _ => panic!("unknown attempt"),
            };
            if self.pending == attempt {
                self.connected = true;
            } else if self.generation == required {
                self.generation += 1;
                self.pending = attempt;
                self.connected = true;
            }
        }
        self
    }

    pub fn commit(mut self, seq: u32, valid_views: bool) -> Self {
        if self.online() && !self.finished && valid_views && self.ack.checked_add(1) == Some(seq) {
            self.ack = seq;
        }
        self
    }

    pub fn step(mut self, op: u8) -> Self {
        match op {
            1..=4 => return self.admit(op, true),
            5 => {
                if self.connected {
                    self.pending = 0;
                }
            }
            6 => self.connected = false,
            7 => self.active = false,
            8 => return self.admit(1, false),
            9 => self.finished = true,
            10 => {
                self.epoch = self.epoch.checked_add(1).expect("epoch exhausted");
                self.finished = false;
                self.ack = 0;
                self.connected = false;
            }
            11..=13 => return self.commit(u32::from(op - 10), true),
            _ => panic!("unknown event"),
        }
        self
    }
}

pub fn address<T>(owner: u8, payload: &[T], seat: u8) -> &[T] {
    if owner == seat { payload } else { &[] }
}

pub fn eligible_bot(connected: bool, fill: bool, tick: u32, last: u32, hz: u8) -> bool {
    !connected && fill && u64::from(tick) > u64::from(last) + 3 * u64::from(hz)
}

pub fn word(offset: u16) -> [u8; 2] {
    [(offset % 256) as u8, (offset / 256) as u8]
}

pub fn patch(old: u8, index: u16, value: u8, at: u16) -> u8 {
    if at == index { value } else { old }
}

pub fn schedules() -> Vec<Vec<u8>> {
    let mut paths = Vec::new();
    for [a, b] in [[1, 2], [2, 1]] {
        for [c, d] in [[3, 4], [4, 3]] {
            paths.push(vec![
                8, a, b, 6, a, 5, 11, 11, 13, 12, c, d, 6, c, 5, 3, 4, 12, 9, 13, 10, 1,
            ]);
        }
    }
    paths.extend([
        vec![7, 1, 2],
        vec![1, 7, 1, 2],
        vec![1, 5, 7, 3],
        vec![1, 6, 1, 5, 3, 6, 3, 5, 11],
    ]);
    paths
}

pub fn traces() -> String {
    let mut out = String::new();
    for path in schedules() {
        let mut s = INITIAL;
        out.push_str("reset\n");
        for op in path {
            s = s.step(op);
            writeln!(
                out,
                "{op} {} {} {} {} {} {}",
                s.generation,
                s.pending,
                u8::from(s.online()),
                s.epoch,
                s.ack,
                u8::from(s.finished)
            )
            .unwrap();
        }
    }
    for offset in [0, 1, 255, 256, 257, 8191, 32768, 65535] {
        let [lo, hi] = word(offset);
        writeln!(out, "word {offset} {lo} {hi}").unwrap();
    }
    out
}
