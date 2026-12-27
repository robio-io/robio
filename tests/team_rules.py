# SPDX-License-Identifier: MPL-2.0
import runpy
from pathlib import Path
import unittest

RULES = Path(__file__).resolve().parents[1] / "examples/teams/game.py"


class TeamRules(unittest.TestCase):
    def load(self, mode="slayer"):
        self.game = runpy.run_path(str(RULES), init_globals={"MODE": mode})["step"].__globals__
        self.players = self.game["players"]
        self.scores = self.game["scores"]
        self.step(0)

    def step(self, tick, fire=(), age=0):
        inputs = [bytes([16, 1, 0]) if i in fire else b"" for i in range(12)]
        return self.game["step"](tick, inputs, [(age, age, 0)] * 12)[0]

    def test_nearest_opponent_and_no_friendly_fire(self):
        self.load()
        self.players[2][:2] = [160, 500]
        self.players[3][:2] = [200, 500]
        self.step(1, [0])
        self.assertEqual([p[3] for p in self.players[:4]], [100, 100, 100, 50])

    def test_simultaneous_trade_draw_and_frozen_result(self):
        self.load()
        self.scores[:] = [29, 29]
        self.players[0][3] = self.players[1][3] = 50
        view = self.step(1, [0, 1])
        self.assertEqual(self.scores, [30, 30])
        self.assertEqual(view[145], 3)
        self.assertEqual(self.step(50, [2]), view)

    def test_overkill_awards_one_point_and_stale_life_cannot_fire(self):
        self.load()
        self.players[2][:2] = [180, 500]
        self.players[1][3] = 50
        self.step(1, [0, 2])
        self.assertEqual(self.scores, [1, 0])
        self.step(46, [1])
        self.assertEqual(self.game["lives"][1], 2)
        self.assertEqual(self.game["shots"], 2)

    def test_rewind_edge_and_new_life(self):
        for offset, life, expected in [(30, 1, 50), (31, 1, 100), (30, 2, 100)]:
            self.load()
            self.players[1][1] = 500 + offset
            self.step(1)
            self.players[1][1] = 600
            self.game["lives"][1] = life
            self.step(2, [0], age=1)
            self.assertEqual(self.players[1][3], expected)

    def test_ctf_requires_home_flag_and_returns_on_timeout(self):
        self.load("ctf")
        a, b = self.players[:2]
        a[0], b[0] = 890, 110
        self.step(1)
        a[0], b[0] = 110, 450
        self.step(2)
        self.assertEqual(self.scores, [0, 0])
        b[3] = 0
        self.step(3)
        self.step(152)
        self.assertEqual(self.game["flags"][0][2], 254)
        self.step(153)
        self.assertEqual(self.game["returns"], 1)
        self.assertEqual(self.scores, [1, 0])

    def test_cart_requires_living_escort_and_defenders_win_at_timeout(self):
        self.load("payload")
        a, b = self.players[:2]
        a[0] = b[0] = 200
        self.step(1)
        self.assertEqual(self.game["cart_state"], 2)
        b[3] = 0
        self.step(2)
        self.assertEqual(self.game["cart"], 204)
        a[3] = 0
        view = self.step(1800)
        self.assertEqual(self.game["cart"], 204)
        self.assertEqual(view[145], 2)


