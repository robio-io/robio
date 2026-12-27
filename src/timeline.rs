// SPDX-License-Identifier: MPL-2.0
//! Live v2 delivery and validation. Only the game knows how to query poses.
use crate::latency::{Link, Profile};
use crate::layout::Delivery;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::VecDeque;
use tungstenite::Bytes;

#[derive(clap::Args, Clone, Copy, Debug)]
pub struct Options {
    /// Reproduce the same delay samples at the same ticks.
    #[arg(long, default_value_t = 42)]
    seed: u64,
    /// Simulated round trip in milliseconds for live v2 games.
    #[arg(long,default_value_t=0,value_parser=clap::value_parser!(u32).range(0..=1000))]
    rtt_ms: u32,
    #[arg(long,default_value_t=50,value_parser=clap::value_parser!(u8).range(0..=100))]
    uplink_pct: u8,
    /// Independent one-way variation, in milliseconds.
    #[arg(long,default_value_t=0,value_parser=clap::value_parser!(u32).range(0..=500))]
    jitter_ms: u32,
    /// Drop first attempts. Commands and periodic snapshots retry.
    #[arg(long,default_value_t=0,value_parser=clap::value_parser!(u8).range(0..=100))]
    loss_pct: u8,
    /// Hold sampled messages an extra 100 ms.
    #[arg(long,default_value_t=0,value_parser=clap::value_parser!(u8).range(0..=100))]
    reorder_pct: u8,
    /// Extra playback buffer after downlink delay. Zero shows latest.
    #[arg(long,value_parser=clap::value_parser!(u16).range(0..=1000))]
    interpolation_ms: Option<u16>,
    /// Maximum age for a historical query. Zero checks only current poses.
    #[arg(long,default_value_t=250,value_parser=clap::value_parser!(u16).range(0..=500))]
    max_rewind_ms: u16,
}

impl Options {
    pub fn for_simulation(seed: u64, profile: Profile) -> Self {
        Self {
            seed,
            rtt_ms: profile.rtt_ms,
            uplink_pct: profile.uplink_pct,
            jitter_ms: profile.jitter_ms,
            loss_pct: profile.loss_pct,
            reorder_pct: profile.reorder_pct,
            interpolation_ms: profile.interpolation_ms.map(|v| v as u16),
            max_rewind_ms: profile.max_rewind_ms as u16,
        }
    }
    pub fn check(self, protocol: u8) -> Result<()> {
        ensure!(
            protocol == 2
                || (self.rtt_ms == 0
                    && self.jitter_ms == 0
                    && self.loss_pct == 0
                    && self.reorder_pct == 0
                    && self.interpolation_ms.is_none()
                    && self.max_rewind_ms == 250),
            "network simulation requires a protocol 2 project"
        );
        Ok(())
    }
    fn profile(self) -> Profile {
        Profile {
            rtt_ms: self.rtt_ms,
            uplink_pct: self.uplink_pct,
            jitter_ms: self.jitter_ms,
            loss_pct: self.loss_pct,
            reorder_pct: self.reorder_pct,
            ..Profile::default()
        }
    }
    pub fn buffer_ms(self, hz: u8) -> u16 {
        self.interpolation_ms.unwrap_or_else(|| {
            (1000u32.div_ceil(u32::from(hz.max(1))) + 2 * self.jitter_ms).min(1000) as u16
        })
    }
    pub fn report(self, hz: u8) -> Value {
        json!({"seed":self.seed,"rttMs":self.rtt_ms,"uplinkPct":self.uplink_pct,"jitterMs":self.jitter_ms,"lossPct":self.loss_pct,"reorderPct":self.reorder_pct,"interpolationMs":self.buffer_ms(hz),"maxRewindMs":self.max_rewind_ms})
    }
    pub fn welcome(self, hz: u8, out: &mut Vec<u8>) {
        for n in [
            self.buffer_ms(hz),
            self.max_rewind_ms,
            self.rtt_ms as u16,
            self.jitter_ms as u16,
        ] {
            out.extend(n.to_le_bytes());
        }
        out.extend([self.loss_pct, self.reorder_pct]);
    }
}

