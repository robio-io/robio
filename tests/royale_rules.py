# SPDX-License-Identifier: MPL-2.0
from pathlib import Path
import json
import runpy
import struct
import unittest

RULES = Path(__file__).resolve().parents[1] / "examples/royale/game.py"


def reference_scenario():
    """Seed 42, no combat. Compare the grid filter to all pairs at known positions."""
    starts, directions = [], []
    for i in range(100):
        word = (42 + i * 0x9e3779b9) % (1 << 32)
        word = ((word ^ (word >> 16)) * 0x45d9f3b) % (1 << 32)
        row, col = divmod(i, 10)
        offset = 7 if i == 0 else 0  # Original tick-one diagonal input.
        starts.append((180 + 600*col + word % 241 + offset,
                       180 + 600*row + (word >> 16) % 241 + offset))
        directions.append((1 - 2*(col % 2), 1 - 2*(row % 2)))

    cases = []
    for tick in range(1, 12):
        direction = 1 if tick <= 6 else -1
        moves = [[(8 if dx == direction else 4) | (2 if dy == direction else 1), 0, 0]
                 for dx, dy in directions]
        case = {"tick": tick, "inputs": [[10, 0, 0]] if tick == 1 else moves}
        if tick in (1, 6, 11):
            distance = 35 if tick == 6 else 0
            points = [(x + distance*dx, y + distance*dy)
                      for (x, y), (dx, dy) in zip(starts, directions)]
            header = struct.pack("<HBBHHHH", 4250*(600-tick)//600, 100, 0, 0, 0, 0, tick)
            case["expect"] = []
            for i, (x, y) in enumerate(points):
                others = b"".join(struct.pack("<BHHB", j, a, b, 100)
                                  for j, (a, b) in enumerate(points)
                                  if i != j and (x-a)**2 + (y-b)**2 <= 800**2)
                case["expect"].append(list(header + struct.pack("<HHBBB", x, y, 100, 0, 0) + others))
        cases.append(case)
    return cases


class Royale(unittest.TestCase):
    def test_all_seats_leave_and_reenter_interest_sets(self):
        cases = json.loads(RULES.with_name("scenario.json").read_text())
        self.assertEqual(cases, reference_scenario())
        before, moved, returned = [{(i, j) for i, view in enumerate(c["expect"]) for j in view[19::6]}
                                   for c in cases if "expect" in c]
        self.assertTrue(before - moved)
        self.assertTrue(moved - before)
        self.assertEqual(returned, before)

    def setUp(self):
        self.game = runpy.run_path(str(RULES))["step"].__globals__
        self.players = self.game["players"]
        for p in self.players:
            p[2] = 0

    def actor(self, seat, x, y, hp=100):
        self.players[seat][:] = [x, y, hp, 0, 0]

    def step(self, tick, orders=(), age=0):
        inputs = [struct.pack("<BH", *order) for order in orders]
        inputs.extend([b""]*(100-len(inputs)))
        return self.game["step"](tick, inputs, [(age, age, 0)]*100)

    def test_radius_and_cell_boundaries_and_exit(self):
        self.actor(0, 799, 799)
        self.actor(1, 1599, 799)
        self.actor(2, 1599, 800)
        self.actor(3, 800, 800)
        self.assertEqual(self.step(0)[0][19::6], bytes([1, 3]))
        self.assertEqual(self.step(1, [(0, 0), (8, 0)])[0][19::6], bytes([3]))
        self.assertEqual(self.step(2, [(0, 0), (4, 0)])[0][19::6], bytes([1, 3]))

    def test_neighbor_cell_iteration_cannot_reorder_remote_ids(self):
        self.actor(0, 810, 800)
        self.actor(1, 790, 800)
        self.actor(2, 800, 800)
        self.actor(3, 800, 790)
        self.assertEqual(self.step(0)[2][19::6], bytes([0, 1, 3]))
        self.assertEqual(self.step(1, [(4, 0), (8, 0)])[2][19::6], bytes([0, 1, 3]))

    def test_dense_final_circle_never_truncates_or_includes_self(self):
        for i in range(100):
            self.actor(i, 3000+i, 3000)
        for i, view in enumerate(self.step(0)):
            self.assertEqual(view[19::6], bytes(j for j in range(100) if i != j))

    def test_finished_views_ignore_inputs_and_rebuild_on_restore(self):
        self.actor(0, 3100, 3000)
        self.step(0)
        final = self.step(1)
        self.assertEqual(final[0][3], 1)
        cached = self.step(2, [(24, 0)])
        self.assertEqual(cached, final)
        self.assertIs(self.step(3), cached)
        # The checkpoint loader assigns new lists in the worker.
        self.game["players"] = [p.copy() for p in self.players]
        self.game["players"][0][0] = 3500
        self.assertEqual(struct.unpack_from("<H", self.step(4)[0], 12)[0], 3500)

    def test_rewind_resolves_edge_and_eliminated_seats_lose_radar(self):
        self.actor(0, 400, 400)
        self.actor(1, 600, 425, 34)
        self.actor(2, 800, 400)
        self.step(0)
        views = self.step(1, [(16, 0), (2, 0)], age=1)
        self.assertEqual(views[0][17], 1)
        self.assertEqual(views[0][19::6], bytes([2]))
        self.assertEqual(len(views[1]), 19)
        previous = self.game["last_input"][1]
        self.assertEqual(self.step(2, [(0, 0), (24, 0)])[1][16], 0)
        self.assertEqual(previous, self.game["last_input"][1])

    def test_storm_and_winner_freeze(self):
        self.actor(0, 3000, 3000)
        self.actor(1, 0, 0, 10)
        self.step(0)
        views = self.step(10)
        self.assertEqual(views[0][2:4], bytes([1, 1]))
        self.assertEqual(self.game["storm"], 1)
        self.assertEqual(self.step(11, [(8, 0)]), views)

    def test_invalid_orders_ignored_and_trade_draws(self):
        self.actor(0, 3000, 3000, 34)
        self.actor(1, 3100, 3000, 34)
        self.step(0)
        self.step(1, [(24, 360), (255, 180)])
        self.assertEqual(self.game["shots"], 0)
        self.assertEqual(self.players[0][0], 3000)
        self.assertEqual(self.step(2, [(16, 0), (16, 180)])[0][3], 255)


if __name__ == "__main__":
    unittest.main()
