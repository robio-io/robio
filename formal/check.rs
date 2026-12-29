// SPDX-License-Identifier: MPL-2.0
//! Standalone checks of v1. Neither game code nor the engine is linked here.
#![forbid(unsafe_code)]
mod mutations;
mod reference;

use reference::*;
use std::collections::{HashSet, VecDeque};

fn admissions(s: Seat) {
    for a in 1..=4 {
        assert_eq!(s.admit(a, false), s, "P002 mismatch");
        let joined = s.admit(a, true);
        if !s.active {
            assert_eq!(joined, s, "P008 revoked");
        } else if s.pending == a {
            assert_eq!(
                joined,
                Seat {
                    connected: true,
                    ..s
                },
                "P007 retry"
            );
        } else if matches!((s.generation, a), (0, 1 | 2) | (1, 3 | 4)) {
            assert_eq!(
                joined,
                Seat {
                    generation: s.generation + 1,
                    pending: a,
                    connected: true,
                    ..s
                },
                "P007 rotation"
            );
            assert!(!joined.online());
            // Both orders of a fresh join and both orders of a resume.
            let rival = if a % 2 == 0 { a - 1 } else { a + 1 };
            assert_eq!(joined.admit(rival, true), joined, "P001 single winner");
        } else {
            assert_eq!(joined, s, "P007 stale or ineligible credential");
        }
    }
}

fn commits(s: Seat) {
    // Exhaust the decisions (old, equal, successor, gap) and check both
    // ends of the wire counter. The oracle widens before adding.
    const COUNTERS: [u32; 7] = [0, 1, 2, 3, 4, u32::MAX - 1, u32::MAX];
    for ack in COUNTERS {
        let s = Seat { ack, ..s };
        for seq in COUNTERS {
            assert_eq!(s.commit(seq, false), s, "P006 partial batch");
            let after = s.commit(seq, true);
            assert!(after.ack >= ack, "P005 regression");
            if s.finished {
                assert_eq!(after, s, "P012 terminal");
            } else if seq <= ack {
                assert_eq!(after, s, "P003 duplicate");
            } else if s.connected && s.pending == 0 && u64::from(seq) == u64::from(ack) + 1 {
                assert_eq!(after, Seat { ack: seq, ..s }, "P003 exactly next");
                assert_eq!(after.commit(seq, true), after, "P003 repeated command");
            } else {
                assert_eq!(after, s, "P003 gap or offline");
            }
        }
    }
}

fn all_seats() {
    // Include even inconsistent states, so a guard cannot silently start
    // relying on another transition to have established its preconditions.
    for generation in 0..=2 {
        for pending in 0..=4 {
            for flags in 0..8 {
                let s = Seat {
                    generation,
                    pending,
                    connected: flags & 1 != 0,
                    active: flags & 2 != 0,
                    finished: flags & 4 != 0,
                    ..INITIAL
                };
                assert_eq!(s.online(), s.connected && pending == 0);
                admissions(s);
                commits(s);
            }
        }
    }
}

fn replay(path: &[u8], expected: Seat) {
    // A complete checkpoint is the entire state at the cut. Re-execute the
    // suffix from each cut, including the empty prefix and the empty suffix.
    let mut checkpoint = INITIAL;
    for split in 0..=path.len() {
        let resumed = path[split..].iter().copied().fold(checkpoint, Seat::step);
        assert_eq!(resumed, expected, "P009 {path:?} at {split}");
        if let Some(&op) = path.get(split) {
            checkpoint = checkpoint.step(op);
        }
    }
}

fn reachable() {
    // Epoch is an output counter, never an input to a decision. Check its
    // update before projecting it out, so repeated rematches reach a fixed point.
    let mut seen = HashSet::from([INITIAL]);
    let mut queue = VecDeque::from([(INITIAL, Vec::new())]);
    let mut edges = 0;
    while let Some((s, path)) = queue.pop_front() {
        admissions(s);
        for op in 1..=13 {
            let next = s.step(op);
            assert_eq!(next.epoch, s.epoch + u32::from(op == 10));
            let high = Seat {
                epoch: u32::MAX - 1,
                ..s
            }
            .step(op);
            assert_eq!(
                high,
                Seat {
                    epoch: u32::MAX - 1 + u32::from(op == 10),
                    ..next
                }
            );
            match op {
                1..=4 => assert_eq!(next, s.admit(op, true)),
                5 => assert_eq!(
                    next,
                    Seat {
                        pending: if s.connected { 0 } else { s.pending },
                        ..s
                    }
                ),
                6 => assert_eq!(
                    next,
                    Seat {
                        connected: false,
                        ..s
                    }
                ),
                7 => assert_eq!(next, Seat { active: false, ..s }),
                8 => assert_eq!(next, s),
                9 => assert_eq!(
                    next,
                    Seat {
                        finished: true,
                        ..s
                    }
                ),
                10 => assert_eq!(
                    next,
                    Seat {
                        epoch: s.epoch + 1,
                        ack: 0,
                        connected: false,
                        finished: false,
                        ..s
                    }
                ),
                11..=13 => assert_eq!(next, s.commit(u32::from(op - 10), true)),
                _ => unreachable!(),
            }
            let mut extended = path.clone();
            extended.push(op);
            replay(&extended, next);
            edges += 1;
            if seen.insert(Seat { epoch: 0, ..next }) {
                queue.push_back((next, extended));
            }
        }
    }
    assert_eq!((seen.len(), edges), (148, 1924), "v1 graph changed");
    println!("v1 explored {} states and {edges} transitions", seen.len());
}

fn actors_and_bots() {
    for owner in 0..128 {
        for seat in 0..128 {
            // Include a different seat in the payload. Routing is external.
            let payload = [seat, owner, u8::MAX];
            let delivered = address(owner, &payload, seat);
            if owner != seat {
                assert!(delivered.is_empty(), "P004 crossed seats");
            } else {
                assert_eq!(delivered, payload);
            }
        }
    }
    for hz in 1..=128 {
        let grace = 3 * u32::from(hz);
        for last in [0, 1, u32::MAX - grace, u32::MAX] {
            for tick in [
                0,
                last,
                last.saturating_add(grace),
                last.saturating_add(grace + 1),
                u32::MAX,
            ] {
                for fill in [false, true] {
                    assert!(
                        !eligible_bot(true, fill, tick, last, hz),
                        "P011 silent human"
                    );
                    assert_eq!(
                        eligible_bot(false, fill, tick, last, hz),
                        fill && tick.saturating_sub(last) > grace
                    );
                }
            }
        }
    }
}

fn sparse() {
    for offset in 0..=u16::MAX {
        assert_eq!(u16::from_le_bytes(word(offset)), offset, "P010 codec");
        assert_eq!(patch(0, offset, 1, offset), 1);
        assert_eq!(patch(0, offset, 1, offset ^ 1), 0);
    }
    // A one-byte patch has two position classes. Check every pair of
    // possible old and replacement bytes in both classes.
    for old in 0..=u8::MAX {
        for new in 0..=u8::MAX {
            assert_eq!(patch(old, 1, new, 1), new, "P010 replacement");
            assert_eq!(patch(old, 1, new, 0), old, "P010 unchanged byte");
        }
    }
}

fn main() {
    all_seats();
    reachable();
    actors_and_bots();
    sparse();
    for path in schedules() {
        replay(&path, path.iter().copied().fold(INITIAL, Seat::step));
    }
    assert_eq!(traces(), include_str!("seat-v1.txt"), "v1 trace drift");
    if std::env::args().any(|arg| arg == "--mutations") {
        mutations::run().unwrap();
    }
}
