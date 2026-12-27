# SPDX-License-Identifier: MPL-2.0
"""Trusted group joining with one code. No code, key or private URL goes in argv."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import json
import os
from pathlib import Path
import select
import shutil
import subprocess
import tempfile
import time


def main():
    binary = shutil.which(os.environ.get("ROBIO", "target/release/robio"))
    if not binary or not __debug__:
        raise SystemExit("Build the CLI and keep Python assertions enabled.")
    cli = Path(binary).resolve()
    with tempfile.TemporaryDirectory(prefix="robio guests ") as temp:
        root = Path(temp)

        def env(profile):
            return dict(os.environ, ROBIO_HOME=str(root / profile))

        def run(*args, profile="owner", code=None, ok=True):
            result = subprocess.run([cli, *args, "--json"], cwd=root, env=env(profile),
                                    input=code, capture_output=True, timeout=12)
            if code:
                assert code.strip() not in result.stdout + result.stderr
            reply = json.loads(result.stdout)
            assert reply["ok"] == ok == (result.returncode == 0), (args[0], reply.get("message"))
            return reply

        @contextmanager
        def live(*args, profile="owner", code=None):
            proc = subprocess.Popen([cli, *args, "--json"], cwd=root, env=env(profile),
                                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            try:
                if code:
                    proc.stdin.write(code)
                    proc.stdin.flush()
                assert select.select([proc.stdout], [], [], 12)[0]
                result = json.loads(proc.stdout.readline())
                assert result.get("event") == "ready", (args[0], result.get("message"))
                yield result
            finally:
                if proc.poll() is None:
                    proc.terminate()
                proc.communicate(timeout=10)

        def get_code(room):
            invite = run("invite", room, "--drop-in")
            assert invite["dropIn"] and invite["seat"] is None
            return (invite["joinCode"] + "\n").encode()

        def enter(profile):
            with live("join", profile=profile, code=code) as ready:
                assert ready["dropIn"] and ready["contractId"] == contract
                return ready["seat"]

        contract = run("init", "arena", "--example", "heroes")["contractId"]
        run("host", "arena", "--drop-in", ok=False)
        for bad in [["--pool"], ["--roster", "members"], ["--play", "--cert", "x", "--key", "y"]]:
            run("host", "arena", "--drop-in", "--state", "bad", *bad, ok=False)
        assert not (root / "bad").exists()
        launch = ["host", "arena", "--drop-in", "--port", "0", "--state", "room", "--teams", "2"]
        journal = root / "room/match.rbj"
        with live(*launch, "--play", "--seat", "3") as host:
            assert host["dropIn"] and host["seat"] == 3 and "--drop-in" in host["inviteNext"]
            assert "joinCode" not in host
            code = get_code("room")
            assert code == get_code("room")
            for flag in ["--forget", "--ephemeral"]:
                run("join", flag, profile="new", code=code, ok=False)
            for flag in [["--seat", "0"], ["--out", "no"], ["--code"]]:
                run("invite", "room", "--drop-in", *flag, ok=False)
            before = journal.read_bytes()
            probe = run("join", "--check", profile="new", code=code)
            assert probe["dropIn"] and probe["seat"] is None and not probe["claimed"]
            assert not (root / "new").exists() and journal.read_bytes() == before
            assert enter("player0") == 0
            assert enter("player0") == 0
            # A second relay cannot replace the profile's current writer.
            with live("join", profile="player0", code=code):
                run("join", profile="player0", code=code, ok=False)
            profiles = [f"player{i}" for i in range(1, 11)]
            with ThreadPoolExecutor(max_workers=5) as workers:
                assigned = list(workers.map(enter,profiles))
            assert set(assigned) == set(range(12)) - {0,3}
            status = run("room", "status", "room")
            assert status["matchRequests"] == 11 and status["connected"] == 0
            assert status["journalUsage"]["partyRecords"] == 11
            assert run("room", "pause-drop-in", "room")["dropInPaused"]
            run("room","resume-drop-in","room","--seat","0",ok=False)
            before = journal.read_bytes()
            assert run("room", "pause-drop-in", "room")["dropInPaused"]
            paused = run("join","--check",code=code,profile="new",ok=False)
            assert "paused" in paused["message"] and not (root / "new").exists()
            assert enter("player0") == 0
            assert journal.read_bytes()==before
            assert not run("room", "resume-drop-in", "room")["dropInPaused"]
            reserved = status["seats"][0]["reservation"]
            before = journal.read_bytes()
            for i in range(5):
                full = run("join", "--check", code=code, profile="overflow", ok=False)
                assert "full" in full["message"]
            assert journal.read_bytes() == before
            assert not (root / "overflow").exists()
            assert run("room", "pause-drop-in", "room")["dropInPaused"]
        archive=run("backup","room","--project","arena","--out","test.rbb")
        assert archive["replay"]["dropInPaused"]
        (root/"room").rename(root/"offline")
        restored=run("restore","test.rbb","--project","arena","--out","room","--backup-id",archive["backupId"])
        assert archive["replay"]==restored["replay"]
        run("host", "arena", "--state", "room", "--port", "0", "--pool", "--teams", "2", ok=False)
        run(*launch, "--play", "--seat", "0", ok=False)
        with live(*launch) as reopened:
            assert reopened["dropInPaused"]
            assert code == get_code("room")
            before = journal.read_bytes()
            assert enter("player0") == 0
            with ThreadPoolExecutor(max_workers=5) as workers:
                assert list(workers.map(enter,profiles)) == assigned
            assert journal.read_bytes() == before
            assert run("room", "release", "room", "--reservation", reserved)["released"] == [0]
            run("join", "--check", profile="player0", code=code, ok=False)
            assert "paused" in run("join","--check",profile="replacement",code=code,ok=False)["message"]
            assert not run("room","resume-drop-in","room")["dropInPaused"]
            assert enter("replacement") == 0
            run("room", "revoke", "room", "--seat", "0")
            run("join", "--check", profile="replacement", code=code, ok=False)
            run("room", "reissue", "room", "--seat", "0")
            run("join", "--check", profile="replacement", code=code, ok=False)
            run("join", "--check", profile="outsider", code=code, ok=False)
        replay = run("replay", journal, "--project", "arena")
        assert replay["partyRecords"] == 13 and replay["matchRequests"] == 12
        # A changed launch TTL must not silently reopen the group.
        run("init", "table", "--example", "cards")
        args = ["host","table","--drop-in","--state","short","--port","0"]
        with live(*args, "--invite-ttl-secs","3"):
            code = get_code("short")
            with live("join", code=code, profile="late") as guest:
                assert guest["seat"] == 0
        time.sleep(3.1)
        with live(*args):
            run("room","resume-drop-in","short",ok=False)
            for name in ["late","fresh"]:
                assert "expired" in run("join","--check",profile=name,code=code,ok=False)["message"]
        print(json.dumps(dict(profiles=11, recovered=11, protectedHost=True,
                              nonMutatingChecks=True, release=True, revoke=True, expiry=True, persistentPause=True)))


if __name__ == "__main__":
    main()