#[derive(Clone, Copy, Debug)]
struct Display {
    left: u32,
    span: u8,
    fraction: u8,
}

impl Display {
    // Validate against actual adjacent snapshots sent on this connection.
    // Never accept a free-form client clock or a client-provided hit result.
    fn parse(data: &[u8], sent: &VecDeque<u32>) -> Result<Self> {
        let left = u32::from_le_bytes(data[..4].try_into()?);
        let span = data[4];
        let fraction = data[5];
        let i = sent
            .binary_search(&left)
            .map_err(|_| anyhow::anyhow!("unknown sample"))?;
        if span == 0 {
            ensure!(fraction == 0, "fraction without a right sample");
        } else {
            ensure!(
                sent.get(i + 1).copied()
                    == Some(
                        left.checked_add(u32::from(span))
                            .ok_or_else(|| anyhow::anyhow!("invalid span"))?
                    ),
                "nonadjacent samples"
            );
        }
        Ok(Self {
            left,
            span,
            fraction,
        })
    }

    /// Ages in ticks relative to execution, and weight of the newer
    /// sample in units of 1/256. Outside the budget use the cap boundary.
    fn bounded(self, tick: u32, limit: u32) -> [u8; 3] {
        let older = tick - self.left;
        let newer = older - u32::from(self.span);
        if older <= limit / 256 {
            return [older as u8, newer as u8, self.fraction];
        }
        let age = ((u64::from(older) * 256 - u64::from(self.span) * u64::from(self.fraction))
            .min(u64::from(limit))) as u32;
        [
            age.div_ceil(256) as u8,
            (age / 256) as u8,
            ((256 - age % 256) % 256) as u8,
        ]
    }
}

struct Input {
    received: u32,
    due: u32,
    data: Bytes,
    display: Option<Display>,
}
// A delayed view is independent of the order in which earlier deliveries
// arrive. Large sparse views share one immutable basis per seat and never
// depend on a chain of other queued patches.
struct QueuedView {
    basis: Bytes,
    changes: Vec<u8>,
}
impl QueuedView {
    fn capture(anchor: &mut Bytes, view: &[u8]) -> Self {
        if view.len() < 512 {
            return Self {
                basis: Bytes::copy_from_slice(view),
                changes: Vec::new(),
            };
        }
        let mut changes = Vec::new();
        if anchor.len() != view.len()
            || !crate::live::sparse_changes(anchor, view, view.len() / 16, &mut changes)
        {
            *anchor = Bytes::copy_from_slice(view);
            changes = Vec::new();
        }
        Self {
            basis: anchor.clone(),
            changes,
        }
    }
    fn expand(&self, target: &mut Vec<u8>) {
        target.clear();
        target.extend_from_slice(&self.basis);
        for &[lo, hi, value] in self.changes.as_chunks::<3>().0 {
            target[usize::from(u16::from_le_bytes([lo, hi]))] = value;
        }
    }
}
struct Snapshot {
    due: u32,
    tick: u32,
    ack: u32,
    view: QueuedView,
}

#[derive(Debug)]
pub struct WindowFull;
impl std::fmt::Display for WindowFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unacknowledged input window is full")
    }
}
impl std::error::Error for WindowFull {}

// One bucket per wait tick. The input window is at most hz+2 commands.
// Count ticks *after* simulated delivery separately so the configured network
// delay isn't misreported as scheduler backlog. No timestamps cross the wire.
struct InputQueueStats {
    waits: Vec<u64>,
    peak: usize,
    delayed: u64,
    spent: u64,
    max_wait: u32,
}

impl InputQueueStats {
    fn new(hz: u8) -> Self {
        Self {
            waits: vec![0; usize::from(hz) + 3],
            peak: 0,
            delayed: 0,
            spent: 0,
            max_wait: 0,
        }
    }

    fn record(&mut self, cmd: &Input, now: u32) {
        let wait = now.saturating_sub(cmd.due);
        let bucket = (wait as usize).min(self.waits.len() - 1);
        self.waits[bucket] += 1;
        self.max_wait = self.max_wait.max(wait);
        self.spent += u64::from(wait);
        self.delayed += u64::from(cmd.due.saturating_sub(cmd.received));
    }
}

