// SPDX-License-Identifier: MPL-2.0
//! Only the room thread mutates tickets. A checked client can keep a random
//! attempt secret across a lost Welcome, then retire it with a receipt.
use super::{Join, Seat, frame, hello};
use crate::{
    net::token,
    project::Project,
    timeline::{Options, Timeline},
};
use anyhow::Result;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tungstenite::Message;

const WINDOW: Duration = Duration::from_secs(30);
type Tag = [u8; 16];

#[derive(Default)]
pub(super) struct Admission {
    // In shared-key development the first request has no seat number.
    // Remember its digest so a late duplicate cannot consume another seat.
    first: Option<Tag>,
    pending: Option<(Tag, Instant)>,
    pub retries: u64,
    pub resumes: u64,
    welcome: Option<Vec<u8>>,
}
impl Admission {
    pub fn restore(&mut self, retry: Option<(Tag, Duration)>) {
        self.pending = retry.map(|(tag, left)| (tag, Instant::now() + left.min(WINDOW)));
    }
    pub fn waiting(&self) -> bool {
        self.pending.is_some()
    }
    pub fn expired(&self, now: Instant) -> bool {
        self.pending.is_some_and(|(_, deadline)| now >= deadline)
    }
    fn repeats(&self, tag: Option<Tag>, now: Instant) -> bool {
        self.pending
            .is_some_and(|(stored, deadline)| now < deadline && matches_tag(Some(stored), tag))
    }
    pub fn confirm(&mut self, key: Option<[u8; 16]>, frame: &[u8]) -> Result<()> {
        anyhow::ensure!(
            self.waiting()
                && frame.len() == 17
                && frame[0] == hello::CONFIRM
                && key.is_some_and(|stored| bool::from(stored.ct_eq(&frame[1..]))),
            "expected ticket confirmation"
        );
        self.pending = None;
        Ok(())
    }
}

fn matches_tag(a: Option<Tag>, b: Option<Tag>) -> bool {
    matches!((a,b),(Some(x),Some(y)) if bool::from(x.ct_eq(&y)))
}

fn request_tag(hello: hello::Hello, protocol: u8) -> Option<Tag> {
    hello.attempt.map(|_| {
        // Rematch and finish notices are connection capabilities. Keep retries valid across a
        // browser upgrade. Bind all other flags, ticket, attempt and seat.
        let stable = hello::Hello {
            rematch: false,
            finished: false,
            ..hello
        };
        let digest = blake3::hash(&stable.encode(protocol, &[0; 16]));
        digest.as_bytes()[..16].try_into().unwrap()
    })
}

impl Seat {
    fn eligible(&self, retry: bool, resume: Option<(usize, Tag)>, expired: bool) -> bool {
        retry
            || match resume {
                Some((_, key)) => matches_tag(self.key, Some(key)),
                None => self.key.is_none() && !expired,
            }
    }

    // Preview only. The regular authenticated admission path runs again
    // when the host actually opens the browser link.
    pub(super) fn can_play(&self, saved: Option<hello::Hello>, p: &Project, expired: bool) -> bool {
        let Some(hello) = saved else {
            return self.eligible(false, None, expired);
        };
        hello.matches(p.contract())
            && self.eligible(
                self.admission
                    .repeats(request_tag(hello, p.protocol), Instant::now()),
                hello.resume,
                expired,
            )
    }

    pub(super) fn deferred(&self) -> bool {
        self.admission.welcome.is_some()
    }
    pub(super) fn publish_admission(
        &mut self,
        id: usize,
        tick: u32,
        p: &Project,
        options: Options,
    ) {
        if let Some(msg) = self.admission.welcome.take() {
            self.write_message(Message::binary(msg));
        }
        if self.online() {
            self.baseline(id, tick, p, options);
        }
    }
    pub(super) fn online(&self) -> bool {
        self.socket.is_some()
            && self.reset.is_none()
            && !self.deferred()
            && !self.admission.waiting()
    }
    pub(super) fn baseline(&mut self, id: usize, tick: u32, p: &Project, options: Options) {
        self.timeline = (p.protocol == 2)
            .then(|| Box::new(Timeline::new(options, id, p.tick_hz, tick, &self.view)));
        self.send(frame(tick, self.ack, None, &self.view, false));
    }
}

