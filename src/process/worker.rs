// SPDX-License-Identifier: MPL-2.0
//! Game commands own one process group. Hosted commands enter a small exec
//! helper first so no Rust setup runs between fork and exec in a threaded host.
use super::budget::{Budget, Monitor, Report};
use anyhow::{Context, Result, ensure};
use nix::{
    errno::Errno,
    libc,
    sys::{
        resource::{Resource, getrlimit, rlim_t, setrlimit},
        signal::{Signal, killpg},
        stat::{Mode, umask},
    },
    unistd::Pid,
};
use std::{
    env, fs, io,
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    path::Path,
    process::{Child, Command, Stdio},
};

const FILES: u32 = 1024;
const FILE_MIB: u32 = 64;

#[derive(clap::Args, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    /// Cap game worker file descriptors per process. Lower OS limits still apply.
    #[arg(long="worker-fds", default_value_t=FILES, value_parser=clap::value_parser!(u32).range(32..=65536))]
    descriptors: u32,
    /// Cap each regular file written by the game worker, in MiB.
    #[arg(long="worker-file-mib", default_value_t=FILE_MIB, value_parser=clap::value_parser!(u32).range(1..=4096))]
    file_mib: u32,
    /// Deadline per game step after initialization in milliseconds. Default 5000.
    #[arg(long="worker-step-ms",value_parser=clap::value_parser!(u32).range(1..=5000))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_ms: Option<u32>,
    #[command(flatten)]
    #[serde(flatten)]
    budget: Budget,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            descriptors: FILES,
            file_mib: FILE_MIB,
            step_ms: None,
            budget: Budget::default(),
        }
    }
}

impl Limits {
    fn command(self, args: &[String]) -> Result<Command> {
        let mut command = Command::new(env::current_exe()?);
        command.env_clear();
        for name in ["PATH", "LANG", "LC_ALL", "TZ"] {
            if let Some(v) = env::var_os(name) {
                command.env(name, v);
            }
        }
        command
            .arg("__worker")
            .arg("--worker-fds")
            .arg(self.descriptors.to_string())
            .arg("--worker-file-mib")
            .arg(self.file_mib.to_string())
            .arg("--")
            .args(args);
        Ok(command)
    }

    pub fn exec(self, args: &[String]) -> Result<()> {
        let program = args.first().context("missing game command")?;
        // The CLI itself may have inherited descriptors without FD_CLOEXEC
        // from a launcher. Only 0, 1 and 2 are part of our worker contract.
        let entries = fs::read_dir("/dev/fd")
            .or_else(|_| fs::read_dir("/proc/self/fd"))
            .context("listing inherited game descriptors")?;
        for entry in entries {
            let fd: i32 = entry?.file_name().to_string_lossy().parse()?;
            if fd > 2 {
                // SAFETY: F_SETFD takes an integer flag, never a pointer.
                // Marking the iterator's fd is harmless. It closes before exec.
                let rc = unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
                if rc == -1 && Errno::last() != Errno::EBADF {
                    return Err(io::Error::last_os_error()).context("isolating game descriptors");
                }
            }
        }
        let private = Mode::S_IRWXG | Mode::S_IRWXO;
        let inherited = umask(private);
        umask(inherited | private);
        for (resource, cap) in [
            (Resource::RLIMIT_CORE, 0),
            (Resource::RLIMIT_NOFILE, u64::from(self.descriptors)),
            (Resource::RLIMIT_FSIZE, u64::from(self.file_mib) << 20),
        ] {
            let (soft, hard) = getrlimit(resource)?;
            let limit = soft.min(hard).min(rlim_t::try_from(cap)?);
            setrlimit(resource, limit, limit).with_context(|| format!("limiting {resource:?}"))?;
        }
        Err(Command::new(program).args(&args[1..]).exec()).context("executing game command")
    }
}

pub struct ProjectWorker {
    child: Option<Child>,
    monitor: Option<Monitor>,
    isolated: Option<crate::release::Stage>,
}
pub(super) fn interrupt_group(pid: u32) {
    // The monitor never waits or reaps. The room owns cleanup and reaping.
    if let Ok(id) = i32::try_from(pid)
        && id > 1
        && matches!(owned_exit(pid), Ok(false))
    {
        let _ = killpg(Pid::from_raw(id), Signal::SIGKILL);
    }
}
impl ProjectWorker {
    pub fn game(
        root: &Path,
        p: &crate::project::Project,
        channel: UnixStream,
        limits: Option<Limits>,
    ) -> Result<Self> {
        if !p.isolated() {
            return Self::launch(root, &p.command, channel, limits, None, p.tick_hz);
        }
        let limits = limits.unwrap_or_default();
        #[cfg(target_os = "linux")]
        ensure!(
            limits.budget == Budget::default(),
            "Linux isolated games require external process-group budgets"
        );
        let plan = super::isolation::prepare(root, p)?;
        Self::launch(
            root,
            &plan.args,
            channel,
            Some(limits),
            Some(plan.dir),
            p.tick_hz,
        )
    }

