# SPDX-License-Identifier: MPL-2.0
"""Exercise the client size limits with two local socket hops and a pinned TLS host."""
from contextlib import contextmanager
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
from urllib.parse import urlsplit


CLI = Path(os.getenv("ROBIO", "target/release/robio")).resolve()
MIB = 1024 * 1024


def exercise(root):
    env = dict(os.environ, ROBIO_HOME=str(root / "home"))

    def run(*args, ok=True):
        result = subprocess.run([CLI, *args, "--json"], env=env, cwd=root,
                                capture_output=True, timeout=60)
        data = json.loads(result.stdout)
        assert (result.returncode == 0) == ok and data["ok"] == ok, args[0]
        return data

    @contextmanager
    def started(*args):
        child = subprocess.Popen([CLI, *args, "--json"], env=env, cwd=root, stdout=subprocess.PIPE)
        try:
            assert select.select([child.stdout], [], [], 60)[0], "readiness timed out"
            ready = json.loads(child.stdout.readline())
            assert ready.get("event") == "ready", ready.get("message")
            assert ready["assetCount"] == 128
            yield ready
        finally:
            if child.poll() is None:
                child.terminate()
            try:
                child.wait(timeout=10)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
                raise
            assert child.returncode == 0

    run("init", "game", "--example", "cards")
    project = root / "game"
    (project / "assets").mkdir()
    paths = [f"assets/{i}.bin" for i in range(128)]
    manifest = project / "robio.json"
    config = json.loads(manifest.read_text())
    config["assets"] = paths
    manifest.write_text(json.dumps(config))
    for i, name in enumerate(paths):
        (project / name).write_bytes(bytes([i + 1]) * (8 * MIB if i < 4 else 0))
    page = project / "client.html"
    page.write_bytes(page.read_bytes().ljust(2 * MIB, b" "))
    assert run("check", "game")["assetCount"] == 128
    (project / paths[-1]).write_bytes(b"x")
    run("check", "game", ok=False)
    (project / paths[-1]).write_bytes(b"")
    with page.open("ab") as stream:
        stream.write(b"x")
    run("check", "game", ok=False)
    with page.open("rb+") as stream:
        stream.truncate(2 * MIB)
    receipt = run("publish", "game", "--out", "release")
    assert run("verify", "release", "--release-id", receipt["releaseId"])["releasePinned"]
    with started("host", "release", "--port", "0", "--invites", "room.json",
                 "--release-id", receipt["releaseId"], "--developer", receipt["developerId"]):
        run("invite", "room.json", "--seat", "0", "--out", "guest.robio-seat.json")
        with started("join", "guest.robio-seat.json") as ready:
            target = urlsplit(ready["client"])
            assert target.hostname == "127.0.0.1"
            for url, local in [("/", page)] + [("/" + name, project / name) for name in paths]:
                client = HTTPConnection(target.hostname, target.port, timeout=10)
                try:
                    client.request("GET", url)
                    response = client.getresponse()
                    assert response.status == 200, (url, response.status)
                    assert response.read() == local.read_bytes(), url
                finally:
                    client.close()
        assert run("room", "status", "room.json")["connected"] == 0
    print(json.dumps({"assets": 128, "assetBytes": 32 * MIB, "pageBytes": 2 * MIB,
                      "signed": True, "relayVerified": True}))


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="robio public files ") as directory:
        exercise(Path(directory))
