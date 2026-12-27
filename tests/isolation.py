# SPDX-License-Identifier: MPL-2.0
"""Require real OS restrictions on disposable game processes, including recovery."""
import json
import os
from pathlib import Path
import select
import shutil
import socket
import subprocess
import sys
import tempfile
import time

# Every invocation must pass the checks before it can process even tick zero.
# These are dummy files and a local test socket. No host credentials are used.
RULES = """
import os, socket, sys
from pathlib import Path
print("worker-stdio-probe",file=sys.stderr,flush=True)
assert os.environ["PATH"] == "/usr/bin:/bin" and os.environ["TZ"] == "UTC"
assert "ROBIO_HOME" not in os.environ and "TEST_PRIVATE" not in os.environ
assert Path("maps/arena.txt").read_text() == "visible"
assert Path("game.py").is_file()
def denied(action, label):
    try:
        action()
    except OSError:
        return
    raise RuntimeError("unexpected worker access to " + label)
for p in invisible:
    denied(lambda: Path(p).read_bytes(), "undeclared input")
denied(lambda: Path("new-output").write_bytes(b"x"), "worker writes")
denied(lambda: Path(outside).write_bytes(b"x"), "host writes")
denied(lambda: socket.create_connection(("127.0.0.1", port), timeout=0.3), "host network")
"""

