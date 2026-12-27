# SPDX-License-Identifier: MPL-2.0
"""Deploy an existing starter with a multi-file public snapshot, offline."""
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import zlib

CLI = Path(os.getenv("ROBIO", "target/release/robio")).resolve()


def texture(*, animated=False, truncated=False):
    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name+data))
    rows = zlib.compress(b"\0" * (64 * 3 + 1) * 64, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 64, 64, 8, 2, 0, 0, 0))
            + (chunk(b"acTL", struct.pack(">II", 2, 0)) if animated else b"")
            + chunk(b"IDAT", rows[:-1] if truncated else rows) + chunk(b"IEND", b""))


def exercise(root):
    def run(*args, ok=True):
        r = subprocess.run([CLI, *args, "--json"], cwd=root, env=dict(os.environ, ROBIO_HOME=str(root/"home")),
                           timeout=35, capture_output=True)
        info = json.loads(r.stdout)
        assert (r.returncode == 0) == ok == info["ok"], info.get("message")
        return info

    run("setup")
    run("init", "game", "--example", "cards")
    game = root/"game"
    config = game/"robio.json"
    data = json.loads(config.read_text())
    (game/"assets").mkdir()
    files = {"assets/a.png": texture(), "assets/b.png": texture(), "assets/theme.css": b"body { color: red }",
             "assets/player.js": b"// redundant\n"*120 + b"window.playerLoaded = true;\n"}
    data["assets"] = list(files)
    config.write_text(json.dumps(data))
    for name, blob in files.items():
        (game/name).write_bytes(blob)
    page = game/"client.html"
    original = page.read_text() + """
<link rel="stylesheet" href="assets/theme.css">
<img src="assets/a.png"><img loading="eager" src="assets/b.png">
<script src="assets/player.js"></script>
"""
    page.write_text(original)
    (game/"assets/hidden.js").write_text("not public")
    args = ["deploy", "game", "--room", "https://room.example.com:8443", "--site", "https://demo.games.example.com"]
    result = run(*args, "--out", "bundle")
    assert result["target"] == "portable"
    out = root/"bundle"
    assert result["manifestSha256"] == hashlib.sha256((out/"hosting.json").read_bytes()).hexdigest()
    assert result["usage"]["objects"] == 4
    assert set(result["assets"]) == {"index.html", *files}
    assert not (out/"server/client.html").exists() and not (out/"server/assets").exists()
    assert not (out/"public/assets/hidden.js").exists()
    assert result["assets"]["assets/a.png"]["bytes"] < len(texture())
    if result["browser"]["minifier"]:
        assert result["assets"]["assets/player.js"]["bytes"] < len(files["assets/player.js"])
    for name, item in result["assets"].items():
        blob = (out/"public"/name).read_bytes()
        assert len(blob) == item["bytes"] and hashlib.sha256(blob).hexdigest() == item["sha256"]
    html = (out/"public/index.html").read_text()
    assert "room.example.com:8443" in html and 'loading="lazy"' in html and 'loading="eager"' in html
    assert "assets/theme.css" not in html and "color: red" in html
    assert page.read_text() == original
    for key, image in (("animated", texture(animated=True)), ("truncated", texture(truncated=True))):
        (game/"assets/a.png").write_bytes(image)
        run(*args, "--out", key)
        assert (root/key/"public/assets/a.png").read_bytes() == image
    (game/"assets/a.png").write_bytes(texture())
    run(*args, "--out", "bundle", ok=False)
    raw = run(*args, "--out", "raw", "--no-optimize")
    assert raw["assets"]["assets/a.png"]["bytes"] == len(texture())
    assert 'loading="lazy"' not in (root/"raw/public/index.html").read_text()
    native = run("deploy", "game", "--server-only", "--out", "native")
    assert native["assets"] == {} and native["releaseId"] == result["releaseId"]
    assert set(p.name for p in (root/"native").iterdir()) == {"hosting.json", "server"}
    run("verify", "native/server", "--developer", result["developerId"], "--release-id", result["releaseId"])
    run(*args, "--include", "client.html", "--out", "bad", ok=False)
    (game/"assets/player.js").write_bytes(b'{"roomKey": "private"}')
    run(*args, "--out", "bad", ok=False)
    (game/"assets/player.js").unlink()
    (game/"assets/player.js").symlink_to(game/"game.py")
    run(*args, "--out", "bad", ok=False)
    assert not (root/"bad").exists() and not list(root.glob(".robio-build-*"))


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(tmp))
    print("Static optimization, deduplication, native deployment, privacy and atomicity passed")
