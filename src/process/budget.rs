// SPDX-License-Identifier: MPL-2.0
//! Optional supervision of a hosted game's process group. Accounting runs
//! independently of the room loop, even when no seats are connected.
use super::usage::{self, Member};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{
    fmt,
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_millis(100);

pub fn description() -> serde_json::Value {
    serde_json::json!({"platformSupported":cfg!(any(target_os="macos",target_os="linux")),
        "enabledByDefault":false,"sampleIntervalMs":INTERVAL.as_millis(),
        "maxProcesses":usage::MAX_GROUP,"flags":["--worker-rss-mib","--worker-cpu-pct","--worker-processes"]})
}

#[derive(clap::Args, Clone, Copy, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Budget {
    /// Stop a game group above this sampled total resident memory in MiB.
    #[arg(long="worker-rss-mib",value_parser=clap::value_parser!(u32).range(1..=1048576))]
    #[serde(skip_serializing_if = "Option::is_none")]
    rss_mib: Option<u32>,
    /// Sustained group CPU budget. 100 is one core. Short bursts are allowed.
    #[arg(long="worker-cpu-pct",value_parser=clap::value_parser!(u32).range(1..=65536))]
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu_pct: Option<u32>,
    /// Cap the sampled process count, including the game and its helpers.
    #[arg(long="worker-processes",value_parser=clap::value_parser!(u32).range(1..=1024))]
    #[serde(skip_serializing_if = "Option::is_none")]
    processes: Option<u32>,
}

#[derive(Default, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    samples: u64,
    processes: usize,
    peak_processes: usize,
    resident_bytes: u64,
    peak_resident_bytes: u64,
    observed_cpu_micros: u64,
    excess_cpu_micros: u64,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub reason: &'static str,
    observed: u64,
    limit: u64,
}
impl Failure {
    pub fn step(ms: u32, elapsed: Duration) -> Self {
        Self {
            reason: "worker_step_ms",
            observed: elapsed.as_millis().min(u128::from(u64::MAX)) as u64,
            limit: u64::from(ms),
        }
    }
    fn unavailable() -> Self {
        Self {
            reason: "worker_accounting_unavailable",
            observed: 0,
            limit: 0,
        }
    }
}
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.reason {
            "worker_accounting_unavailable" => {
                write!(f, "worker process group accounting unavailable")
            }
            "worker_step_ms" => write!(f, "worker step exceeded {} ms", self.limit),
            _ => write!(
                f,
                "{} exceeded (observed {}, limit {})",
                self.reason, self.observed, self.limit
            ),
        }
    }
}
impl std::error::Error for Failure {}

