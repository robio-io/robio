# SPDX-License-Identifier: MPL-2.0
"""Run single-command local deployment checks in a private disposable home."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

PRIMARY = ["cards", "duel", "slayer", "ctf", "payload", "heroes", "royale"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--all", action="store_true", help="include the 100 small rule examples")
    parser.add_argument("--isolate", action="store_true", help="require OS worker isolation for the full preflight")
    args = parser.parse_args()
    cli = shutil.which(os.environ.get("ROBIO", "target/release/robio"))
    if not cli or not __debug__:
        parser.error("build the CLI or set ROBIO and keep assertions enabled")
    binary = Path(cli).resolve()
    with tempfile.TemporaryDirectory(prefix="robio preflight ") as base:
        root = Path(base)
        home = root / "profile"
        env = dict(os.environ, ROBIO_HOME=str(home), TMPDIR=base)

        def run(*cmd):
            proc = subprocess.run([binary, *cmd, "--json"], env=env, cwd=root,
                                  capture_output=True, timeout=45)
            result = json.loads(proc.stdout)
            assert proc.returncode == 0 and result["ok"], (cmd[0], result.get("message"))
            return result

        games = PRIMARY.copy()
        if args.all:
            games.extend(g["id"] for g in run("lab", "--list")["games"])
            assert len(set(games)) == len(games) == 107
        seats = checks = views = loads = commands = 0
        for game in games:
            project = root / game
            contract = run("init", project, "--example", game)["contractId"]
            files = {p.name: p.read_bytes() for p in project.iterdir() if p.is_file()}
            result = run("preflight", project, *(["--isolate"] if args.isolate else []))
            assert result["workerIsolation"] == args.isolate
            assert ("--isolate" in result["next"]) == args.isolate
            assert result["scope"] == "loopback" and result["contractId"] == contract, game
            assert result["package"]["signatureVerified"] and result["package"]["temporarySigner"]
            assert result["scenario"]["directMatchesWire"]
            assert result["scenario"]["participants"] == result["seats"]
            assert result["scenario"]["seatsWithExpectations"] == result["seats"], game
            checks += result["scenario"]["checks"]
            if game == "royale":
                assert result["scenario"]["checks"] == 300
                assert result["load"]["performance"]["ackMs"]["count"] == 1001
            host = result["host"]
            assert host["tls"] and host["reopened"] and host["browserBundleVerified"]
            assert host["ticketRotated"] and host["replayVerified"] and host["accessRecords"] == 4
            assert not result["billed"] and not result["uploaded"]
            assert not any(k in json.dumps(result) for k in
                           ("developerId", "releaseId", "roomKey", "adminKey", "robio1_", "certificatePem"))
            commands += int(host["inputAcknowledged"])
            seats += result["seats"]
            views += result["scenario"]["checkpoint"]["comparedViews"]
            if result["protocol"] == 2:
                load = result["load"]
                assert load["network"]["rttMs"] == 120 and not load["violations"]
                assert load["assertions"]["trafficVerified"] and load["assertions"]["allInputsAcknowledged"]
                loads += 1
            else:
                assert "load" not in result
            assert not home.exists() and not list(root.glob(".robio-build-*")), game
            assert {p.name: p.read_bytes() for p in project.iterdir() if p.is_file()} == files
        print(json.dumps(dict(games=len(games), workerIsolation=args.isolate, socketSeats=seats, expectedViews=checks, impairedLoads=loads,
                              restoredViews=views, liveInputs=commands, hostStarts=len(games)*2,
                              replayChecks=len(games)*2, temporaryIdentitiesRemoved=True)))


if __name__ == "__main__":
    main()
