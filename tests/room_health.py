# SPDX-License-Identifier: MPL-2.0
"""Verify alert thresholds, redaction and replay comparison against a real backup."""
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/room_health.py"


def main():
    sample = runpy.run_path(str(SCRIPT))["sample"]
    status = dict(lateLoops=0, discardedWallUs=0, workerRestarts=0, wallSeconds=1,
                  seats=[dict(resumes=7, ticket="secret")], privateView="secret",
                  journalUsage=dict(remainingBytes=100, maxBytes=100, remainingTicks=20, maxTicks=100))
    alerts, before = sample(status, 1 << 30)
    assert not alerts and "secret" not in json.dumps(before)
    status.update(discardedWallUs=1, workerRestarts=1, wallSeconds=31)
    status["seats"][0]["resumes"] += 3
    status["journalUsage"]["remainingTicks"] = 10
    alerts, after = sample(status, 0, before)
    assert alerts == ["late_ticks", "worker_restarted", "reconnect_loop", "journal_low", "disk_low"]
    assert sample(status, 1 << 30, after)[0] == ["journal_low"]

    cli = Path(shutil.which(os.getenv("ROBIO", "target/release/robio"))).resolve()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        env = dict(os.environ, ROBIO_HOME=str(root / "home"), ROBIO=str(cli))

        def check(expected, *args):
            p = subprocess.run([sys.executable, SCRIPT, "room", *args], capture_output=True,
                               env=env, cwd=root, timeout=15)
            assert p.returncode == int(bool(expected)) and not p.stderr
            assert json.loads(p.stdout) == {"ok": not expected, "alerts": expected}, p.stdout

        host = subprocess.run([cli, "host", "game", "--example", "cards", "--state", "room",
                               "--stop-on-eof", "--port", "0", "--json"], input=b"", capture_output=True,
                              env=env, cwd=root, timeout=15, check=True)
        assert json.loads(host.stdout.splitlines()[-1])["event"] == "stopped"
        check(["status_unavailable"])
        receipt = subprocess.check_output([cli, "backup", "room", "--project", "game",
                                           "--out", "test.rbb", "--json"], env=env, cwd=root, timeout=15)
        path = root / "receipt.json"
        path.write_bytes(receipt)
        args = ("--replay", "game", "--receipt", path)
        check([], *args)
        changed = json.loads(receipt)
        changed["replay"]["journalHash"] = "secret"
        path.write_text(json.dumps(changed))
        check(["replay_mismatch"], *args)
        path.write_text("secret")
        check(["replay_failed"], *args)
    print("Room alerts, redaction and backup receipt verification passed")


if __name__ == "__main__":
    main()