struct Tracker {
    previous: Vec<Member>,
    last: Instant,
    report: Report,
}
impl Tracker {
    fn new() -> Self {
        Self {
            previous: Vec::new(),
            last: Instant::now(),
            report: Report::default(),
        }
    }
    fn observe(
        &mut self,
        members: &mut Vec<Member>,
        now: Instant,
        budget: Budget,
    ) -> Result<(), Failure> {
        let elapsed = now.saturating_duration_since(self.last);
        self.last = now;
        members.sort_unstable_by_key(|p| p.pid);
        let mut previous = self.previous.iter().peekable();
        let mut delta = 0u64;
        let mut rss = 0u64;
        for member in members.iter() {
            while previous.peek().is_some_and(|p| p.pid < member.pid) {
                previous.next();
            }
            let old = previous
                .peek()
                .filter(|p| p.pid == member.pid && p.started == member.started)
                .map_or(0, |p| p.usage.cpu_micros);
            delta = delta.saturating_add(member.usage.cpu_micros.saturating_sub(old));
            rss = rss.saturating_add(member.usage.resident_bytes);
        }
        std::mem::swap(members, &mut self.previous);
        let r = &mut self.report;
        r.samples += 1;
        r.processes = self.previous.len();
        r.peak_processes = r.processes.max(r.peak_processes);
        r.resident_bytes = rss;
        r.peak_resident_bytes = rss.max(r.peak_resident_bytes);
        r.observed_cpu_micros = r.observed_cpu_micros.saturating_add(delta);
        if let Some(n) = budget.processes
            && r.processes > n as usize
        {
            return Err(Failure {
                reason: "worker_processes",
                observed: r.processes as u64,
                limit: n.into(),
            });
        }
        if let Some(n) = budget.rss_mib
            && rss > (u64::from(n) << 20)
        {
            return Err(Failure {
                reason: "worker_rss_bytes",
                observed: rss,
                limit: u64::from(n) << 20,
            });
        }
        if let Some(pct) = budget.cpu_pct {
            // A leaky bucket measures sustained CPU use over monotonic time.
            // Idle time pays off debt but cannot bank unlimited future credit.
            let allowance =
                (elapsed.as_micros() * u128::from(pct) / 100).min(u128::from(u64::MAX)) as u64;
            r.excess_cpu_micros = r
                .excess_cpu_micros
                .saturating_add(delta)
                .saturating_sub(allowance);
            let limit = (u64::from(pct) * 10_000).max(250_000);
            if r.excess_cpu_micros > limit {
                return Err(Failure {
                    reason: "worker_excess_cpu_micros",
                    observed: r.excess_cpu_micros,
                    limit,
                });
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Shared {
    report: Mutex<Report>,
    failure: OnceLock<Failure>,
}

pub(super) struct Monitor {
    shared: Arc<Shared>,
    checks: Option<mpsc::SyncSender<mpsc::SyncSender<()>>>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Monitor {
    pub fn start(pid: u32, budget: Budget) -> Result<Option<Self>> {
        if budget.rss_mib.is_none() && budget.cpu_pct.is_none() && budget.processes.is_none() {
            return Ok(None);
        }
        let shared = Arc::new(Shared::default());
        let data = Arc::clone(&shared);
        let (tx, rx) = mpsc::sync_channel::<mpsc::SyncSender<()>>(1);
        let mut tracker = Tracker::new();
        let thread = thread::Builder::new()
            .name("robio-worker-budget".into())
            .spawn(move || {
                let mut members = Vec::new();
                loop {
                    let notify = match rx.recv_timeout(INTERVAL) {
                        Ok(reply) => Some(reply),
                        Err(mpsc::RecvTimeoutError::Timeout) => None,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    };
                    members.clear();
                    let result = if usage::group(pid, &mut members).is_ok()
                        && members.iter().any(|m| m.pid == pid)
                    {
                        tracker.observe(&mut members, Instant::now(), budget)
                    } else {
                        Err(Failure::unavailable())
                    };
                    *data.report.lock().unwrap() = tracker.report;
                    if let Err(reason) = result {
                        // The owner joins this thread before reaping the leader.
                        // Publish the reason before interrupting a blocked exchange.
                        let _ = data.failure.set(reason);
                        super::worker::interrupt_group(pid);
                        return;
                    }
                    if let Some(reply) = notify {
                        let _ = reply.send(());
                    }
                }
            })?;
        Ok(Some(Self {
            shared,
            checks: Some(tx),
            thread: Some(thread),
        }))
    }
    pub fn check(&self) -> Result<()> {
        if let Some(reason) = self.shared.failure.get() {
            return Err((*reason).into());
        }
        if self.thread.as_ref().is_none_or(|t| t.is_finished()) {
            return Err(Failure::unavailable().into());
        }
        Ok(())
    }
    pub fn baseline(&self) -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        let sent = self
            .checks
            .as_ref()
            .context("worker monitor stopped")?
            .send(tx);
        let done = sent.is_ok() && rx.recv_timeout(super::TIMEOUT).is_ok();
        self.check()?;
        if !done {
            return Err(Failure::unavailable().into());
        }
        Ok(())
    }
    pub fn report(&self) -> Report {
        *self.shared.report.lock().unwrap()
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        self.checks.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::usage::Usage;
    use super::*;
    fn member(pid: u32, started: u64, cpu_micros: u64) -> Member {
        Member {
            pid,
            started,
            usage: Usage {
                cpu_micros,
                resident_bytes: 1024,
            },
        }
    }
    #[test]
    fn budget_tracks_reused_pids_and_bounds_idle_credit() {
        let mut t = Tracker::new();
        let at = t.last;
        let b = Budget {
            cpu_pct: Some(50),
            ..Budget::default()
        };
        let mut group = vec![member(8, 2, 100_000), member(3, 1, 150_000)];
        t.observe(&mut group, at + Duration::from_millis(100), b)
            .unwrap();
        assert_eq!(t.report.excess_cpu_micros, 200_000);
        group = vec![member(3, 1, 150_000), member(8, 3, 50_000)];
        t.observe(&mut group, at + Duration::from_secs(120), b)
            .unwrap();
        assert_eq!(t.report.observed_cpu_micros, 300_000);
        assert_eq!(t.report.excess_cpu_micros, 0);
        group = vec![member(3, 1, 1_150_000)];
        t.observe(&mut group, at + Duration::from_secs(121), b)
            .unwrap();
        assert_eq!(t.report.peak_processes, 2);
        assert_eq!(t.report.peak_resident_bytes, 2048);
        assert_eq!(t.report.excess_cpu_micros, 500_000);
        group = vec![member(3, 1, 1_250_000)];
        let failure = t
            .observe(&mut group, at + Duration::from_millis(121_100), b)
            .unwrap_err();
        assert_eq!(failure.observed, 550_000);
        assert_eq!(failure.limit, 500_000);
    }
}
