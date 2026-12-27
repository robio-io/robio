# SPDX-License-Identifier: MIT-0
"""Offline conversion of trusted Corridor saves. Does not migrate room credentials."""


def upgrade(save):
    if type(save) is not dict or save.get("format") != "corridor-1":
        raise ValueError("unsupported save format")
    players = save.get("players")
    if type(players) is not list or len(players) != 2 or not all(type(p) is dict for p in players):
        raise ValueError("expected two seats")

    def field(key, lo, hi):
        values = [p.get(key) for p in players]
        if any(type(n) is not int or not lo <= n <= hi for n in values):
            raise ValueError("invalid "+key)
        return values

    gate = save.get("gate")
    keys = field("keys", 0, 1)
    xp = field("experience", 0, 1)
    positions = field("position", 1, 5)
    if (type(gate) is not bool or sum(keys) != int(not gate) or
            sum(xp) != sum(keys) or (gate and 3 in positions)):
        raise ValueError("inconsistent gate, item or progression")
    # The new representation has a single owner. Never guess between conflicts.
    return {"format": "corridor-2", "gate": gate, "position": positions,
            "owner": None if gate else keys.index(1), "experience": xp,
            "revision": field("revision", 0, 255)}