pub struct Timeline {
    options: Options,
    path: u8,
    hz: u32,
    up: Link,
    down: Link,
    inputs: VecDeque<Input>,
    queue: InputQueueStats,
    deliveries: VecDeque<Snapshot>,
    sent: VecDeque<u32>,
    baseline: Vec<u8>,
    anchor: Bytes,
    scratch: Vec<u8>,
    pub stale: u64,
    pub skipped: u64,
}
impl Timeline {
    pub fn new(options: Options, seat: usize, hz: u8, tick: u32, initial: &[u8]) -> Self {
        Self {
            options,
            path: 2 * seat as u8,
            hz: u32::from(hz),
            up: Link::default(),
            down: Link::default(),
            inputs: VecDeque::new(),
            queue: InputQueueStats::new(hz),
            deliveries: VecDeque::new(),
            sent: VecDeque::from([tick]),
            baseline: initial.to_vec(),
            anchor: Bytes::new(),
            scratch: Vec::new(),
            stale: 0,
            skipped: 0,
        }
    }

    pub fn enqueue(&mut self, now: u32, ack: u32, seq: u32, msg: Bytes) -> Result<()> {
        let next = ack
            .checked_add(self.inputs.len() as u32 + 1)
            .ok_or_else(|| anyhow::anyhow!("sequence exhausted"))?;
        if seq < next {
            return Ok(());
        }
        ensure!(seq == next, "invalid command window");
        ensure!(self.inputs.len() <= self.hz as usize + 1, WindowFull);
        let (display, offset) = if msg[0] == 6 {
            ensure!(msg.len() >= 12, "incomplete timed command");
            (Some(Display::parse(&msg[5..11], &self.sent)?), 11)
        } else {
            (None, 5)
        };
        ensure!(msg.len() - offset <= 512, "oversized command");
        let due = self
            .up
            .schedule_at(
                now,
                self.options.profile(),
                self.options.seed,
                self.path,
                false,
                self.hz,
            )
            .due
            .unwrap();
        self.queue.peak = self.queue.peak.max(self.inputs.len() + 1);
        self.inputs.push_back(Input {
            received: now,
            due,
            data: msg.slice(offset..),
            display,
        });
        Ok(())
    }

    pub fn take(&mut self, now: u32) -> Option<(Bytes, [u8; 3])> {
        let cmd = self.inputs.pop_front_if(|c| c.due <= now)?;
        self.queue.record(&cmd, now);
        let limit = u32::from(self.options.max_rewind_ms) * self.hz * 256 / 1000;
        Some((
            cmd.data,
            cmd.display
                .map_or([0; 3], |d| d.bounded(now.saturating_add(1), limit)),
        ))
    }

    pub fn publish(
        &mut self,
        tick: u32,
        ack: u32,
        view: &[u8],
        sparse: bool,
        delivery: Delivery,
    ) -> Option<Vec<u8>> {
        // Periodic protected updates guarantee recovery even when all
        // transient attempts are lost. Encode only after delivery selection.
        if delivery == Delivery::Skip {
            // Do not clone this view or disturb the delta baseline. Already
            // scheduled packets (including a delayed elimination) still drain.
            self.skipped += 1;
        } else {
            let protected = delivery == Delivery::Protected
                || (self.options.loss_pct > 0 && tick.is_multiple_of(self.hz.div_ceil(5)));
            let transit = self.down.schedule_at(
                tick,
                self.options.profile(),
                self.options.seed,
                self.path + 1,
                protected,
                self.hz,
            );
            if transit.due == Some(tick) && self.deliveries.is_empty() {
                let packet = crate::live::frame(tick, ack, Some(&self.baseline), view, sparse);
                self.baseline.clear();
                self.baseline.extend_from_slice(view);
                self.remember(tick);
                return Some(packet);
            }
            if let Some(due) = transit.due {
                let i = self.deliveries.partition_point(|d| d.due <= due);
                self.deliveries.insert(
                    i,
                    Snapshot {
                        due,
                        tick,
                        ack,
                        view: QueuedView::capture(&mut self.anchor, view),
                    },
                );
            }
        }
        self.drain(tick, sparse)
    }

