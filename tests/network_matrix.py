# SPDX-License-Identifier: MPL-2.0
"""Cross-check deterministic replay and delivered views at network boundaries."""
import argparse
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile

CLI = os.getenv("ROBIO", "target/release/robio")
FIELDS = ("rtt-ms", "uplink-pct", "jitter-ms", "loss-pct", "reorder-pct", "interpolation-ms", "max-rewind-ms")
# Include both endpoints of every accepted range. Small nonzero faults and
# near-total loss also exercise rounding and first-transmission retry behavior.
BOUNDARIES = [
    (0, 50, 0, 0, 0, 0, 0),
    (1, 1, 1, 1, 1, 1, 1),
    (120, 50, 20, 5, 10, 75, 250),
    (1000, 0, 500, 100, 100, 1000, 500),
    (1000, 100, 500, 100, 100, 1000, 0),
    (1000, 50, 500, 99, 99, 0, 500),
    (0, 100, 500, 0, 100, 1000, 1),
    (500, 0, 0, 100, 0, 0, 250),
]
GAMES = ["duel", "slayer", "ctf", "payload", "heroes/slayer", "heroes/ctf", "heroes/payload", "royale"]


def invoke(*args):
    result = subprocess.run([CLI, *args, "--json"], capture_output=True, timeout=60)
    if result.returncode:
        raise RuntimeError((args, result.stdout[-512:], result.stderr[-256:]))
    data = json.loads(result.stdout)
    assert data["ok"], args
    return data


def check(game, index, seed, values, ticks, trace):
    name, _, mode = game.partition("/")
    args = ["simulate", "--example", name, "--seed", str(seed)]
    for field, value in zip(FIELDS, values):
        args += ["--"+field, str(value)]
    if mode:
        args += ["--mode", mode]
    if name == "duel":
        args += ["--disconnect-tick", str([1, 180, 48, 179][index % 4]),
                 "--wall-error-mm", str([0, 10, 100, 1000][index % 4])]
        a = invoke(*args, "--record", trace)
        replay = invoke("replay", trace)
        assert a["stateHash"] == replay["stateHash"] and a["round"] == replay["round"]
        assert replay["clientViewHashes"] == [c["viewHash"] for c in a["clients"]]
        return 0, 0
    args += ["--ticks", str(ticks)]
    a, b = invoke(*args), invoke(*args)
    assert a["stateHash"] == b["stateHash"] and a["round"] == b["round"], args
    assert a["traffic"] == b["traffic"], args
    assert a["participants"] == (100 if name == "royale" else 12)
    for r in (a, b):
        for field in ["allInputsAcknowledged", "allDeliveredViewsVerified", "trafficVerified"]:
            assert r["assertions"][field], (args, field)
        if name == "royale":
            assert r["assertions"]["interestVerified"]
    return a["traffic"]["snapshotBytes"], a["performance"]["overBudgetTicks"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--random", type=int, default=0, help="additional profiles for each mode")
    parser.add_argument("--ticks", type=int, default=240)
    parser.add_argument("--game", choices=GAMES)
    opts = parser.parse_args()
    if not __debug__ or not 0 <= opts.random <= 10000 or not 1 <= opts.ticks <= 1800:
        parser.error("use assertions, 0..10000 random profiles and 1..1800 ticks")
    rng = random.Random(opts.seed)
    profiles = list(BOUNDARIES)
    for _ in range(opts.random):
        profiles.append(tuple(rng.randint(0, limit) for limit in (1000, 100, 500, 100, 100, 1000, 500)))
    games = [opts.game] if opts.game else GAMES
    with tempfile.TemporaryDirectory() as directory:
        for game in games:
            total = misses = 0
            for i, values in enumerate(profiles):
                seed = [0, 2**64-1, 42, 1][i] if i < 4 else (opts.seed+i) % (2**64)
                volume, late = check(game, i, seed, values, opts.ticks, Path(directory)/f"{i}.trace")
                total += volume
                misses += late
            print(json.dumps(dict(game=game, profiles=len(profiles), seed=opts.seed,
                snapshotBytes=total if game != "duel" else None,
                overBudgetTicks=misses if game != "duel" else None)), flush=True)


if __name__ == "__main__":
    main()
