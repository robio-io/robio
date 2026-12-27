# SPDX-License-Identifier: MPL-2.0
"""Reproducible loopback application measurements with optional per-mode budgets."""
import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile

GAMES = ("duel", "slayer", "ctf", "payload", "heroes", "royale")
PROFILES = {"local": (0, 50, 0, 0, 0), "asymmetric": (120, 75, 20, 5, 10)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ticks", type=int, default=600)
    parser.add_argument("--hardware", required=True, help="non-sensitive hardware label")
    parser.add_argument("--budgets", type=Path, help="JSON object keyed by game then profile")
    args = parser.parse_args()
    binary = shutil.which(os.getenv("ROBIO", "target/release/robio"))
    if not binary or not __debug__ or not 1 <= args.ticks <= 36000:
        parser.error("build the CLI, keep assertions enabled and choose 1..36000 ticks")
    budgets = json.loads(args.budgets.read_bytes()) if args.budgets else None
    failed = False
    with tempfile.TemporaryDirectory() as tmp:
        for game in GAMES:
            project = Path(tmp) / game
            subprocess.run([binary, "init", project, "--example", game, "--json"],
                           check=True, stdout=subprocess.DEVNULL)
            for profile, (rtt, up, jitter, loss, reorder) in PROFILES.items():
                cmd = [binary, "load", project, "--ticks", args.ticks, "--seed", 42,
                       "--rtt-ms", rtt, "--uplink-pct", up, "--jitter-ms", jitter,
                       "--loss-pct", loss, "--reorder-pct", reorder, "--json"]
                if budgets is not None:
                    limits = budgets[game][profile]
                    for flag in ("max-p95-us", "max-down-kbps", "max-worker-rss-mib"):
                        cmd.extend(["--"+flag, limits[flag]])
                result = subprocess.run(list(map(str, cmd)), capture_output=True, timeout=300)
                run = json.loads(result.stdout)
                if result.returncode and run.get("code") != "budget_exceeded":
                    raise RuntimeError((game, profile, run.get("message")))
                failed |= not run["ok"]
                assert all(run["assertions"][key] for key in
                           ("allInputsAcknowledged", "allDeliveredViewsVerified", "trafficVerified"))
                record = {k: run[k] for k in ("inputTicks", "participants", "ticks", "trajectoryHash",
                          "performance", "workerUsage", "traffic", "violations", "network")}
                record.update(game=game, profile=profile, hardware=args.hardware,
                              system=platform.system(), arch=platform.machine())
                print(json.dumps(record), flush=True)
    raise SystemExit(int(failed))


if __name__ == "__main__":
    main()
