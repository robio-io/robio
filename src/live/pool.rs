// SPDX-License-Identifier: MPL-2.0
//! A party operation occupies one authenticated journal record, including
//! the retry outcome. A crash cannot restore a partial team allocation.
use super::{
    control::retry::{Decision, Ledger, Stamp},
    state::Saved,
};
use anyhow::{Result, ensure};

pub(super) const MARKER: [u8; 4] = [254, 255, 255, 255];
pub(super) const SIZE: usize = 74;

pub(super) struct Party {
    // None means release. The generation in Booked is a random salt.
    pub decision: Option<Decision>,
    pub stamp: Option<Stamp>,
    pub seats: u128,
    pub until: u64,
}
impl Party {
    pub fn encode(&self) -> [u8; SIZE] {
        let mut data = [0; SIZE];
        data[0] = match self.decision {
            None => 1,
            Some(Decision::Booked(salt)) => {
                data[2..18].copy_from_slice(&salt);
                2
            }
            Some(Decision::Full) => 3,
            Some(Decision::Incompatible) => 4,
            _ => unreachable!("only new decisions can be committed"),
        };
        data[18..34].copy_from_slice(&self.seats.to_le_bytes());
        data[34..42].copy_from_slice(&self.until.to_le_bytes());
        if let Some((id, signature)) = self.stamp {
            data[1] = 1;
            data[42..58].copy_from_slice(&id);
            data[58..].copy_from_slice(&signature);
        }
        data
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() == SIZE, "wrong party record size");
        let event = Self {
            decision: match bytes[0] {
                1 => None,
                2 => Some(Decision::Booked(bytes[2..18].try_into()?)),
                3 => Some(Decision::Full),
                4 => Some(Decision::Incompatible),
                _ => anyhow::bail!("unknown party decision"),
            },
            stamp: (bytes[1] == 1).then(|| {
                (
                    bytes[42..58].try_into().unwrap(),
                    bytes[58..].try_into().unwrap(),
                )
            }),
            seats: u128::from_le_bytes(bytes[18..34].try_into()?),
            until: u64::from_le_bytes(bytes[34..42].try_into()?),
        };
        ensure!(event.encode() == bytes, "invalid party record");
        Ok(event)
    }
    pub fn apply(&self, teams: u8, saved: &mut [Saved], ledger: &mut Ledger) -> Result<()> {
        ensure!(
            teams > 0 && saved.len().is_multiple_of(teams.into()),
            "invalid pool size"
        );
        match self.decision {
            Some(Decision::Booked(_)) => {
                ensure!(self.seats != 0 && self.until != 0, "invalid booking")
            }
            None => ensure!(
                self.seats != 0 && self.until == 0 && self.stamp.is_none(),
                "invalid release"
            ),
            Some(Decision::Full | Decision::Incompatible) => ensure!(
                self.seats == 0 && self.until == 0 && self.stamp.is_some(),
                "invalid refusal"
            ),
            _ => anyhow::bail!("unexpected party outcome"),
        }
        let mut seats = self.seats;
        let mut released = None;
        while seats != 0 {
            let id = seats.trailing_zeros() as usize;
            seats &= seats - 1;
            ensure!(
                (id - self.seats.trailing_zeros() as usize).is_multiple_of(teams.into()),
                "party spans teams"
            );
            let seat = saved
                .get_mut(id)
                .ok_or_else(|| anyhow::anyhow!("seat outside pool"))?;
            if let Some(Decision::Booked(salt)) = self.decision {
                seat.assign(salt, self.until)?;
            } else {
                let generation = seat.release()?;
                ensure!(
                    released
                        .replace(generation)
                        .is_none_or(|prior| prior == generation),
                    "release spans reservations"
                );
            }
        }
        if let (Some(stamp), Some(decision)) = (self.stamp, self.decision) {
            ledger.record(stamp, decision)?;
        }
        Ok(())
    }
}