class HeroRules(unittest.TestCase):
    def setUp(self):
        self.g = {"MODE":"slayer"}
        exec(RULES.read_text(), self.g)
        exec(RULES.with_name("heroes.py").read_text(), self.g)
        self.tick = 0
        self.step()

    def step(self, commands=None):
        raw = [(commands or {}).get(i,b"") for i in range(12)]
        view = self.g["step"](self.tick,raw,[(0,0,0)]*12)[0]
        self.tick += 1
        return view

    def countdown(self, mode=1):
        orders = {i:bytes([0,life,0,i//2%3,mode,1]) for i,life in enumerate(self.g["lives"])}
        for _ in range(151):
            view = self.step(orders)
        self.assertEqual(view[177],1)
        self.assertEqual(view[144],mode)

    def test_all_ready_required_and_abandoned_votes_expire(self):
        commands = {i:bytes([0,1,0,2,2,1]) for i in range(12)}
        for _ in range(160):
            self.assertEqual(self.step(dict(list(commands.items())[:-1]))[178],0)
        self.assertEqual(self.step(commands)[178],150)
        for _ in range(90):
            view = self.step()
        self.assertEqual(view[177:179],bytes(2))
        self.assertEqual(view[181:183],bytes(2))
        self.assertEqual(self.step({0:bytes([0,1,0,3,2,1])})[181],0)

    def test_disconnected_seats_cannot_keep_votes_or_restart_the_countdown(self):
        commands = {i:bytes([0,1,0,2,2,1]) for i in range(12)}
        self.assertEqual(self.step(commands)[178],150)
        self.g["ONLINE_MASK"] &= ~(1 << 7)
        view = self.step(commands)
        self.assertEqual(view[178],0)
        self.assertEqual(int.from_bytes(view[181:183],"little"),4095 ^ (1 << 7))
        self.g["ONLINE_MASK"] = 4095
        self.assertEqual(self.step()[178],0)
        self.assertEqual(self.step(commands)[178],150)

    def test_medic_radius_no_revive_and_cooldown(self):
        self.countdown()
        players = self.g["players"]
        for i in (0,1,2,4,6):
            players[i][:2] = [110,360]
            players[i][3] = 40
        players[0][0] += 190
        players[4][3] = 0
        players[6][0] += 191
        cast = {2:bytes([128,2,0,0,0,0])}
        self.step(cast)
        self.assertEqual([players[i][3] for i in (0,1,2,4,6)],[75,40,75,0,40])
        self.step(cast)
        self.assertEqual(players[2][3],75)
        self.assertEqual(self.g["cool"][2],149)
        self.assertEqual(self.g["heroes"][2],1)

    def test_rematch_rejects_old_generation_and_resets_objectives(self):
        self.countdown(0)
        self.g["scores"][:] = [30,12]
        self.assertEqual(self.step()[177],2)
        self.countdown(2)
        self.assertEqual(self.g["round_number"],2)
        self.assertEqual(self.g["scores"],[0,0])
        self.assertEqual(self.g["cart"],200)
        self.assertEqual(len(self.g["history"]),1)
        self.step({0:bytes([145,2,0,0,0,0])})
        self.assertEqual(self.g["players"][0][0],110)
        self.assertEqual(self.g["shots"],0)
        self.assertEqual(self.g["active"][0],0)


class RateParity(unittest.TestCase):
    def rules(self, hz, heroes=False):
        import os
        from unittest.mock import patch
        g = {"MODE": "slayer"}
        with patch.dict(os.environ, ROBIO_TICK_HZ=str(hz)):
            exec(RULES.read_text(), g)
            if heroes:
                exec(RULES.with_name("heroes.py").read_text(), g)
        g["FILL"] = False
        return g

    @staticmethod
    def step(g, tick, first=b""):
        return g["step"](tick, [first]+[b""]*11, [(0,0,0)]*12)[0]

    def test_one_second_motion_fire_and_round_clock(self):
        for hz in (30,60,128):
            with self.subTest(hz=hz):
                g = self.rules(hz)
                g["players"][1][1] = 600
                for t in range(1, hz+1):
                    v = self.step(g,t,bytes([17,1,0]))
                self.assertEqual(g["players"][0][0],350)
                self.assertEqual(g["shots"],3)
                self.assertEqual(int.from_bytes(v[146:148],"little"),59*30)
                for t in range(hz+1,2*hz+1):
                    self.step(g,t,bytes([8,1,0]))
                self.assertEqual(g["players"][0][2],90)
                self.assertEqual(self.step(g,60*hz-1)[145],0)
                self.assertEqual(self.step(g,60*hz)[145],3)

    def test_fractional_motion_and_no_action_replay(self):
        for hz in (30,60,128):
            g = self.rules(hz)
            for t in range(hz):
                cmd = bytes([1,1,0]) if t % g["ticks"](1) == 0 else b""
                self.step(g,t+1,cmd)
            self.assertEqual(g["players"][0][0],350)
            self.assertEqual(g["shots"],0)
            # Stop input. No additional movement after one nominal frame.
            for t in range(1,12):
                self.step(g,hz+t)
            p = g["players"][0]
            x = p[0]
            self.step(g,hz+12)
            self.assertEqual(p[0],x)
            g["players"][1][:4]=[890,500,180,50]
            self.step(g,3*hz,bytes([16,1,0]))
            self.assertEqual(g["players"][1][3],0)
            self.step(g,3*hz+hz*3//2-1)
            self.assertEqual(g["players"][1][3],0)
            self.step(g,3*hz+hz*3//2)
            self.assertEqual(g["players"][1][3],100)

    def test_lobby_lease_cooldowns_powers_and_cart(self):
        for hz in (30,60,128):
            with self.subTest(hz=hz):
                g = self.rules(hz,True)
                ready = [bytes([0,1,0,i//2%3,2,1]) for i in range(12)]
                for t in range(5*hz+1):
                    v = g["step"](t,ready,[(0,0,0)]*12)[0]
                    self.assertEqual(v[177],int(t==5*hz))
                self.assertEqual(len(v),234)
                g["players"][0][0]=260
                for i in range(1,5*hz+2):
                    v = self.step(g,5*hz+i,bytes([128,2,0,0,2,0]))
                    if i==1:
                        self.assertEqual((v[195],v[207]),(150,45))
                    if i==hz:
                        self.assertEqual(g["cart"],320)
                    if i==1+hz*3//2:
                        self.assertEqual(v[207],0)
                    if i==5*hz:
                        self.assertEqual(g["cool"][0],1)
                self.assertEqual(v[195],150)
                g = self.rules(hz,True)
                g["step"](1,ready,[(0,0,0)]*12)
                self.assertEqual(self.step(g,3*hz)[181:183],b"\xff\x0f")
                self.assertEqual(self.step(g,3*hz+1)[181:183],b"\x00\x00")


if __name__ == "__main__":
    unittest.main()
