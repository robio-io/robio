# SPDX-License-Identifier: MPL-2.0
"""Port two custom rulesets using only CLI-generated adapters and fixture sources."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

EXAMPLES = Path(__file__).resolve().parents[1] / "examples"


def integrate(cli, root, game):
    start = time.monotonic()
    original = EXAMPLES / game
    project = root / game
    shutil.copytree(original, project)
    sidecar = project / "robio-game"

    def run(*args, success=True):
        proc = subprocess.run([cli, *args, "--json"], cwd=project, capture_output=True,
                              timeout=45, env=dict(os.environ, ROBIO_HOME=str(root / "profile")))
        result = json.loads(proc.stdout)
        assert (proc.returncode == 0) == success == result["ok"], (args, result.get("message"))
        return result

    assert run("doctor")["python"]
    assert not run("inspect")["executedProject"]
    live = game == "corridor"
    assert run("integrate", "--example", "duel" if live else "cards")["created"]
    manifest = dict(protocol=2 if live else 1, tickHz=30 if live else 0, seats=2,
                    command=["python3", "game.py"], ruleset=game+"-v1", requireContract=True,
                    checkpoint={"files": ["game.py"], "intervalTicks": 2},
                    assets=["assets/transport.js"])
    (sidecar / "robio.json").write_text(json.dumps(manifest, indent=2))
    (sidecar / "game.py").write_bytes((project / "rules.py").read_bytes() + b"\n" +
                                      (sidecar / "worker-loop.py").read_bytes())
    for name in ("scenario.json", "client.html"):
        shutil.copyfile(project / name, sidecar / name)
    assets = sidecar / "assets"
    assets.mkdir()
    transport = assets / "transport.js"
    shutil.copyfile(sidecar / "transport.js", transport)
    assert "contract" in run("check", success=False)["message"].lower()
    transport.unlink()
    contract = run("transport", "--out", transport)["contractId"]
    assert run("check")["contractId"] == contract
    assert not run("integrate")["created"]
    for source in original.iterdir():
        if source.is_file():
            assert source.read_bytes() == (project / source.name).read_bytes()
    checkpoint = "5" if live else "2"
    run("test", "robio-game", "--wire", "--checkpoint-at", checkpoint)
    result = run("preflight", "robio-game")
    assert result["scenario"]["seatsWithExpectations"] == 2
    assert result["scenario"]["directMatchesWire"]
    assert all(result["host"][k] for k in ("ticketRotated", "reopened", "replayVerified",
                                          "browserBundleVerified"))
    if live:
        assert result["load"]["assertions"]["allInputsAcknowledged"]
    print(json.dumps(dict(game=game, checks=result["scenario"]["checks"],
                          elapsedMs=round((time.monotonic()-start)*1000), preflight=True)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, help="keep both projects under a new directory")
    args = parser.parse_args()
    cli = shutil.which(os.environ.get("ROBIO", "target/release/robio"))
    if not cli or not __debug__:
        parser.error("Set ROBIO to a trusted CLI and enable Python assertions")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp) if args.out is None else args.out.resolve()
        if args.out:
            root.mkdir(mode=0o700)
        for game in ("corridor", "auction"):
            integrate(Path(cli).resolve(), root, game)


if __name__ == "__main__":
    main()
