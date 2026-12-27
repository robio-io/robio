# SPDX-License-Identifier: MPL-2.0
"""Test a real terminal without printing or passing invitation secrets via argv."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import pty
import select
import shutil
import signal
import subprocess
import tempfile
import termios
import time


def prompt(binary, root, env, code):
    primary, terminal = pty.openpty()
    original = termios.tcgetattr(terminal)
    proc = subprocess.Popen([binary, "join", "--check", "--json"], cwd=root, env=env,
                            stdin=terminal, stdout=subprocess.PIPE, stderr=terminal)
    output = bytearray()

    def read_until_prompt():
        deadline = time.monotonic() + 8
        while b"(hidden)" not in output:
            if time.monotonic() > deadline or proc.poll() is not None:
                raise RuntimeError("missing private input prompt")
            if select.select([primary], [], [], .1)[0]:
                output.extend(os.read(primary, 1024))

    try:
        read_until_prompt()
        assert not (termios.tcgetattr(terminal)[3] & termios.ECHO)
        if code is None:
            proc.send_signal(signal.SIGINT)
        else:
            assert os.write(primary, code + b"\n") == len(code) + 1
        reply, _ = proc.communicate(timeout=10)
        assert termios.tcgetattr(terminal) == original
        while select.select([primary], [], [], 0)[0]:
            output.extend(os.read(primary, 1024))
        if code:
            assert code[:32] not in output and code[:32] not in reply
        result = json.loads(reply)
        assert "client" not in result and "roomKey" not in result
        assert (proc.returncode == 0) == result["ok"]
        return result
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        os.close(primary)
        os.close(terminal)


def full_room(binary, root, env):
    """Check every seat twice, across a restart, without starting the game."""
    def run(*args, code=None):
        result = subprocess.run([binary, *args, "--json"], cwd=root, env=env, input=code,
                                capture_output=True, timeout=15)
        assert result.returncode == 0, args[0]
        if code:
            assert code.strip() not in result.stdout + result.stderr
        return json.loads(result.stdout)

    def issue(seat):
        invite = run("invite", "pool", "--seat", str(seat), "--reservation", reservation, "--code")
        return (invite["joinCode"] + "\n").encode()

    def check(seat):
        result = run("join", "--check", code=codes[seat])
        assert result["joinable"] and not result["claimed"] and result["seat"] == seat
        assert result["contractId"] == contract and result["certificateSha256"] == fingerprint
        return result["elapsedMs"]

    contract = run("init", "island", "--example", "royale")["contractId"]
    launch = [binary, "host", "island", "--state", "pool", "--pool", "--port", "0", "--json"]
    journal = Path(root) / "pool" / "match.rbj"
    times = []
    with ThreadPoolExecutor(max_workers=6) as workers:
        for reopen in (False, True):
            host = subprocess.Popen(launch, cwd=root, env=env, stdout=subprocess.PIPE)
            try:
                assert select.select([host.stdout], [], [], 15)[0]
                ready = json.loads(host.stdout.readline())
                assert ready["reopened"] == reopen and ready["seats"] == 100
                if not reopen:
                    fingerprint = ready["certificateSha256"]
                    reservation = run("match", "pool", "--players", "100")["reservation"]
                    codes = list(workers.map(issue, range(100)))
                    assert len(set(codes)) == 100
                    before = journal.read_bytes()
                times.extend(workers.map(check, range(100)))
                status = run("room", "status", "pool")
                assert status["connected"] == status["tick"] == 0
                assert not any(s["claimed"] for s in status["seats"])
                assert journal.read_bytes() == before
                if reopen:
                    released = run("room", "release", "pool", "--reservation", reservation)
                    assert released["released"] == list(range(100))
            finally:
                if host.poll() is None:
                    host.terminate()
                host.wait(timeout=10)
    print(json.dumps(dict(ok=True, seats=100, probes=len(times), clientsInParallel=6,
                          journalUnchanged=True, seatsClaimed=0, released=100,
                          p95Ms=sorted(times)[(95 * len(times) - 1) // 100], maxMs=max(times))))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--full-room", action="store_true", help="check all 100 Royale seats before and after restart")
    args = parser.parse_args()
    binary = Path(shutil.which(os.environ.get("ROBIO", "target/release/robio")) or "").resolve()
    if not binary.is_file() or not __debug__:
        raise RuntimeError("build the CLI and keep assertions enabled")
    with tempfile.TemporaryDirectory(prefix="robio tty ") as root:
        env = dict(os.environ, ROBIO_HOME=str(Path(root) / "local"))
        if args.full_room:
            full_room(binary, root, env)
        host = subprocess.Popen([binary, "host", "arena", "--example", "duel", "--state", "room",
                                 "--port", "0", "--json"], env=env, cwd=root, stdout=subprocess.PIPE)
        try:
            assert select.select([host.stdout], [], [], 15)[0]
            ready = json.loads(host.stdout.readline())
            assert ready["event"] == "ready"
            code = subprocess.check_output([binary, "invite", "room", "--seat", "1", "--code"],
                                           env=env, cwd=root, timeout=10).strip()
            assert code.startswith(b"robio1_") and len(code) < 961 and b"\n" not in code
            valid = prompt(binary, root, env, code)
            assert valid["joinable"] and valid["seat"] == 1 and valid["contractId"] == ready["contractId"]
            assert not prompt(binary, root, env, code[:-4])["ok"]
            assert not prompt(binary, root, env, None)["ok"]
            stats = json.loads(subprocess.check_output([binary, "room", "status", "room", "--json"],
                                                       env=env, cwd=root, timeout=10))
            assert stats["connected"] == stats["tick"] == stats["journalUsage"]["accessRecords"] == 0
            print(json.dumps(dict(ok=True, codeLength=len(code), echoRestored=True,
                                  malformedRejected=True, interrupted=True, seatsClaimed=0)))
        finally:
            if host.poll() is None:
                host.terminate()
            host.wait(timeout=10)


if __name__ == "__main__":
    main()