    pub fn close_inputs(&mut self) {
        self.inputs.clear();
    }
    // Network time can keep advancing after the final authoritative tick.
    pub fn drain(&mut self, tick: u32, sparse: bool) -> Option<Vec<u8>> {
        let mut latest = None;
        let mut revision = *self.sent.back().unwrap();
        while let Some(packet) = self.deliveries.pop_front_if(|d| d.due <= tick) {
            if packet.tick <= revision {
                self.stale += 1;
                continue;
            }
            if latest.is_some() {
                self.stale += 1;
            }
            revision = packet.tick;
            latest = Some(packet);
        }
        let packet = latest?;
        packet.view.expand(&mut self.scratch);
        let frame = crate::live::frame(
            packet.tick,
            packet.ack,
            Some(&self.baseline),
            &self.scratch,
            sparse,
        );
        std::mem::swap(&mut self.baseline, &mut self.scratch);
        self.remember(packet.tick);
        Some(frame)
    }
    fn remember(&mut self, tick: u32) {
        // A valid timed input can arrive after a TCP stall. Remember the
        // browser's eight-second progress window even at 128 Hz. Only IDs
        // are retained. Display::bounded still enforces the rewind budget.
        if self.sent.len() >= (8 * self.hz as usize).max(256) {
            self.sent.pop_front();
        }
        self.sent.push_back(tick);
    }
    pub fn last_sent(&self) -> u32 {
        *self.sent.back().unwrap()
    }
    pub fn input_queue(&self) -> Value {
        let q = &self.queue;
        let used = q.waits.iter().rposition(|&n| n > 0).map_or(0, |i| i + 1);
        json!({
            "depth":self.inputs.len(), "peakDepth":q.peak,
            "scheduledTicks":q.delayed, "waitTicks":q.spent,
            "maxWaitTicks":q.max_wait, "waitHistogram":&q.waits[..used]
        })
    }

