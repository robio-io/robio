// SPDX-License-Identifier: MIT-0
// Fluxyard • Relay 09. Run robio wasm-build after editing this file.
use std::{cell::RefCell, collections::VecDeque};

const COVER: [(f64, f64, f64, f64); 6] = [
    (265., 292., 345., 396.),
    (265., 604., 345., 708.),
    (655., 292., 735., 396.),
    (655., 604., 735., 708.),
    (455., 110., 545., 200.),
    (455., 800., 545., 890.),
];
fn blocked(x: f64, y: f64) -> bool {
    COVER
        .iter()
        .any(|&(l, t, r, b)| l - 22. < x && x < r + 22. && t - 22. < y && y < b + 22.)
}
fn wall(x: f64, y: f64, dx: f64, dy: f64) -> f64 {
    let inv = |v: f64| if v == 0. { 1e12 } else { 1. / v };
    let (ux, uy) = (inv(dx), inv(dy));
    let mut best: f64 = 2000.;
    for (l, t, r, b) in COVER {
        let (a, b, c, d) = ((l - x) * ux, (r - x) * ux, (t - y) * uy, (b - y) * uy);
        let enter = a.min(b).max(c.min(d));
        if enter >= 0. && enter <= a.max(b).min(c.max(d)) {
            best = best.min(enter)
        }
    }
    best
}

#[derive(Clone, Copy)]
struct Pose {
    x: f64,
    y: f64,
    life: u16,
}
struct Player {
    x: f64,
    y: f64,
    heading: f64,
    hp: u8,
    score: u16,
    cooldown: i32,
    respawn: i32,
    life: u16,
    last: i32,
    last_human: i32,
    translation: u8,
}
impl Player {
    fn spawn(i: usize, n: usize, hz: i32) -> Self {
        let k = i / 2;
        let y = if n <= 12 {
            [500, 360, 640, 220, 780, 900][k]
        } else if k == 0 {
            500
        } else {
            let d = 64 + (k - 1) / 2 * 400 / (n.div_ceil(2) / 2);
            if k % 2 == 1 { 500 - d } else { 500 + d }
        };
        Self {
            x: if i % 2 == 0 { 110. } else { 890. },
            y: y as f64,
            heading: ((i % 2) * 180) as f64,
            hp: 100,
            score: 0,
            cooldown: 0,
            respawn: 0,
            life: 1,
            last: -4 * hz,
            last_human: -4 * hz,
            translation: 0,
        }
    }
    fn advance(&mut self, keys: u8, hz: f64) -> (f64, f64) {
        let key = |k: u8| f64::from(keys & k != 0);
        self.heading = (self.heading + 90. / hz * (key(8) - key(4))).rem_euclid(360.);
        let (f, s) = (key(1) - key(2), key(64) - key(32));
        let (dy, dx) = self.heading.to_radians().sin_cos();
        let speed = 11. / f.hypot(s).max(1.);
        let change =
            |old: f64, v: f64| (old + (speed * v + 0.5).floor() * 30. / hz).clamp(30., 970.);
        let x = change(self.x, f * dx - s * dy);
        if !blocked(x, self.y) {
            self.x = x
        }
        let y = change(self.y, f * dy + s * dx);
        if !blocked(self.x, y) {
            self.y = y
        }
        (dx, dy)
    }
}
struct Arena {
    hz: i32,
    fill: bool,
    players: Vec<Player>,
    history: VecDeque<Vec<Pose>>,
    scratch: Vec<Pose>,
    fire: Vec<(usize, f64, f64)>,
    scores: [u16; 2],
    shots: u16,
    hits: u16,
    winner: u8,
    remaining: i32,
    exchange: Vec<u8>,
}

