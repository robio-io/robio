# SPDX-License-Identifier: MPL-2.0
"""Compare uninterrupted and checkpointed games over longer, seeded workloads."""
import argparse
import json
import os
from pathlib import Path
import random
import shutil
import subprocess
import tempfile


def workload(project, game, rng):
    # Retain each starter's independent expectations before extending play.
    cases = json.loads((project / "scenario.json").read_text())
    if game == "cards":
        for tick, inputs in enumerate([[[2, 1]], [[], [2, 2]], [[], [3, 5]], [[3, 4]]], 3):
            cases.append({"tick": tick, "inputs": inputs})
        return cases, [1, 3, 5]
    if game == "royale":
        stop, splits = 690, [17, 330, 659]
    elif game == "duel":
        stop, splits = 600, [11, 55, 59]
    elif game == "heroes":
        stop, splits = 2300, [119, 151, 689, 1933]
    else:
        stop, splits = 1810, [61, 871, 1799]
    for tick in range(cases[-1]["tick"] + 1, stop + 1):
        if game == "duel":
            lives = [rng.randrange(1, 5) for _ in range(2)]
            inputs = [[16 | rng.randrange(128), lives[i], 0, lives[1-i], 0] for i in range(2)]
        elif game == "royale":
            # Bots fill other seats. Stay under the 1 MiB workload bound.
            inputs = [[16 | rng.randrange(16), *rng.randrange(360).to_bytes(2, "little")]
                      for _ in range(16)]
        else:
            inputs = []
            for i in range(4):
                buttons = 16 | rng.randrange(128)
                life = 1 if tick < 300 else rng.randrange(1, 8)
                if game == "heroes":
                    inputs.append([buttons | 128, life, 0, i % 3, 2, int(tick > 1950)])
                else:
                    inputs.append([buttons, life, 0])
        cases.append({"tick": tick, "inputs": inputs})
    return cases, splits


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--extra", type=int, default=0, help="additional random splits per title")
    args = parser.parse_args()
    if not __debug__ or not 0 <= args.extra <= 100:
        parser.error("enable assertions and use 0 to 100 additional splits")
    binary = Path(shutil.which(os.environ.get("ROBIO", "target/release/robio")) or "").resolve()
    if not binary.is_file():
        parser.error("build the release binary first or set ROBIO")
    with tempfile.TemporaryDirectory(prefix="robio recovery ") as tmp:
        env = dict(os.environ, ROBIO_HOME=str(Path(tmp) / "developer"))

        def run(*argv):
            return json.loads(subprocess.check_output(
                [binary, *argv, "--json"], cwd=tmp, env=env, timeout=120))

        reports = []
        for game in ("duel", "cards", "slayer", "ctf", "payload", "heroes", "royale"):
            project = Path(tmp) / game
            run("init", project, "--example", game)
            rng = random.Random(f"{args.seed}.{game}")
            cases, splits = workload(project, game, rng)
            last = cases[-1]["tick"]
            other = sorted(set(range(last)).difference(splits))
            splits.extend(rng.sample(other, min(args.extra, len(other))))
            (project / "scenario.json").write_text(json.dumps(cases, separators=(",", ":")))
            direct = run("test", project)
            assert direct["ticks"] == last and direct["checks"] > 0
            views = total = 0
            sizes = []
            for at in sorted(splits):
                out = run("test", project, "--wire", "--checkpoint-at", str(at))
                assert out["viewHash"] == direct["viewHash"]
                assert out["wire"]["allPrivateViewsVerified"]
                seats = out["wire"]["participants"]
                assert out["checkpoint"]["comparedViews"] == seats * (last-at)
                views += out["checkpoint"]["comparedViews"]
                total += seats * (last+1)
                sizes.append(out["checkpoint"]["bytes"])
            reports.append(dict(game=game, ticks=last, splits=len(splits),
                                comparedViews=views, wireViews=total, peakBytes=max(sizes)))
        print(json.dumps(dict(seed=args.seed, games=reports,
                              checkpointViewChecks=sum(r["comparedViews"] for r in reports))))


if __name__ == "__main__":
    main()
