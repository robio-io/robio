# SPDX-License-Identifier: MIT-0
"""Materialize the native Rust presence example in a fresh project directory."""
from pathlib import Path
import argparse
import shutil
import subprocess

parser = argparse.ArgumentParser()
parser.add_argument("destination", type=Path)
out = parser.parse_args().destination
here = Path(__file__).resolve().parent
out.mkdir(mode=0o700, parents=True)
for filename in ("game.rs", "robio.json", "scenario.json", "client.html"):
    shutil.copyfile(here / filename, out / filename)
shutil.copyfile(here.parent / "LICENSE", out / "ROBIO-EXAMPLES-LICENSE.txt")
assets = out / "assets"
assets.mkdir()
shutil.copyfile(here / "ready.css", assets / "ready.css")
shutil.copyfile(here.parent / "client.js", assets / "transport.js")
subprocess.run(["rustc", "--edition=2024", "-O", out / "game.rs", "-o", out / "ready-game"], check=True)
