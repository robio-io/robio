// SPDX-License-Identifier: MPL-2.0
//! Workload controller and independent verifier for the editable royale game.
use super::{Seat, scrimmage::word};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub const PLAYERS: usize = 100;
pub const RESULT: usize = 3;
const SIGHT: i32 = 800;
const HEADER: usize = 12;
const LOCAL: usize = 19;
const RECORD: usize = 6;

fn point(bytes: &[u8]) -> (i32, i32) {
    (i32::from(word(bytes, 0)), i32::from(word(bytes, 2)))
}

// The broadcast control uses exactly the same sensor range as the grid run.
pub fn aim(view: &[u8]) -> Option<u16> {
    let (x, y) = point(&view[HEADER..]);
    view[LOCAL..]
        .as_chunks::<RECORD>()
        .0
        .iter()
        .filter_map(|p| {
            let (a, b) = point(&p[1..]);
            let (dx, dy) = (a - x, b - y);
            let d = dx * dx + dy * dy;
            (d <= 500 * 500).then_some((d, p[0], dx, dy))
        })
        .min()
        .map(|(_, _, dx, dy)| {
            (f64::from(dy).atan2(f64::from(dx)).to_degrees().round() as i32).rem_euclid(360) as u16
        })
}

pub fn order(view: &[u8], id: usize, seq: u32, angle: Option<u16>) -> (u8, u16) {
    if view[16] == 0 {
        return (0, 0);
    }
    let (x, y) = point(&view[HEADER..]);
    let phase = seq + id as u32 * 13;
    // Some players linger on the perimeter. Others run for the centre
    // and circle there, creating a high-density final encounter.
    let mut keys = if id.is_multiple_of(9) && seq < 245 {
        if phase % 60 < 30 { 4 } else { 8 }
    } else if (x - 3000).abs() < 240 && (y - 3000).abs() < 240 && seq < 540 {
        [1, 8, 2, 4][(phase / 20 % 4) as usize]
    } else {
        (if x < 3000 { 8 } else { 4 }) | (if y < 3000 { 2 } else { 1 })
    };
    // Keep all 100 clients moving before progressively opening fire.
    if seq > 90 + id as u32 % 60 && angle.is_some() && phase.is_multiple_of(17) {
        keys |= 16;
    }
    (keys, angle.unwrap_or_default())
}

#[derive(Default)]
pub struct Audit {
    prior: Vec<u128>,
    observed: u64,
    possible: u64,
    observers: u64,
    peak: u32,
    entries: u64,
    exits: u64,
}

impl Audit {
    // Deliberately brute force, outside measured server time. Reconstruct
    // ground truth only from each seat's own private actor, never its radar.
    pub fn verify(
        &mut self,
        seats: &[Seat],
        broadcast: bool,
        digest: &mut blake3::Hasher,
    ) -> Result<()> {
        ensure!(seats.len()==PLAYERS && seats.iter().all(|s|s.view.len()>=LOCAL && (s.view.len()-LOCAL).is_multiple_of(RECORD)),"malformed royale view");
        let header = &seats[0].view[..HEADER];
        digest.update(header);
        let mut alive = 0;
        let mut killed = 0;
        let mut positions = [(0, 0); PLAYERS];
        for (i, s) in seats.iter().enumerate() {
            ensure!(&s.view[..HEADER] == header, "inconsistent storm or round");
            digest.update(&s.view[HEADER..LOCAL]);
            positions[i] = point(&s.view[HEADER..]);
            ensure!(
                positions[i].0 <= 6000 && positions[i].1 <= 6000 && s.view[16] <= 100,
                "invalid actor"
            );
            alive += usize::from(s.view[16] > 0);
            killed += usize::from(s.view[17]);
        }
        ensure!(
            alive == header[2] as usize && alive + killed + usize::from(word(header, 8)) == PLAYERS,
            "inconsistent elimination count"
        );
        let result = header[RESULT];
        ensure!(
            match result {
                0 => alive > 1,
                255 => alive == 0,
                id =>
                    seats.get(id as usize - 1).is_some_and(|s| s.view[16] > 0)
                        && (alive == 1 || word(header, 10) == 660),
            },
            "invalid battle royale result"
        );
        let initial = self.prior.is_empty();
        self.prior.resize(PLAYERS, 0);
        for (i, s) in seats.iter().enumerate() {
            let mut expected = 0u128;
            let mut actual = 0u128;
            if s.view[16] > 0 {
                self.observers += 1;
                self.possible += (alive - 1) as u64;
                let (x, y) = positions[i];
                for (j, &(a, b)) in positions.iter().enumerate() {
                    if i != j
                        && seats[j].view[16] > 0
                        && (broadcast || (x - a).pow(2) + (y - b).pow(2) <= SIGHT * SIGHT)
                    {
                        expected |= 1u128 << j;
                    }
                }
            }
            for p in s.view[LOCAL..].as_chunks::<RECORD>().0 {
                let j = p[0] as usize;
                // All previous bits must be below this ID for strict seat order.
                ensure!(
                    j < PLAYERS
                        && actual < (1u128 << j)
                        && p[1..] == seats[j].view[HEADER..HEADER + 5],
                    "invalid remote actor for seat {i}"
                );
                actual |= 1u128 << j;
            }
            ensure!(expected == actual, "wrong interest set for seat {i}");
            let count = actual.count_ones();
            self.observed += u64::from(count);
            self.peak = self.peak.max(count);
            if !initial {
                self.entries += u64::from((actual & !self.prior[i]).count_ones());
                self.exits += u64::from((self.prior[i] & !actual).count_ones());
            }
            self.prior[i] = actual;
        }
        Ok(())
    }
    pub fn report(&self, broadcast: bool) -> Value {
        json!({"policy":if broadcast{"broadcast"}else{"grid"},"radius":if broadcast{None}else{Some(SIGHT)},
            "meanVisible":self.observed as f64/self.observers.max(1) as f64,"maxVisible":self.peak,
            "remoteRecords":self.observed,"possibleRecords":self.possible,"entries":self.entries,"exits":self.exits,
            "excludedPct":100.*(self.possible-self.observed) as f64/self.possible.max(1) as f64})
    }
}

pub fn round(view: &[u8]) -> Value {
    let result = view[RESULT];
    let winner = match result {
        0 | 255 => None,
        _ => Some(result - 1),
    };
    json!({"result":match result{0=>"inProgress",255=>"draw",_=>"winner"},"winnerSeat":winner,
        "alive":view[2],"eliminations":PLAYERS-usize::from(view[2]),"stormEliminations":word(view,8),
        "radius":word(view,0),"shots":word(view,4),"hits":word(view,6),"elapsedTicks":word(view,10)})
}
