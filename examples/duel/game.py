# Crossline, live v2. Integer movement, planar hitscan and simultaneous damage.
from collections import deque
from math import sin, cos, radians, hypot, floor
import struct

PROTOCOL = 2
spawn = [(200, 500, 0), (800, 500, 180)]
players = [[*point, 100, 0, 0, 0] for point in spawn]
# x, y, heading, health, score, cooldown, respawn tick
lives = [1, 1]
history = deque(maxlen=61)
receipts = [(0, 0, 0, 0, 0)] * 2


def hundredths(value):
    return max(-32768, min(32767, round(100*value)))


def pose(i):
    p = players[i]
    return (p[0], p[1], lives[i], p[3] > 0)


def step(tick, commands, timing):
    fire = []
    for i, p in enumerate(players):
        if p[6] and p[6] <= tick:
            p[:] = [*spawn[i], 100, p[4], 0, 0]
            lives[i] = (lives[i] + 1) & 65535
        if not p[3]:
            continue
        p[5] = max(0, p[5]-1)
        if len(commands[i]) != 5:
            continue
        keys, actor, target = struct.unpack("<BHH", commands[i])
        if actor != lives[i] or keys & 128:
            continue
        p[2] = (p[2] + 3 * (bool(keys & 8) - bool(keys & 4))) % 360
        forward = bool(keys & 1) - bool(keys & 2)
        side = bool(keys & 64) - bool(keys & 32)
        angle = radians(p[2])
        dx, dy = cos(angle), sin(angle)
        speed = 8 / max(1, hypot(forward, side))
        for axis, delta in enumerate((forward*dx-side*dy, forward*dy+side*dx)):
            p[axis] = max(30, min(970, floor(p[axis] + speed * delta + 0.5)))
        if keys & 16 and not p[5]:
            fire.append((i, dx, dy, target))
            p[5] = 10

    # Keep the shooter's authoritative post-input pose. Only query the
    # target in history. No rollback of world state, timers or damage.
    hits = []
    for i, dx, dy, generation in fire:
        j = 1-i
        older, newer, blend = timing[i]
        age = older*256 - (older-newer)*blend
        shot = (receipts[i][0]+1) & 65535
        now = pose(j)
        if older > len(history):
            receipts[i] = (shot, age, 3, 0, 0)
            continue
        a = history[-older][j] if older else now
        b = history[-newer][j] if newer else now
        if any(s[2] != generation or not s[3] for s in (a, b, now)):
            receipts[i] = (shot, age, 3, 0, 0)
            continue

        def margin(x, y):
            x, y = x-players[i][0], y-players[i][1]
            if x*dx+y*dy < 0:
                return -hypot(x, y)
            return 30-abs(x*dy-y*dx)

        rewind = margin(a[0]+(b[0]-a[0])*blend/256, a[1]+(b[1]-a[1])*blend/256)
        current = margin(now[0], now[1])
        hit = rewind >= -1e-9
        if hit:
            hits.append(i)
        receipts[i] = (shot, age, 2 if hit else 1, hundredths(rewind), hundredths(current))

    for i in hits:
        target = players[1-i]
        target[3] -= 50
        if not target[3]:
            players[i][4] = min(65535, players[i][4]+1)
            target[6] = tick + 45
    history.append((pose(0), pose(1)))
    public = b"".join(struct.pack("<HHHBHB", *p[:6]) for p in players)
    public += struct.pack("<HH", *lives)
    return [public + struct.pack("<HHBhh", *r) for r in receipts]

# Mutable state needed to continue from a private host checkpoint.
CHECKPOINT_FIELDS = "players lives history receipts".split()
