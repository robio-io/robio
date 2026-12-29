// SPDX-License-Identifier: MPL-2.0
//! A separate, bounded inbox for single-seat requests. No public connection
//! gets a dispatcher command, reservation id, admin socket or operator key.
use super::{Control, Decision, Lookup, Party, Request, Seat, Session, hex, token};
use crate::live::{hello::DROP_IN, state::millis};
use anyhow::{Context, Result, ensure};
use std::{
    io::Write,
    os::unix::net::UnixStream,
    sync::mpsc::{self, Receiver, SyncSender},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

pub(in crate::live) const AVAILABLE: u8 = 0;
pub(in crate::live) const ASSIGNED: u8 = 1;
pub(in crate::live) const FULL: u8 = 2;
pub(in crate::live) const EXPIRED: u8 = 3;
pub(in crate::live) const STALE: u8 = 4;
pub(in crate::live) const LIMIT: u8 = 5;
pub(in crate::live) const PAUSED: u8 = 6;

type Secret = [u8; 16];
struct Guest {
    check: bool,
    proof: Secret,
    deadline: Instant,
    reply: SyncSender<Vec<u8>>,
}

pub(in crate::live) struct Gate {
    key: Secret,
    wake: UnixStream,
    send: SyncSender<Guest>,
}
pub(super) struct Inbox {
    pub(super) key: Secret,
    pub(super) lan_client: Option<String>,
    pub(super) until: u64,
    pub(super) deadline: Instant,
    guests: Receiver<Guest>,
}

impl Gate {
    pub(in crate::live) fn request(
        &self,
        packet: &[u8],
        protocol: u8,
        contract: Secret,
    ) -> Result<Vec<u8>> {
        ensure!(
            packet.len() == 51
                && packet[0] == DROP_IN
                && packet[1] == protocol
                && bool::from(self.key.ct_eq(&packet[2..18]))
                && packet[18..34] == contract
                && packet[34] <= 1,
            "invalid drop-in request"
        );
        let check = packet[34] == 0;
        let proof = packet[35..].try_into()?;
        ensure!(check || proof != [0; 16], "missing guest secret");
        let (reply, rx) = mpsc::sync_channel(1);
        let timeout = Duration::from_secs(3);
        self.send
            .try_send(Guest {
                check,
                proof,
                deadline: Instant::now() + timeout,
                reply,
            })
            .map_err(|_| anyhow::anyhow!("busy guest queue"))?;
        let _ = (&self.wake).write(&[1]);
        rx.recv_timeout(timeout)
            .context("drop-in request timed out")
    }
}
impl Control {
    pub(in crate::live) fn enable_drop_in(
        &mut self,
        game: &Session<'_>,
        wake: UnixStream,
    ) -> Result<Gate> {
        let state = game.state.as_ref().context("missing durable state")?;
        let until = state
            .profile
            .drop_in
            .as_ref()
            .context("missing drop-in configuration")?
            .until;
        let remaining = Duration::from_millis(until.saturating_sub(millis()?).min(86400000));
        let key = state.drop_in_key();
        let (send, guests) = mpsc::sync_channel(12);
        wake.set_nonblocking(true)?;
        self.guests = Some(Inbox {
            key,
            lan_client: None,
            until,
            guests,
            deadline: Instant::now() + remaining,
        });
        Ok(Gate { key, wake, send })
    }
    pub(in crate::live) fn lan_invite(&mut self, authority: &str) -> Result<String> {
        let inbox = self.guests.as_mut().context("missing guest inbox")?;
        let contract = self.info["contractId"]
            .as_str()
            .context("missing contract")?;
        let url = format!("http://{authority}/#lan={}.{contract}", hex(&inbox.key));
        inbox.lan_client = Some(url.clone());
        Ok(url)
    }
    pub(super) fn poll_guests(&self, seats: &[Seat], game: &mut Session<'_>) {
        let Some(inbox) = &self.guests else { return };
        let Ok(first) = inbox.guests.try_recv() else {
            return;
        };
        // Amortize the journal sync and access checkpoint across the batch.
        // No new permit can be seen by the gateway before both writes succeed.
        let mut permits = self.permissions.lock().unwrap();
        let mut replies = Vec::with_capacity(8);
        for guest in std::iter::once(first)
            .chain(inbox.guests.try_iter())
            .take(8)
        {
            if Instant::now() >= guest.deadline {
                continue;
            }
            if let Ok(reply) = self.guest_seat(inbox, &guest, seats, game, &mut permits) {
                replies.push((guest.reply, reply));
            }
            if game.healthy().is_err() {
                return;
            }
        }
        if game.sync_access().is_err() {
            return;
        }
        drop(permits);
        for (channel, reply) in replies {
            let _ = channel.try_send(reply);
        }
    }
    fn guest_seat(
        &self,
        inbox: &Inbox,
        guest: &Guest,
        seats: &[Seat],
        game: &mut Session<'_>,
        permits: &mut [std::sync::Arc<super::Permit>],
    ) -> Result<Vec<u8>> {
        let teams = self.teams.context("missing seat pool")?;
        let contract = self.info["contractId"]
            .as_str()
            .context("missing contract")?;
        let request = Request::guest(&guest.proof);
        let now = millis()?;
        let closed = now >= inbox.until || Instant::now() >= inbox.deadline;
        let key = match game.ledger.lookup(Some(&request), 1, contract)? {
            Lookup::Previous(Decision::Booked(salt)) => salt,
            Lookup::Previous(Decision::Limit) => return Ok(vec![DROP_IN, LIMIT]),
            Lookup::Previous(_) => return Ok(vec![DROP_IN, STALE]),
            Lookup::New(stamp) => {
                if closed {
                    return Ok(vec![DROP_IN, EXPIRED]);
                }
                if game.drop_in_paused() {
                    return Ok(vec![DROP_IN, PAUSED]);
                }
                let mask = Self::choose(teams, permits, seats, 1)?;
                if mask == 0 {
                    return Ok(vec![DROP_IN, FULL]);
                }
                if guest.check {
                    return Ok(vec![DROP_IN, AVAILABLE]);
                }
                let salt = token()?;
                Self::stage_party(
                    game,
                    permits,
                    Party {
                        decision: Some(Decision::Booked(salt)),
                        stamp,
                        seats: mask,
                        until: inbox.until,
                    },
                    inbox.deadline,
                )?;
                salt
            }
        };
        let state = game.state.as_ref().context("missing durable state")?;
        let reservation = hex(&state.reservation(key));
        let Some(permit) = permits
            .iter()
            .find(|p| p.reservation.as_deref() == Some(&reservation) && p.valid(true))
        else {
            return Ok(vec![DROP_IN, STALE]);
        };
        if seats[permit.seat].key.is_none() && (closed || !permit.valid(false)) {
            return Ok(vec![DROP_IN, EXPIRED]);
        }
        let mut reply = vec![DROP_IN, ASSIGNED, permit.seat as u8];
        reply.extend(permit.key);
        reply.extend((permit.unix_ms / 1000).to_le_bytes());
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_drop_in_packets_never_reach_the_room() {
        let (wake, _reader) = UnixStream::pair().unwrap();
        let (send, rx) = mpsc::sync_channel(1);
        let gate = Gate {
            key: [2; 16],
            wake,
            send,
        };
        let contract = [3; 16];
        let mut valid = vec![DROP_IN, 1];
        valid.extend(gate.key);
        valid.extend(contract);
        valid.push(1);
        valid.extend([4; 16]);
        let reject = |packet: &[u8]| {
            assert!(gate.request(packet, 1, contract).is_err());
            assert!(rx.try_recv().is_err());
        };
        for size in 0..=523 {
            if size != 51 {
                let mut copy = valid.clone();
                copy.resize(size, 0);
                reject(&copy);
            }
        }
        for pos in 0..=34 {
            let mut copy = valid.clone();
            copy[pos] ^= 128;
            reject(&copy);
        }
        valid[35..].fill(0);
        reject(&valid);
    }
}
