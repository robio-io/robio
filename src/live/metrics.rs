// SPDX-License-Identifier: MPL-2.0
//! Bounded room telemetry. Only the local operator ever sees private room health.
use super::{Seat, Traffic};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const WINDOW: usize = 1024;
pub(super) struct Metrics {
    started: Instant,
    samples: [u32; WINDOW],
    count: u64,
    pub late: u64,
    pub discarded: Duration,
    pub recovered: Duration,
    deferred: Duration,
    pub peak: Duration,
}
impl Metrics {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            samples: [0; WINDOW],
            count: 0,
            late: 0,
            discarded: Duration::ZERO,
            recovered: Duration::ZERO,
            deferred: Duration::ZERO,
            peak: Duration::ZERO,
        }
    }
    // Never advance a new match or a newly occupied room for an old stall.
    pub fn reset_pacing(&mut self) {
        self.discarded += std::mem::take(&mut self.deferred);
    }

    // Keep at most three immediately due ticks. At full input rate a permanent
    // phase shift would leave every subsequent command stuck behind the stall.
    // Recover short overruns gradually, without compressing a busy tick further.
    pub fn schedule(&mut self, previous: Instant, now: Instant, period: Duration) -> Instant {
        let next = previous + period;
        if now > next {
            self.late += 1;
            let lag = now - next;
            let cap = period * 2;
            if lag > cap {
                let overflow = lag - cap;
                // A system sleep or sustained overload must not cause unbounded
                // catch-up. One second is also the paced input window.
                let window = Duration::from_secs(1);
                if lag >= window {
                    self.reset_pacing();
                    self.discarded += overflow;
                } else {
                    let keep = overflow.min(window - self.deferred);
                    self.deferred += keep;
                    self.discarded += overflow - keep;
                }
                return now - cap;
            }
        } else if !self.deferred.is_zero() {
            // Shorten a normal period by at most 20% (1.25x tick rate).
            let credit = self.deferred.min(period / 5).min((next - now) / 2);
            self.deferred -= credit;
            self.recovered += credit;
            return next - credit;
        }
        next
    }
    pub fn record(&mut self, elapsed: Duration) {
        self.samples[self.count as usize % WINDOW] =
            elapsed.as_micros().min(u32::MAX.into()) as u32;
        self.count += 1;
        self.peak = self.peak.max(elapsed);
    }
    pub fn seconds(&self) -> f64 {
        self.started.elapsed().as_secs_f64().max(1e-9)
    }
    pub fn traffic(&self, seats: &[Seat]) -> Value {
        let mut total = Traffic::default();
        for seat in seats {
            total.add(&seat.traffic);
        }
        total.report(self.seconds())
    }
    pub fn recent(&self) -> Value {
        let len = self.count.min(WINDOW as u64) as usize;
        if len == 0 {
            return Value::Null;
        }
        // Sort only on request. The game loop does no allocation to record a sample.
        let mut window = self.samples[..len].to_vec();
        window.sort_unstable();
        let percentile = |pct: usize| window[(len * pct).div_ceil(100) - 1];
        json!({"count":len,"p50":percentile(50),"p95":percentile(95),"p99":percentile(99),"max":window[len-1]})
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_stalls_preserve_the_clock_and_long_stalls_bound_the_burst() {
        let mut m = Metrics::new();
        let start = Instant::now();
        let period = Duration::from_millis(20);
        let late = start + Duration::from_millis(23);
        let next = m.schedule(start, late, period);
        assert_eq!(next, start + period);
        assert_eq!(m.schedule(next, late, period), start + period * 2);
        assert_eq!(m.late, 1);
        assert!(m.discarded.is_zero());
        let now = start + period * 100;
        let mut target = m.schedule(start, now, period);
        let mut burst = 0;
        while target <= now {
            burst += 1;
            target = m.schedule(target, now, period);
        }
        assert_eq!(burst, 3);
        assert_eq!(m.discarded, period * 97);
        assert_eq!(target, now + period);
    }
    #[test]
    fn a_stall_drains_at_a_bounded_rate_under_continuous_input() {
        let mut m = Metrics::new();
        let start = Instant::now();
        let period = Duration::from_millis(30);
        let now = start + period * 20;
        let mut target = m.schedule(start, now, period);
        for _ in 0..3 {
            assert!(target <= now);
            target = m.schedule(target, now, period);
        }
        assert!(target > now);
        // Each tick consumes one input. Recover the original phase without
        // skipping a tick, even when commands continue arriving at full rate.
        for _ in 0..100 {
            let next = m.schedule(target, target, period);
            assert!((period * 4 / 5..=period).contains(&(next - target)));
            target = next;
        }
        assert_eq!(target, start + period * 104);
        assert_eq!(m.recovered, period * 17);
        assert!(m.deferred.is_zero() && m.discarded.is_zero());
    }
    #[test]
    fn repeated_stalls_are_bounded_and_idle_resets_pacing() {
        let mut m = Metrics::new();
        let period = Duration::from_millis(20);
        let mut target = Instant::now();
        for _ in 0..2 {
            target = m.schedule(target, target + Duration::from_millis(860), period);
        }
        assert_eq!(m.deferred, Duration::from_secs(1));
        assert_eq!(m.discarded, Duration::from_millis(600));
        m.reset_pacing();
        assert_eq!(m.discarded, Duration::from_millis(1600));
        assert_eq!(m.schedule(target, target, period), target + period);
    }
    #[test]
    fn recent_statistics_evict_old_outliers_but_peak_persists() {
        let mut m = Metrics::new();
        assert!(m.recent().is_null());
        m.record(Duration::from_secs(1));
        assert_eq!(m.recent()["p99"], 1000000);
        for i in 1..=WINDOW {
            m.record(Duration::from_micros(i as u64));
        }
        assert_eq!(
            m.recent(),
            json!({"count":1024,"p50":512,"p95":973,"p99":1014,"max":1024})
        );
        assert_eq!(m.peak, Duration::from_secs(1));
    }
}