    pub fn stats(&self) -> Value {
        json!({"inputRetries":self.up.retries,"lostSnapshots":self.down.lost,"snapshotRetries":self.down.retries,
            "reorderedInputs":self.up.reordered,"reorderedSnapshots":self.down.reordered,"supersededSnapshots":self.stale,"idleSnapshotsSkipped":self.skipped})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_counts_wait_after_delivery_once_per_command() {
        let mut t = Timeline::new(
            Options::for_simulation(
                1,
                Profile {
                    rtt_ms: 200,
                    uplink_pct: 50,
                    ..Profile::default()
                },
            ),
            0,
            10,
            0,
            &[],
        );
        let input = Bytes::from_static(&[5, 0, 0, 0, 0, 1]);
        for seq in [1, 1, 2, 3] {
            t.enqueue(0, 0, seq, input.clone()).unwrap();
        }
        assert_eq!(t.input_queue()["depth"], 3);
        assert!(t.take(0).is_none());
        for tick in 1..=3 {
            assert!(t.take(tick).is_some());
        }
        assert!(t.take(4).is_none());
        assert_eq!(
            t.input_queue(),
            json!({
                "depth":0,"peakDepth":3,"scheduledTicks":3,"waitTicks":3,
                "maxWaitTicks":2,"waitHistogram":[1,1,1]
            })
        );
        t.enqueue(4, 3, 4, input).unwrap();
        t.close_inputs();
        assert_eq!(t.input_queue()["depth"], 0);
        assert_eq!(t.input_queue()["waitHistogram"], json!([1, 1, 1]));
    }

    #[test]
    fn stalled_timed_input_still_requires_a_real_display_and_bounded_rewind() {
        for (hz, retained) in [(30, 256), (60, 480), (128, 1024)] {
            let mut timeline = Timeline::new(
                Options::for_simulation(
                    1,
                    Profile {
                        max_rewind_ms: 250,
                        ..Profile::default()
                    },
                ),
                0,
                hz,
                0,
                &[],
            );
            for tick in 1..=retained {
                timeline.remember(tick);
            }
            assert_eq!(timeline.sent.len(), retained as usize);
            assert!(Display::parse(&[0; 6], &timeline.sent).is_err());
            assert!(Display::parse(&[1, 0, 0, 0, 2, 0], &timeline.sent).is_err());
            let input = Bytes::from_static(&[6, 1, 0, 0, 0, 1, 0, 0, 0, 1, 128, 1]);
            timeline.enqueue(retained, 0, 1, input).unwrap();
            let (_, timing) = timeline.take(retained).unwrap();
            let expected = match hz {
                30 => [8, 7, 128],
                60 => [15, 15, 0],
                _ => [32, 32, 0],
            };
            assert_eq!(timing, expected);
        }
    }

    #[test]
    fn display_must_reference_real_adjacent_frames() {
        let history = VecDeque::from([3, 8, 9]);
        let parse = |a: u8, b: u8, f: u8| Display::parse(&[a, 0, 0, 0, b, f], &history);
        assert!(parse(1, 0, 0).is_err());
        assert!(parse(9, 1, 100).is_err());
        assert!(parse(3, 6, 0).is_err());
        assert!(parse(8, 0, 1).is_err());
        assert_eq!(parse(3, 5, 128).unwrap().bounded(10, 2560), [7, 2, 128]);
        assert_eq!(parse(9, 0, 0).unwrap().bounded(10, 2560), [1, 1, 0]);
    }

    #[test]
    fn rewind_never_goes_past_the_configured_fractional_boundary() {
        let d = Display {
            left: 100,
            span: 1,
            fraction: 128,
        };
        assert_eq!(d.bounded(110, 0), [0, 0, 0]);
        assert_eq!(d.bounded(110, 7 * 256 + 64), [8, 7, 192]);
        assert_eq!(d.bounded(110, 9 * 256 + 200), [10, 9, 128]);
        assert_eq!(d.bounded(110, 10 * 256), [10, 9, 128]);
    }
}

#[test]
fn queued_large_views_survive_reordering_dense_refresh_and_resize() {
    let mut anchor = Bytes::new();
    let mut out = Vec::new();
    let mut batch = Vec::new();
    for i in 0..200 {
        let mut input = vec![(i / 19) as u8; if i % 37 == 0 { 511 } else { 8192 }];
        input[i] = 1;
        let frame = QueuedView::capture(&mut anchor, &input);
        batch.push((input, frame));
    }
    for (bytes, view) in batch.into_iter().rev() {
        view.expand(&mut out);
        assert_eq!(bytes, out);
    }
}

#[test]
fn skipped_ticks_drain_delayed_views_without_advancing_the_delta_base() {
    use Delivery::{Protected, Skip};
    let mut t = Timeline::new(
        Options::for_simulation(
            1,
            Profile {
                rtt_ms: 200,
                uplink_pct: 50,
                loss_pct: 100,
                ..Profile::default()
            },
        ),
        0,
        10,
        0,
        &[0; 8],
    );
    let mut first = [0; 8];
    first[5] = 1;
    assert!(t.publish(1, 1, &first, false, Protected).is_none());
    assert!(t.publish(2, 1, &[2; 8], false, Skip).is_none());
    let packet = t.publish(3, 1, &[3; 8], false, Skip).unwrap();
    assert_eq!(
        packet,
        crate::live::frame(1, 1, Some(&[0; 8]), &first, false)
    );
    assert_eq!(t.last_sent(), 1);
    let mut second = first;
    second[6] = 1;
    assert!(t.publish(4, 1, &second, false, Protected).is_none());
    assert!(t.publish(5, 1, &[5; 8], false, Skip).is_none());
    assert_eq!(
        t.publish(6, 1, &[6; 8], false, Skip).unwrap(),
        crate::live::frame(4, 1, Some(&first), &second, false)
    );
    assert_eq!(t.skipped, 4);
    assert_eq!(t.stats()["snapshotRetries"], 2);
}
