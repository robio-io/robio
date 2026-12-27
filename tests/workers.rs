// SPDX-License-Identifier: MPL-2.0
//! Observe resources and helper lifetimes from outside the game. A lock is
//! released by the kernel on helper exit even when a process becomes a zombie.
use serde_json::{Value, json};
use std::{
    fs::{self, File, TryLockError},
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

const CLI: &str = env!("CARGO_BIN_EXE_robio");
const RULES: &str = r#"
import errno, os, resource, signal, subprocess, sys, threading, time
from pathlib import Path

assert 'PRIVATE_PARENT_VAR' not in os.environ
assert sys.argv[1:] == ['with space', '--json', '--', '-v']
assert os.getpid() == os.getpgrp()
try:
    os.fstat(57)
except OSError as e:
    assert e.errno == errno.EBADF
else:
    raise Exception("leaked launcher descriptor")
assert resource.getrlimit(resource.RLIMIT_CORE) == (0,0)
assert max(resource.getrlimit(resource.RLIMIT_NOFILE)) <= 64
assert max(resource.getrlimit(resource.RLIMIT_FSIZE)) <= 1048576
signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
with open('output', 'wb',buffering=0) as f:
    f.seek(1048576)
    try:
        f.write(b'x')
        f.flush()
    except OSError as e:
        assert e.errno == errno.EFBIG
    else:
        raise Exception("worker exceeded file budget")
    finally:
        f.seek(0)
assert os.stat('output').st_mode & 0o077 == 0
index = 1 if Path("crash").exists() else 0
script = """
import fcntl, sys, time
f = open(sys.argv[1], "wb")
fcntl.flock(f, fcntl.LOCK_EX)
print("locked", flush=True)
time.sleep(20)
"""
child = subprocess.Popen([sys.executable,'-c',script,'lock'+str(index)],
                         stdin=subprocess.DEVNULL,stdout=subprocess.PIPE)
assert child.stdout.readline() == b'locked\n'
if Path('fail-init').exists():
    sys.exit(3)
def watch():
    while not Path("crash").exists():
        time.sleep(.02)
    os._exit(37)
if index == 0:
    threading.Thread(target=watch,daemon=True).start()
def step(tick, commands):
    return [b'a',b'b']
"#;
struct Room {
    root: PathBuf,
    child: Option<Child>,
}
impl Drop for Room {
    fn drop(&mut self) {
        self.stop();
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl Room {
    fn new(label: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("robio workers {} {label}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let manifest = json!({"protocol":1,"seats":2,"tickHz":0,
            "command":["python3","game.py","with space","--json","--","-v"]});
        fs::write(root.join("robio.json"), manifest.to_string()).unwrap();
        fs::write(
            root.join("game.py"),
            format!("{RULES}\n{}", include_str!("../examples/loop.py")),
        )
        .unwrap();
        Self { root, child: None }
    }
    fn start(&mut self, ok: bool) {
        let result = self.limited(ok, &[]);
        if ok {
            assert_eq!(
                result["workerLimits"],
                json!({"descriptors":64,"fileMib":1})
            );
        }
    }
    fn limited(&mut self, ok: bool, args: &[&str]) -> Value {
        let launcher = r#"
import os, sys
with open("parent-only", "wb") as f:
    os.dup2(f.fileno(),57,inheritable=True)
    os.execv(sys.argv[1],sys.argv[1:])
"#;
        let mut command = Command::new("python3");
        command
            .current_dir(&self.root)
            .env("PRIVATE_PARENT_VAR", "secret")
            .args([
                "-c",
                launcher,
                CLI,
                "host",
                ".",
                "--port",
                "0",
                "--invites",
                "op.json",
                "--journal",
                "log.rbj",
                "--worker-fds",
                "64",
                "--worker-file-mib",
                "1",
                "--json",
            ])
            .args(args)
            .stdout(Stdio::piped());
        self.child = Some(command.spawn().unwrap());
        let child = self.child.as_mut().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let result: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(result["ok"], ok, "{line}");
        if ok {
            assert_eq!(result["event"], "ready");
            assert!(self.locked(0));
        } else {
            assert!(!child.wait().unwrap().success());
            self.child = None;
        }
        result
    }
    fn status(&self) -> Value {
        let out = Command::new(CLI)
            .current_dir(&self.root)
            .args(["room", "status", "op.json", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }
    fn locked(&self, index: u8) -> bool {
        let file = File::open(self.root.join(format!("lock{index}"))).unwrap();
        match file.try_lock() {
            Ok(()) => false,
            Err(TryLockError::WouldBlock) => true,
            Err(e) => panic!("{e}"),
        }
    }
    fn released(&self, index: u8) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while self.locked(index) {
            assert!(Instant::now() < deadline, "leaked game helper {index}");
            sleep(Duration::from_millis(20));
        }
    }
    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if child.try_wait().unwrap().is_none() {
                let _ = Command::new("kill")
                    .args(["-TERM", &child.id().to_string()])
                    .status();
            }
            let status = child.wait().unwrap();
            if !std::thread::panicking() {
                assert!(status.success());
            }
        }
    }
}

#[test]
fn process_groups_are_independent_and_recovery_reapplies_limits() {
    let mut a = Room::new("a");
    let mut b = Room::new("b");
    a.start(true);
    b.start(true);
    fs::write(a.root.join("crash"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while a.status()["workerRestarts"] != 1 {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(50));
    }
    a.released(0);
    assert!(a.locked(1));
    let usage = &a.status()["workerUsage"];
    assert!(usage["residentBytes"].as_u64().unwrap() > 0);
    assert!(usage["cpuMicros"].is_u64());
    assert_eq!(a.status()["workerLimits"]["descriptors"], 64);
    a.stop();
    a.released(1);
    assert!(b.locked(0));
    assert_eq!(b.status()["workerRestarts"], 0);
    b.stop();
    b.released(0);
}

#[test]
fn worker_failure_during_startup_cleans_up_helpers() {
    let mut a = Room::new("startup");
    fs::write(a.root.join("fail-init"), "").unwrap();
    a.start(false);
    a.released(0);
    assert!(!a.root.join("op.json").exists());
}

#[test]
fn monitor_checks_initial_group_before_admission() {
    let mut room = Room::new("initial-budget");
    let result = room.limited(false, &["--worker-processes", "1"]);
    assert_eq!(
        result["workerLimit"],
        json!({"reason":"worker_processes","limit":1,"observed":2})
    );
    assert!(!room.root.join("op.json").exists());
    if room.root.join("lock0").exists() {
        room.released(0);
    }
}

#[test]
fn idle_room_supervises_memory_and_cpu_of_helpers_independently() {
    let mut other = Room::new("independent");
    other.limited(true, &["--worker-processes", "2"]);
    for (name, action, option, value, reason) in [
        (
            "resident",
            "data=bytearray(b'x'*(80*1024*1024))",
            "--worker-rss-mib",
            "64",
            "worker_rss_bytes",
        ),
        (
            "cpu",
            "end=time.monotonic()+4\nwhile time.monotonic()<end: pass",
            "--worker-cpu-pct",
            "5",
            "worker_excess_cpu_micros",
        ),
    ] {
        let mut room = Room::new(name);
        let path = room.root.join("game.py");
        // Only the original helper responds to the marker. Neither the
        // game nor any connection is active while it exceeds the limit.
        let source=fs::read_to_string(&path).unwrap()
            .replace("if Path(\"crash\").exists()", "if Path(\"load\").exists()")
            .replace("time.sleep(20)", &format!("if sys.argv[1]=='lock0':\n    import os\n    while not os.path.exists('load'): time.sleep(.01)\n    {}\ntime.sleep(20)",action.replace('\n',"\n    ")));
        fs::write(path, source).unwrap();
        let initial = room.limited(true, &[option, value]);
        assert_eq!(initial["workerGroupUsage"]["processes"], 2);
        assert!(
            initial["workerGroupUsage"]["residentBytes"]
                .as_u64()
                .unwrap()
                > 0
        );
        fs::write(room.root.join("load"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let status = room.status();
            if status["workerRestarts"] == 1 {
                let hit = &status["lastWorkerLimit"];
                assert_eq!(hit["reason"], reason, "{status}");
                assert!(hit["observed"].as_u64().unwrap() > hit["limit"].as_u64().unwrap());
                assert_eq!(status["workerLimits"], initial["workerLimits"]);
                assert_eq!(status["workerGroupUsage"]["processes"], 2);
                assert_eq!(status["tick"], 0);
                break;
            }
            assert!(Instant::now() < deadline, "monitor failed: {status}");
            sleep(Duration::from_millis(40));
        }
        room.released(0);
        assert!(room.locked(1));
        assert_eq!(other.status()["workerRestarts"], 0);
        assert!(other.locked(0));
        room.stop();
        room.released(1);
    }
}

#[test]
fn malformed_limits_fail_before_creating_the_room() {
    let room = Room::new("invalid-budget");
    for (option, limit) in [
        ("--worker-cpu-pct", "0"),
        ("--worker-rss-mib", "1048577"),
        ("--worker-processes", "1025"),
        ("--worker-step-ms", "5001"),
        ("--worker-step-ms", "0"),
    ] {
        let out = Command::new(CLI)
            .current_dir(&room.root)
            .args(["host", ".", "--state", "state", option, limit, "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{option}");
        assert!(!room.root.join("state").exists());
    }
}
