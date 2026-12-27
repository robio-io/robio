# The game decides what each seat can observe before Robio encodes deltas.
import struct
import sys
from collections import deque
from math import atan2, cos, degrees, radians, sin, sqrt

PROTOCOL, SEATS = 2, 100
CENTER, SIGHT, RANGE = 3000, 800, 500
LIMIT = 660
FILL = "--fill" in sys.argv
# Only used by the paired local benchmark. Never turn this on in a public game.
BROADCAST = "--broadcast" in sys.argv
SEED = globals().get("SEED", 42)


def spawn(i):
    # Jittered 10x10 stratified starts. Reproducible across Python versions.
    n = (SEED + i * 0x9e3779b9) & 0xffffffff
    n = ((n ^ (n >> 16)) * 0x45d9f3b) & 0xffffffff
    return [180 + 600*(i % 10) + n % 241, 180 + 600*(i // 10) + (n >> 16) % 241, 100, 0, 0]


players = [spawn(i) for i in range(SEATS)]  # x, y, HP, eliminations, cooldown
last_input = [-100]*SEATS
history = deque(maxlen=16)
# A restored checkpoint replaces the players list. Never reuse the finished
# views from an older world after that happens.
finished_for, finished_views = None, None
radius, elapsed, result, shots, hits, storm = 4250, 0, 0, 0, 0, 0


def neighbors(points, distance):
    # Uniform grid. Visit each candidate pair once, including across cell
    # boundaries. Cell traversal can mix earlier IDs, so sort only that prefix.
    grid = {}
    visible = [[] for _ in points]
    for i, (x, y, hp, *_) in enumerate(points):
        if not hp:
            continue
        a, b = x // distance, y // distance
        for u in range(a-1, a+2):
            for v in range(b-1, b+2):
                for j in grid.get((u, v), ()):
                    q = points[j]
                    if (q[0]-x)**2 + (q[1]-y)**2 <= distance**2:
                        visible[i].append(j)
                        visible[j].append(i)
        visible[i].sort()  # Later neighbors append in ascending seat order.
        grid.setdefault((a, b), []).append(i)
    return visible


def snapshots():
    alive = sum(p[2] > 0 for p in players)
    header = struct.pack("<HBBHHHH", radius, alive, result, shots, hits, storm, elapsed)
    records = [struct.pack("<BHHB", i, *p[:3]) if p[2] else b""
               for i, p in enumerate(players)]
    if BROADCAST:
        everyone = b"".join(records)
        offset = 0
    else:
        visible = neighbors(players, SIGHT)
    views = []
    for i, p in enumerate(players):
        others = b""
        if p[2]:
            if BROADCAST:
                others = everyone[:offset] + everyone[offset+6:]
                offset += 6
            else:
                others = b"".join(records[j] for j in visible[i])
        views.append(header + struct.pack("<HHBBB", *p) + others)
    return views


def move(p, keys):
    dx = int(bool(keys & 8)) - int(bool(keys & 4))
    dy = int(bool(keys & 2)) - int(bool(keys & 1))
    speed = 7 if dx and dy else 10
    p[0] = max(0, min(6000, p[0]+speed*dx))
    p[1] = max(0, min(6000, p[1]+speed*dy))


def practice(i, nearby):
    x, y = players[i][:2]
    keys = (8 if x < CENTER else 4) | (2 if y < CENTER else 1)
    if nearby and not players[i][4]:
        q = min((players[j] for j in nearby), key=lambda p: (p[0]-x)**2+(p[1]-y)**2)
        if (q[0]-x)**2 + (q[1]-y)**2 <= RANGE**2:
            return keys | 16, round(degrees(atan2(q[1]-y, q[0]-x))) % 360
    return keys, 0


def target(i, angle, timing, poses):
    older, newer, weight = timing
    if older > len(history):
        return None
    a = history[-older] if older else poses
    b = history[-newer] if newer else poses
    dx, dy = cos(radians(angle)), sin(radians(angle))
    px, py = poses[i]
    victim, best = None, float("inf")
    # At most 99 candidates per firing player. No respawns during a round.
    for j, p in enumerate(players):
        if i == j or not p[2]:
            continue
        x = a[j][0] + (b[j][0]-a[j][0])*weight/256 - px
        y = a[j][1] + (b[j][1]-a[j][1])*weight/256 - py
        if x*x+y*y > RANGE**2:
            continue
        along, across = x*dx+y*dy, x*dy-y*dx
        if along >= 0 and abs(across) <= 25+1e-9:
            hit = max(0, along-sqrt(max(0, 625-across*across)))
            if hit < best:
                best, victim = hit, j
    return victim


def step(tick, commands, timing):
    global radius, elapsed, result, shots, hits, storm
    global finished_for, finished_views
    if result:
        if finished_for is not players:
            finished_for, finished_views = players, snapshots()
        return finished_views
    if tick == 0:
        history.append([tuple(p[:2]) for p in players])
        return snapshots()
    elapsed = tick
    radius = max(0, 4250 * (600-tick) // 600)
    fire = []
    nearby = neighbors(players, RANGE) if FILL else None
    orders = []
    for i, p in enumerate(players):
        if not p[2]:
            orders.append((0, 0))
            continue
        keys = angle = 0
        if len(commands[i]) == 3:
            bits, aim = struct.unpack("<BH", commands[i])
            if bits < 32 and aim < 360:
                keys, angle = bits, aim
                last_input[i] = tick
        elif FILL and tick > 15 and tick-last_input[i] > 90:
            keys, angle = practice(i, nearby[i])
        orders.append((keys, angle))
    for i, (keys, angle) in enumerate(orders):
        p = players[i]
        if not p[2]:
            continue
        move(p, keys)
        p[4] = max(0, p[4]-1)
        if keys & 16 and not p[4]:
            fire.append((i, angle))
            p[4] = 15
    poses = [tuple(p[:2]) for p in players]
    shots += len(fire)
    resolved = [(i, target(i, angle, timing[i], poses)) for i, angle in fire]
    for i, j in resolved:
        if j is not None and players[j][2]:
            hits += 1
            players[j][2] = max(0, players[j][2]-34)
            if not players[j][2]:
                players[i][3] += 1
    if tick % 10 == 0:
        for p in players:
            if p[2] and (p[0]-CENTER)**2 + (p[1]-CENTER)**2 > radius**2:
                p[2] = max(0, p[2]-(20 if radius == 0 else 10))
                storm += int(not p[2])
    alive = [i for i, p in enumerate(players) if p[2]]
    if len(alive) <= 1:
        result = alive[0]+1 if alive else 255
    elif tick >= LIMIT:
        # Surviving the final collapse ties on HP, then kills and seat order.
        result = 1 + max(alive, key=lambda i: (players[i][2], players[i][3], -i))
    history.append(poses)
    return snapshots()

# Mutable state needed to continue from a private host checkpoint.
CHECKPOINT_FIELDS = "players last_input history radius elapsed result shots hits storm".split()