def main():
    binary = shutil.which(os.environ.get("ROBIO", "target/release/robio"))
    if not binary or not __debug__:
        raise SystemExit("Build the CLI or set ROBIO and keep Python assertions enabled.")
    cli = Path(binary).resolve()
    with tempfile.TemporaryDirectory(prefix='robio private "(a)= ') as tmp, socket.socket() as listener:
        root = Path(tmp).resolve()
        home = root / "home"
        scratch = root / 'scratch "(b)= '
        scratch.mkdir(mode=0o700)
        listener.bind(("127.0.0.1",0))
        listener.listen()
        env = dict(os.environ, ROBIO_HOME=str(home), TEST_PRIVATE="unrelated",
                   TMPDIR=str(scratch))
        def run(*args, ok=True):
            result = subprocess.run([cli,*args,"--json"], cwd=root, env=env,
                                    capture_output=True, timeout=35)
            assert b"worker-stdio-probe" not in result.stderr
            data = json.loads(result.stdout)
            assert data["ok"] == ok == (result.returncode == 0), (args[0], data.get("message"),
                result.stderr.decode(errors="replace")[-700:])
            return data

        def host(room, reopen=False, restart=False):
            args = [cli,"host","signed","--state",room,"--port","0","--stop-on-eof","--json"]
            with subprocess.Popen(args, env=env, cwd=root, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
                try:
                    assert select.select([proc.stdout], [], [], 15)[0]
                    ready = json.loads(proc.stdout.readline())
                    assert ready["workerIsolation"] and ready["reopened"] == reopen
                    if restart:
                        deadline = time.monotonic()+6
                        while time.monotonic()<deadline:
                            status = run("room","status",room)
                            assert status["workerIsolation"] and not status["connected"]
                            if status["workerRestarts"] == 1:
                                break
                            time.sleep(.05)
                        else:
                            raise AssertionError("worker replacement did not recover")
                    result = run("room","revoke",room,"--seat","1")
                    assert result["revoked"]
                finally:
                    output = proc.communicate(timeout=10)[0]
                    assert proc.returncode == 0 and json.loads(output)["event"] == "stopped"
            return ready

        project = root / "game"
        run("init",project,"--example","cards","--isolate")
        manifest = project / "robio.json"
        doc = json.loads(manifest.read_bytes())
        assert doc["isolate"] and run("check",project)["workerIsolation"]
        (project / "maps").mkdir()
        (project / "maps/arena.txt").write_text("visible")
        outside = root / "write-probe"
        dummy = [root / "secret.txt",project / "private.txt",home / "unrelated.txt"]
        home.mkdir(mode=0o700)
        for name in dummy:
            name.write_text("not a game dependency")
        invisible = ["private.txt", "robio.json", *map(str,dummy)]
        port = listener.getsockname()[1]
        script = project / "game.py"
        header = f"port={port}\ninvisible={invisible!r}\noutside={str(outside)!r}\n"
        script.write_text(header + RULES + script.read_text())
        # Undeclared data cannot be read even from within the original game.
        run("test",project,ok=False)
        doc["workerFiles"] = ["maps/arena.txt"]
        manifest.write_text(json.dumps(doc))
        run("check",project,ok=False)
        doc["checkpoint"]["files"].append("maps/arena.txt")
        manifest.write_text(json.dumps(doc))
        approved = manifest.read_bytes()
        (project / "linked.txt").symlink_to(dummy[0])
        os.link(dummy[0], project / "hardlink.txt")
        (project / "sensitive.txt").write_text("PRIVATE KEY")
        for bad in [".hidden", "../secret.txt", "maps/ARENA.txt", "linked.txt",
                    "hardlink.txt", "sensitive.txt", "nonexistent.txt", "credentials.json"]:
            invalid = json.loads(approved)
            invalid["workerFiles"].append(bad)
            invalid["checkpoint"]["files"].append(bad)
            manifest.write_text(json.dumps(invalid))
            run("test",project,ok=False)
        (project / "alias").symlink_to(sys.executable)
        for command in ["./alias", "../alias"]:
            manifest.write_text(json.dumps(dict(doc,command=[command, "game.py"])))
            run("check",project,ok=False)
        manifest.write_bytes(approved)
        direct = run("test",project)
        assert direct["workerIsolation"]
        wire = run("test",project,"--wire","--checkpoint-at","1")
        assert direct["viewHash"] == wire["viewHash"]
        assert run("doctor",project)["project"]["workerIsolation"]
        run("publish",project,"--dry-run",ok=False)
        flags = ["--include","maps/arena.txt"]
        preview = run("publish",project,"--dry-run",*flags,"--isolate")
        assert preview["workerIsolation"] and "--isolate" in preview["next"]
        assert preview["next"][-2:] == flags
        checked = run("preflight",project,*flags,"--out","signed")
        assert checked["workerIsolation"] and checked["host"]["replayVerified"]
        assert json.loads((root / "signed/robio.json").read_bytes())["isolate"]
        ready = host("room")
        saved = run("backup","room","--project","signed","--out","game.rbb")
        restored = run("restore","game.rbb","--backup-id",saved["backupId"],
                       "--project","signed","--out","restored")
        assert restored["replay"] == saved["replay"]
        assert host("restored",True)["certificateSha256"] == ready["certificateSha256"]
        assert run("replay","restored/match.rbj","--project","signed")["durableSeats"]
        # Require isolation from the CLI for an existing game with no opt-in.
        doc["isolate"] = False
        manifest.write_text(json.dumps(doc))
        trial = run("preflight",project,*flags,"--isolate")
        assert trial["workerIsolation"] and "--isolate" in trial["next"]
        assert not run("check",project)["workerIsolation"]
        assert "--isolate" in run("check",project,"--isolate")["next"]
        # Use a worker that exits after startup. Both launches must satisfy
        # the restrictions. Stop the room after the first successful recovery.
        doc["isolate"] = True
        manifest.write_text(json.dumps(doc))
        script.write_text("import threading,os\nthreading.Timer(2,os._exit,args=(7,)).start()\n"+script.read_text())
        run("publish",project,*flags,"--out","restart")
        (root/"signed").rename(root/"previous")
        (root/"restart").rename(root/"signed")
        host("supervised",restart=True)
        build = Path(__file__).resolve().parents[1] / "examples/ready/build.py"
        subprocess.run([sys.executable,build,root/"native"],check=True,timeout=60)
        native = run("preflight","native","--include","ready-game","--include","game.rs","--isolate")
        assert native["workerIsolation"] and native["host"]["replayVerified"]
        assert not select.select([listener],[],[],0)[0]
        assert not outside.exists()
        assert not list(scratch.glob(".robio-build-*"))
        for path in dummy:
            assert path.read_text() == "not a game dependency"
        print(json.dumps(dict(platform=sys.platform,workerIsolation=True,checkedRestore=True,
                              restart=True,blockedHostAccess=True,restrictedFiles=True,native=True)))

if __name__=="__main__":
    main()
