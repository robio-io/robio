# SPDX-License-Identifier: MPL-2.0
"""Verify traffic accounting and gameplay parity for a set of full solo rounds."""
import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys

SEEDS = (42, 0, 1, 2, 7, 31, 71, 123, 999, 2**64 - 1)
PROFILES = ("clean", "jitter", "impaired")


def framed(run):
    return sum(run["traffic"][k] for k in ("inputBytes", "snapshotBytes", "webSocketHeaderBytes"))


def check(run):
    clients = run["clients"]
    assert run["ok"] and run["participants"] == len(clients) == 100
    assert run["round"]["result"] in ("winner", "draw")
    assert all(run["assertions"].values())
    continuous, broadcast, idle = run["continuous"], run["broadcast"], run["idleSnapshots"]
    assert continuous["inputTicks"] == run["inputTicks"]
    assert continuous["activeStateHash"] == run["activeStateHash"]
    assert broadcast["stateHash"] == run["stateHash"]
    assert broadcast["inputHash"] == run["inputHash"]
    assert all(c["seat"] == i and 0 < c["submittedInputs"] == c["acknowledgedInputs"] <= run["inputTicks"]
               for i, c in enumerate(clients))
    assert sum(c["submittedInputs"] for c in clients) == idle["submittedInputs"]
    assert sum(c["link"]["idleSnapshotsSkipped"] for c in clients) == idle["skipped"]
    assert idle["avoidedInputs"] + idle["submittedInputs"] == 100 * run["inputTicks"]
    if run["profile"] == "clean":
        sent = run["traffic"]["fullFrames"] + run["traffic"]["deltaFrames"]
        assert sent + idle["skipped"] == 100 * (1 + run["ticks"])
    actual, baseline = framed(run), framed(continuous)
    assert sum(map(framed, clients)) == actual == idle["framedBytes"]
    assert baseline == continuous["framedBytes"]
    assert abs(100 * (1 - actual / baseline) - idle["framedSavingsPct"]) < 1e-8
    return dict(seed=run["seed"], network=run["profile"], steps=run["inputTicks"],
                result=run["round"]["result"], activeStateHash=run["activeStateHash"],
                framedBytes=actual, baselineBytes=baseline, avoidedInputs=idle["avoidedInputs"],
                skipped=idle["skipped"], savedPct=idle["framedSavingsPct"],
                p95StepUs=run["performance"]["stepUs"]["p95"], late=run["performance"]["overBudgetTicks"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seeds", type=int, nargs="+", default=SEEDS)
    args = parser.parse_args()
    if not __debug__:
        parser.error("keep assertions enabled")
    if len(set(args.seeds)) != len(args.seeds) or any(not 0 <= v < 2**64 for v in args.seeds):
        parser.error("provide distinct seeds between 0 and 18446744073709551615")
    binary = os.environ.get("ROBIO", Path(__file__).resolve().parents[1] / "target/release/robio")
    rows = []
    for seed in args.seeds:
        print(f"Checking seed {seed}", file=sys.stderr)
        raw = subprocess.check_output([binary, "benchmark", "--example", "royale", "--seed", str(seed),
                                       "--json"], timeout=120)
        runs = json.loads(raw)["runs"]
        assert tuple(r["profile"] for r in runs) == PROFILES
        for run in runs:
            assert run["seed"] == seed
            rows.append(check(run))
    summary = {}
    for name in PROFILES:
        group = [r for r in rows if r["network"] == name]
        savings = [r["savedPct"] for r in group]
        summary[name] = dict(min=min(savings), median=statistics.median(savings), max=max(savings),
                             maxP95StepUs=max(r["p95StepUs"] for r in group),
                             overBudgetTicks=sum(r["late"] for r in group))
    print(json.dumps(dict(summary=summary, comparisons=rows), indent=2))


if __name__ == "__main__":
    main()