    fn launch(
        root: &Path,
        args: &[String],
        channel: UnixStream,
        limits: Option<Limits>,
        isolated: Option<crate::release::Stage>,
        tick_hz: u8,
    ) -> Result<Self> {
        let mut command = match limits {
            Some(limits) => limits.command(args)?,
            None => {
                let mut command = Command::new(&args[0]);
                command.args(&args[1..]);
                command
            }
        };
        if isolated.is_some() {
            command
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("LANG", "C")
                .env("TZ", "UTC")
                .stderr(Stdio::null());
        }
        let child = command
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("ROBIO_TICK_HZ", tick_hz.to_string())
            .process_group(0)
            .current_dir(isolated.as_ref().map_or(root, |stage| stage.path()))
            .stdin(Stdio::from(OwnedFd::from(channel)))
            .stdout(Stdio::null())
            .spawn()
            .context("starting project game")?;
        let id = child.id();
        let mut worker = Self {
            child: Some(child),
            monitor: None,
            isolated,
        };
        if let Some(limits) = limits {
            worker.monitor = Monitor::start(id, limits.budget)?;
        }
        Ok(worker)
    }
    pub fn check_budget(&self, initial: bool) -> Result<()> {
        if let Some(monitor) = &self.monitor {
            if initial {
                monitor.baseline()?;
            } else {
                monitor.check()?;
            }
        }
        Ok(())
    }
    pub fn group_usage(&self) -> Option<Report> {
        self.monitor.as_ref().map(Monitor::report)
    }

    pub fn usage(&self) -> Option<super::usage::Usage> {
        // A Linux namespace launcher is not the game. Never report the
        // launcher's usage as the game process's resource consumption.
        if cfg!(target_os = "linux") && self.isolated.is_some() {
            return None;
        }
        super::usage::sample(self.child.as_ref()?.id())
    }

    pub fn exited(&self) -> Result<bool> {
        let Some(child) = &self.child else {
            return Ok(true);
        };
        owned_exit(child.id())
    }
    pub fn stop(&mut self) -> Result<()> {
        drop(self.monitor.take());
        let Some(child) = &self.child else {
            return Ok(());
        };
        let group = Pid::from_raw(child.id().try_into()?);
        ensure!(group.as_raw() > 1, "invalid project process group");
        // Verify wait ownership even during error unwinding. In particular,
        // never act on an old group number if another reaper took this child.
        self.exited()?;
        let signal = killpg(group, Signal::SIGKILL);
        #[cfg(target_os = "macos")]
        let signal = if signal == Err(Errno::EPERM) {
            // Darwin can close the game socket and stop accepting signals
            // before the exiting leader is visible to waitid. Keep the PID
            // reserved while waiting briefly for that transition. Retry the
            // group signal for helpers. Propagate denial for a live game.
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
            while !self.exited()? && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            match killpg(group, Signal::SIGKILL) {
                Err(Errno::EPERM) if self.exited()? => Ok(()),
                result => result,
            }
        } else {
            signal
        };
        let mut child = self.child.take().unwrap();
        if signal.is_err() {
            let _ = child.kill();
        }
        child.wait().context("reaping project worker")?;
        match signal {
            Ok(()) | Err(Errno::ESRCH) => Ok(()),
            Err(e) => Err(e).context("stopping project process group"),
        }
    }
}
fn owned_exit(pid: u32) -> Result<bool> {
    // Don't reap the leader until stop has signalled its group. Reaping
    // first allows a subsequent unrelated process to reuse its numeric ID.
    loop {
        // SAFETY: zero is the no-event sentinel for si_pid. waitid gets a
        // writable siginfo_t and only inspects the child this object owns.
        let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == 0 {
            // SAFETY: the record is initialized and only child events are requested.
            return Ok(unsafe { info.si_pid() } != 0);
        }
        if Errno::last() != Errno::EINTR {
            return Err(io::Error::last_os_error()).context("checking project worker");
        }
    }
}

impl Drop for ProjectWorker {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[test]
fn socket_eof_during_worker_exit_does_not_block_recovery() -> Result<()> {
    use std::io::Read;
    let args = ["/bin/sh".into(), "-c".into(), "exit 37".into()];
    for _ in 0..64 {
        let (mut stream, child) = UnixStream::pair()?;
        // Match production setup. Darwin rejects SO_RCVTIMEO once a fast
        // child has closed its end of the socket.
        stream.set_read_timeout(Some(super::TIMEOUT))?;
        let mut worker = ProjectWorker::launch(Path::new("."), &args, child, None, None, 30)?;
        assert_eq!(stream.read(&mut [0])?, 0);
        worker.stop()?;
        worker.stop()?;
        assert!(worker.exited()?);
    }
    Ok(())
}
