# SPDX-License-Identifier: MPL-2.0
"""Emit only fixed alert codes. Requires local operator access to a durable room."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import time


def invoke(*args, timeout=10):
    output = subprocess.run([os.getenv("ROBIO", "robio"), *args, "--json"],
                            capture_output=True, timeout=timeout, check=True)
    result = json.loads(output.stdout)
    if not result["ok"]:
        raise ValueError("request failed")
    return result


def sample(status, free_bytes, previous=None):
    counters = dict(late=status["lateLoops"], discarded=status["discardedWallUs"],
                    restarts=status["workerRestarts"], uptime=status["wallSeconds"],
                    resumes=[s["resumes"] for s in status["seats"]])
    old = previous or {}
    alerts = []
    if old and counters["uptime"] < old["uptime"]:
        alerts.append("host_restarted")
        old = {}
    if counters["late"] > old.get("late", 0) or counters["discarded"] > old.get("discarded", 0):
        alerts.append("late_ticks")
    if counters["restarts"] > old.get("restarts", 0):
        alerts.append("worker_restarted")
    if old and any(a-b >= 3 for a, b in zip(counters["resumes"], old["resumes"])):
        alerts.append("reconnect_loop")
    journal = status["journalUsage"]
    if any(journal["remaining"+key] * 10 <= journal["max"+key] for key in ("Bytes", "Ticks")):
        alerts.append("journal_low")
    if free_bytes < 1 << 30:
        alerts.append("disk_low")
    return alerts, counters


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("room", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--watch", action="store_true", help="compare samples every 30 seconds")
    mode.add_argument("--replay", type=Path, metavar="GAME", help="verify a stopped trusted game")
    parser.add_argument("--isolate", action="store_true", help="require isolation for replay")
    parser.add_argument("--receipt", type=Path, help="trusted backup receipt for this exact journal")
    args = parser.parse_args()
    if bool(args.replay) != bool(args.receipt):
        parser.error("use --replay and --receipt together")
    prior = None
    while True:
        try:
            if args.replay:
                expected = json.loads(args.receipt.read_bytes())["replay"]
                actual = invoke("replay", args.room / "match.rbj", "--project", args.replay,
                                *(["--isolate"] if args.isolate else []), timeout=3600)
                fields = ("journalHash", "ticks", "matchNumber", "matchTick", "contractId", "accessRecords")
                alerts = [] if all(actual[k] == expected[k] for k in fields) else ["replay_mismatch"]
            else:
                status = invoke("room", "status", args.room)
                alerts, prior = sample(status, shutil.disk_usage(args.room).free, prior)
        except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
            alerts = ["replay_failed" if args.replay else "status_unavailable"]
            prior = None
        print(json.dumps({"ok": not alerts, "alerts": alerts}), flush=True)
        if not args.watch:
            return int(bool(alerts))
        time.sleep(30)


if __name__ == "__main__":
    raise SystemExit(main())
