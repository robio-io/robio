# SPDX-License-Identifier: MPL-2.0
"""Test this trusted checkout's local distribution in a disposable directory."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile


def output(*args):
    return subprocess.check_output(args, text=True, timeout=60).strip()


def main():
    checkout = Path(__file__).resolve().parents[1]
    os.chdir(checkout)
    metadata = json.loads(output("cargo", "metadata", "--offline", "--locked",
                                 "--no-deps", "--format-version", "1"))
    target = Path(metadata["target_directory"])
    version = next(p["version"] for p in metadata["packages"] if p["name"] == "robio")
    host = output("rustc", "--print", "host-tuple")
    name = f"robio-{version}-{host}"
    archive = target / (name + ".tar.gz")
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    assert archive.with_suffix(".gz.sha256").read_text().strip().split() == [digest, archive.name]

    with tempfile.TemporaryDirectory(prefix="robio shipment ") as tmp:
        root = Path(tmp)
        pack = root / name
        binary = pack / "robio"
        source = pack / "source"
        # Compare with the trusted build before running anything in the archive.
        # Extract regular files only. The packager emits no links or directories.
        with tarfile.open(archive) as tar:
            for item in tar:
                path = Path(item.name)
                if not item.isfile() or path.parts[:1] != (name,) or ".." in path.parts:
                    raise ValueError(f"unexpected archive member {item.name}")
                dest = root / path
                data = tar.extractfile(item).read()
                if dest == binary:
                    assert data == (target / "release/robio").read_bytes()
                    assert item.mode == 0o755
                elif source in dest.parents:
                    assert data == (checkout / dest.relative_to(source)).read_bytes(), path
                dest.parent.mkdir(parents=True, exist_ok=True)
                with dest.open("xb") as stream:
                    stream.write(data)
                dest.chmod(item.mode & 0o755)
        assert not (source / "deploy").exists()
        assert not any(source.rglob("*.tf"))
        assert not any((source / "src" / name).exists() for name in ("cloud.py", "optimize.py"))
        for filename in ("source/src/deploy/cloud.rs", "source/src/deploy/optimize.rs",
                         "source/src/live/lan.html", "source/tests/live/lan.rs",
                         "source/LICENSE", "source/examples/LICENSE", "third-party/inventory.txt",
                         "third-party/rust-library.html", "source/Cargo.lock"):
            assert (pack / filename).stat().st_size > 0

        for label in (pack / "third-party/inventory.txt").read_text().splitlines():
            notices = pack / "third-party" / label.split()[0]
            assert notices.is_dir() and any(f.is_file() and f.stat().st_size > 0
                                            for f in notices.iterdir()), label

        def run(*args, user="developer"):
            env = dict(os.environ, ROBIO_HOME=str(root / user))
            return json.loads(subprocess.check_output([binary, *args, "--json"], cwd=root,
                                                      env=env, timeout=30))

        diagnostics = run("doctor")
        assert diagnostics["version"] == version and diagnostics["executedProject"] is False
        assert diagnostics["capabilities"]["validationPolicy"] == "robio-e2e-v2"
        assert diagnostics["capabilities"]["wasm"] and diagnostics["capabilities"]["browserLan"]
        for topic in ("new-game", "native", "conformance", "validation", "self-host"):
            assert run("docs", topic)["text"] == (source / "docs" / f"{topic}.md").read_text()
        for path in ("formal/reference.rs", "formal/check.rs", "formal/mutations.rs",
                     "formal/worker.rs", "formal/seat-v1.txt", "src/layout/codec.ts"):
            assert (source / path).read_bytes() == (checkout / path).read_bytes()
        player = run("player", "--out", "member.pem", user="player")
        assert run("player", "--inspect", "member.pem")["playerId"] == player["playerId"]
        assert not (root / "developer").exists()
        run("init", "heroes", "--example", "heroes")
        assert run("test", "heroes", "--wire")["checks"] == 24
        subprocess.run([sys.executable, "examples/ready/build.py", root / "native"],
                       cwd=source, check=True, timeout=60)
        checked = run("check", "native")
        assert checked["assetCount"] == 2
        assert checked["contractId"] in (root / "native/client.html").read_text()
        assert run("test", "native", "--wire")["checks"] == 10
        trial = run("preflight", "native", "--include", "ready-game", "--include", "game.rs")
        assert trial["host"]["assetCount"] == 2 and trial["host"]["browserBundleVerified"]
        assert trial["host"]["ticketRotated"] and trial["host"]["replayVerified"]
        assert not (root / "developer").exists()
        receipt = run("preflight", "native", "--include", "ready-game",
                      "--include", "game.rs", "--out", "host")
        assert receipt["host"]["reopened"] and receipt["scenario"]["checks"] == 10
        verified = run("verify", "host", "--developer", receipt["developerId"],
                       "--release-id", receipt["releaseId"])
        assert verified["releasePinned"] and verified["signerPinned"]
        assert run("check", "host")["assetCount"] == 2
        assert run("test", "host", "--wire")["checks"] == 10
        subprocess.run([sys.executable, "tests/party_stress.py", "--rooms", "2", "--rounds", "1"],
                       env=dict(os.environ, ROBIO=str(binary), ROBIO_HOME=str(root / "developer")),
                       cwd=source, check=True, timeout=60, stdout=subprocess.DEVNULL)
        print(json.dumps({"archive": name, "sha256": digest, "ok": True}))


if __name__ == "__main__":
    main()