impl Arena {
    fn practice(&self, i: usize, tick: i32) -> u8 {
        let p = &self.players[i];
        let (mut dx, mut dy, mut dist) = (500. - p.x, 500. - p.y, f64::INFINITY);
        for q in self.players.iter().skip(1 - i % 2).step_by(2) {
            if q.hp == 0 {
                continue;
            }
            let (x, y) = (q.x - p.x, q.y - p.y);
            let r = x.hypot(y).max(1.);
            if r < dist && wall(p.x, p.y, x / r, y / r) >= r {
                dx = x;
                dy = y;
                dist = r
            }
        }
        let err = (dy.atan2(dx).to_degrees() - p.heading + 180.).rem_euclid(360.) - 180.;
        let mut keys = if err > 1.5 {
            8
        } else if err < -1.5 {
            4
        } else {
            0
        };
        let phase = (tick * 30 / self.hz + i as i32 * 17) % 52;
        if err.abs() < 6. && dist < 680. && phase < 24 {
            keys |= 16
        }
        if err.abs() < 65. {
            if dist > 230. && (p.x - 500.).abs() > 55. {
                keys |= 1
            } else if dist < 125. {
                keys |= 2
            }
            let (sin, cos) = p.heading.to_radians().sin_cos();
            if dist < 400. || blocked(p.x + 40. * cos, p.y + 40. * sin) {
                keys |= if phase < 26 { 32 } else { 64 }
            }
        }
        keys
    }
    fn snapshot(players: &[Player], poses: &mut Vec<Pose>) {
        poses.clear();
        poses.extend(players.iter().map(|p| Pose {
            x: p.x,
            y: p.y,
            life: if p.hp > 0 { p.life } else { 0 },
        }));
    }
    fn target(&self, i: usize, dx: f64, dy: f64, now: &[Pose]) -> Option<usize> {
        let at = |age: u8| {
            if age == 0 {
                Some(now)
            } else {
                self.history
                    .get(self.history.len().checked_sub(age as usize)?)
                    .map(Vec::as_slice)
            }
        };
        let timing = &self.exchange[i * 7 + 4..];
        let (a, b, w) = (at(timing[0])?, at(timing[1])?, timing[2] as f64);
        let mut best = wall(now[i].x, now[i].y, dx, dy);
        let mut victim = None;
        for j in (1 - i % 2..now.len()).step_by(2) {
            if now[j].life == 0 || a[j].life != now[j].life || b[j].life != now[j].life {
                continue;
            }
            let x = a[j].x + (b[j].x - a[j].x) * w / 256. - now[i].x;
            let y = a[j].y + (b[j].y - a[j].y) * w / 256. - now[i].y;
            let along = x * dx + y * dy;
            let across = (x * dy - y * dx).abs();
            if along >= 0. && across <= 30. + 1e-9 {
                let d = (along - (900. - across * across).max(0.).sqrt()).max(0.);
                if d < best {
                    best = d;
                    victim = Some(j)
                }
            }
        }
        victim
    }
    fn simulate(&mut self, tick: i32) {
        let hz = self.hz;
        let n = self.players.len();
        let ticks = |f: i32| (f * hz + 29) / 30;
        self.remaining = (90 * hz - tick).max(0);
        self.fire.clear();
        for i in 0..n {
            let p = &mut self.players[i];
            if p.respawn != 0 && p.respawn <= tick {
                *p = Player {
                    life: p.life + 1,
                    score: p.score,
                    last: p.last,
                    last_human: p.last_human,
                    translation: p.translation,
                    ..Player::spawn(i, n, hz)
                };
            }
            let row = &self.exchange[7 * i..];
            // The host marks a connected seat with no input as 1. Silence
            // never hands a live player to a bot. Keep movement smoothing
            // independent of the three-second leave grace period.
            if row[0] != 0 {
                p.last_human = tick;
            }
            let keys = if row[0] == 3 {
                p.last = tick;
                let bits = if row[1] < 128 && u16::from_le_bytes([row[2], row[3]]) == p.life {
                    row[1]
                } else {
                    0
                };
                p.translation = bits & 99;
                bits
            } else if tick - p.last < ticks(1) {
                p.translation
            } else if self.fill && tick > ticks(45) && tick - p.last_human > 3 * hz {
                self.practice(i, tick)
            } else {
                0
            };
            let p = &mut self.players[i];
            if p.hp == 0 {
                continue;
            }
            let cd = if p.cooldown > 0 { p.cooldown - 30 } else { 0 };
            p.cooldown = cd.max(0);
            if keys != 0 {
                let (dx, dy) = p.advance(keys, hz as f64);
                if keys & 16 != 0 && p.cooldown == 0 {
                    self.fire.push((i, dx, dy));
                    p.cooldown = 4 * hz + cd;
                }
            }
        }
        self.shots += self.fire.len() as u16;
        // Resolve against the same pose snapshot, including simultaneous trades.
        if !self.fire.is_empty() {
            Self::snapshot(&self.players, &mut self.scratch);
        }
        for &(i, dx, dy) in &self.fire {
            let Some(j) = self.target(i, dx, dy, &self.scratch) else {
                continue;
            };
            if self.players[j].hp == 0 {
                continue;
            }
            self.hits += 1;
            let damage = if (self.players[i].x - 500.).abs() <= 55. {
                50
            } else {
                25
            };
            let victim = &mut self.players[j];
            victim.hp = victim.hp.saturating_sub(damage);
            if victim.hp == 0 {
                victim.respawn = tick + ticks(30);
                self.players[i].score += 1;
                self.scores[i % 2] += 1;
            }
        }
        let [a, b] = self.scores;
        if a.max(b) >= 60 || tick >= 90 * hz {
            self.winner = if a == b {
                3
            } else if a > b {
                1
            } else {
                2
            }
        }
    }
    fn view(&mut self) -> usize {
        let cap = 61.max((self.hz + 1) as usize / 2 + 1);
        // Recycle the oldest pose frame when the rewind window fills.
        let mut frame = if self.history.len() == cap {
            self.history.pop_front().unwrap()
        } else {
            Vec::with_capacity(self.players.len())
        };
        Self::snapshot(&self.players, &mut frame);
        self.history.push_back(frame);
        let out = &mut self.exchange[7 * self.players.len()..];
        let round = |v: f64| (v + 0.5).floor() as u16;
        let mut pos = 0;
        let mut put = |bytes: &[u8]| {
            out[pos..pos + bytes.len()].copy_from_slice(bytes);
            pos += bytes.len()
        };
        for p in &self.players {
            for v in [round(p.x), round(p.y), round(p.heading) % 360] {
                put(&v.to_le_bytes())
            }
            put(&[p.hp]);
            put(&p.score.to_le_bytes());
            put(&[((p.cooldown + self.hz - 1) / self.hz) as u8]);
        }
        for p in &self.players {
            put(&p.life.to_le_bytes())
        }
        put(&[0, self.winner]);
        put(&(((self.remaining * 30 + self.hz - 1) / self.hz) as u16).to_le_bytes());
        for v in self.scores {
            put(&v.to_le_bytes())
        }
        for x in [110u16, 890] {
            put(&x.to_le_bytes());
            put(&[244, 1, 255]);
        }
        put(&[200, 0, 0]);
        put(&self.shots.to_le_bytes());
        put(&self.hits.to_le_bytes());
        put(&[0; 8]);
        pos
    }
}

thread_local! {static GAME:RefCell<Option<Arena>>=const{RefCell::new(None)};}

// Per seat: command size, buttons, life (u16 LE), older, newer, interpolation.
// The shared view follows the seat records in the same fixed allocation.
#[unsafe(no_mangle)]
pub extern "C" fn init(n: usize, hz: i32, fill: i32) -> usize {
    let mut exchange = vec![0; n * 7 + 8192];
    let ptr = exchange.as_mut_ptr() as usize;
    GAME.with(|cell| {
        cell.replace(Some(Arena {
            hz,
            fill: fill != 0,
            players: (0..n).map(|i| Player::spawn(i, n, hz)).collect(),
            history: VecDeque::with_capacity(65),
            scratch: Vec::with_capacity(n),
            fire: Vec::with_capacity(n),
            scores: [0; 2],
            shots: 0,
            hits: 0,
            winner: 0,
            remaining: 90 * hz,
            exchange,
        }))
    });
    ptr
}
#[unsafe(no_mangle)]
pub extern "C" fn step(tick: i32) -> usize {
    GAME.with_borrow_mut(|game| {
        let g = game.as_mut().unwrap();
        if tick != 0 && g.winner == 0 {
            g.simulate(tick)
        }
        g.view()
    })
}
