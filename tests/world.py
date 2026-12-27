# SPDX-License-Identifier: MPL-2.0
"""Upgrade a game-specific save at every scenario boundary and compare continuations."""
import json
from pathlib import Path
import runpy
import tempfile

ROOT = Path(__file__).resolve().parents[1] / "examples/corridor"
upgrade = runpy.run_path(str(ROOT / "migrate.py"))["upgrade"]


def load_rules():
    return runpy.run_path(str(ROOT / "rules.py"))["step"]


def play(step, row):
    inputs = [bytes(command) for command in row.get("inputs", [])]
    views = step(row["tick"], inputs + [b""]*(2-len(inputs)), [])
    assert [list(v) for v in views] == row["expect"]
    return views


def legacy_save(state):
    return dict(format="corridor-1", gate=state["gate"],
                players=[dict(position=state["position"][i], revision=state["revision"][i],
                              experience=state["experience"][i], keys=int(state["owner"] == i))
                         for i in range(2)])


def main():
    if not __debug__:
        raise SystemExit("Enable assertions")
    rows = json.loads((ROOT / "scenario.json").read_bytes())
    uninterrupted = load_rules()
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "world.json"
        for split, row in enumerate(rows):
            expected = play(uninterrupted, row)
            path.write_text(json.dumps(legacy_save(uninterrupted.__globals__)))
            converted = upgrade(json.loads(path.read_bytes()))
            assert converted.pop("format") == "corridor-2"
            restored = load_rules()
            assert set(converted) == set(restored.__globals__["CHECKPOINT_FIELDS"])
            restored.__globals__.update(converted)
            assert restored(row["tick"], [b"", b""], []) == expected
            for future in rows[split+1:]:
                play(restored, future)
        for keys in ((1, 1), (0, 0)):
            broken = json.loads(path.read_bytes())
            for player, count in zip(broken["players"], keys):
                player["keys"] = count
            try:
                upgrade(broken)
            except ValueError:
                continue
            raise AssertionError("accepted duplicate or missing item")
    print(f"Verified both seats across {len(rows)} Corridor save upgrades")


if __name__ == "__main__":
    main()