pub(super) fn admit(
    seats: &mut [Seat],
    mut join: Join,
    tick: u32,
    p: &Project,
    options: Options,
    session: Option<&mut super::journal::Session<'_>>,
) -> Result<()> {
    // Revocation and seat generation changes invalidate even an in-flight hello.
    if join.grant.as_ref().is_some_and(|grant| !grant.valid(true)) {
        return Ok(());
    }
    let now = Instant::now();
    let hello = join.hello;
    let tag = request_tag(hello, p.protocol);
    let previous = if hello.resume.is_none() && join.grant.is_none() && tag.is_some() {
        seats
            .iter()
            .position(|s| matches_tag(s.admission.first, tag))
    } else {
        None
    };
    let candidate = if let Some((id, _)) = hello.resume {
        Some(id)
    } else if let Some(grant) = &join.grant {
        Some(grant.seat)
    } else {
        previous.or_else(|| seats.iter().position(|s| s.key.is_none()))
    };
    let retry = candidate
        .and_then(|id| seats.get(id))
        .is_some_and(|s| s.admission.repeats(tag, now));
    let expired = join.grant.as_ref().is_some_and(|grant| !grant.valid(false));
    let slot = candidate.filter(|&id| {
        seats
            .get(id)
            .is_some_and(|s| s.eligible(retry, hello.resume, expired))
    });
    // Both probes exit before any ticket rotation, receipt or seat mutation.
    // A recovery probe must satisfy the exact same rules as a checked join,
    // including the deadline for retrying a lost Welcome.
    if let Some(contract) = join.probe {
        if let Some(grant) = &join.grant
            && let Some(seat) = seats.get(grant.seat)
            && (if hello.attempt.is_some() {
                slot == Some(grant.seat)
            } else {
                !expired
            })
        {
            let mut response = vec![
                hello::PROBE,
                p.protocol,
                grant.seat as u8,
                u8::from(seat.key.is_some()),
            ];
            response.extend(contract);
            let _ = join.socket.send(Message::binary(response));
        }
        return Ok(());
    }
    let Some(id) = slot else {
        let refused = if hello.resume.is_some() || previous.is_some() || expired {
            8
        } else {
            7
        };
        let _ = join.socket.send(Message::binary(vec![refused]));
        return Ok(());
    };
    let seat = &mut seats[id];
    let durable = session.as_ref().is_some_and(|s| s.state.is_some());
    let key = if retry {
        seat.key.expect("pending admission has a ticket")
    } else if let Some(game) = session {
        game.rotate(id, tag)?
    } else {
        token()?
    };
    let mut welcome = vec![2, p.protocol, id as u8, p.seats, p.tick_hz];
    welcome.extend(key);
    if p.protocol == 2 {
        options.welcome(p.tick_hz, &mut welcome);
    }
    hello.extend_welcome(&mut welcome);
    if durable {
        seat.admission.welcome = Some(welcome);
    } else if join.socket.send(Message::binary(welcome)).is_err() {
        return Ok(());
    }

    if retry {
        seat.admission.retries += 1;
    } else {
        if hello.resume.is_some() {
            seat.admission.resumes += 1;
        } else if join.grant.is_none() {
            seat.admission.first = tag;
        }
        seat.admission.pending = tag.map(|digest| (digest, now + WINDOW));
    }
    seat.sparse = hello.sparse;
    seat.rematch = hello.rematch;
    seat.finish_notices = hello.finished;
    seat.next_notice = None;
    seat.reset = None;
    seat.writes.blocked = None;
    seat.socket = Some(join.socket);
    seat.last_heard = join.grant.as_ref().map(|_| now);
    seat.ping_sent = false;
    seat.rate = join.grant.map(|_| super::gateway::Rate::new(240));
    seat.key = Some(key);
    seat.pending = None;
    seat.timing = [0; 3];
    seat.timeline = None;
    if seat.online() {
        seat.baseline(id, tick, p, options)
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_window_never_slides_and_receipt_requires_the_new_ticket() {
        let start = Instant::now();
        let mut a = Admission {
            pending: Some(([4; 16], start + WINDOW)),
            ..Default::default()
        };
        assert!(a.repeats(Some([4; 16]), start + WINDOW - Duration::from_nanos(1)));
        assert!(!a.repeats(Some([4; 16]), start + WINDOW));
        assert!(a.expired(start + WINDOW));
        assert!(!a.repeats(None, start));
        assert!(!a.repeats(Some([9; 16]), start));
        let mut ack = [3; 17];
        ack[0] = hello::CONFIRM;
        assert!(a.confirm(Some([5; 16]), &ack).is_err());
        assert!(a.confirm(Some([3; 16]), &ack[..16]).is_err());
        assert!(a.waiting());
        a.confirm(Some([3; 16]), &ack).unwrap();
        assert!(!a.repeats(Some([4; 16]), start));
        assert!(a.confirm(Some([3; 16]), &ack).is_err());
    }
}

#[cfg(test)]
mod model;
