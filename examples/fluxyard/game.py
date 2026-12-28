MODE = "slayer"
# MODE is set by the generated starter. Even seats are blue, odd seats gold.
from collections import deque
from math import atan2, degrees, cos, floor, hypot, radians, sin, sqrt
import struct
import sys
import os

PROTOCOL = 2
SEATS = int(sys.argv[sys.argv.index('--players')+1]) if '--players' in sys.argv else 12
MODE_ID = ("slayer", "ctf", "payload").index(MODE)
FILL = "--fill" in sys.argv
# Use simulation ticks for deadlines, and the original 30 Hz units for
# view fields. A five-second HUD timer must still fit in one byte at 128 Hz.
HZ = int(os.environ.get("ROBIO_TICK_HZ", "30"))
LIMIT = 90*HZ


def ticks(frames):
    return (frames*HZ+29)//30


def frames(ticks_left):
    return (ticks_left*30+HZ-1)//HZ


def rounded(value):
    return floor(value+0.5)


HOME, DROPPED = 255, 254
BASES = (110, 890)
LANES = (500, 360, 640, 220, 780, 900)
if SEATS > 12:
    # Leave the center lane clear for the first pair. Spread larger teams
    # across both sides of the arena without stacking players at spawn.
    pairs = (SEATS + 1) // 2
    LANES = [500] + [500 + (-1 if i % 2 else 1) * (64 + (i-1)//2 * 400 // (pairs//2))
                     for i in range(1, pairs)]
SPAWNS = [(BASES[i % 2], LANES[i // 2], 180*(i % 2)) for i in range(SEATS)]
# x, y, heading, health, eliminations, cooldown, respawn tick
players = [[*point, 100, 0, 0, 0] for point in SPAWNS]
lives = [1]*SEATS
last_control = [-4*HZ]*SEATS
translation = [0]*SEATS
history = deque(maxlen=max(61,(HZ+1)//2+1))
flags = [[x, 500, HOME, 0] for x in BASES]
cart, cart_state = 200, 0
scores = [0, 0]
remaining = LIMIT
winner = shots = hits = contested = pickups = drops = returns = 0



# Cover bounds are shared with the client's ray caster and prediction.
COVER = [(x-40, y-52, x+40, y+52)
         for x in (305, 695) for y in (344, 656)]
COVER += [(455, 110, 545, 200), (455, 800, 545, 890)]


def blocked(x, y):
    return any(left-22 < x < right+22 and top-22 < y < bottom+22
               for left, top, right, bottom in COVER)


def wall_distance(p, dx, dy):
    # First intersection along this ray, using two slab intervals.
    ux, uy = 1/(dx or 1e-12), 1/(dy or 1e-12)
    nearest = 2000
    for left, top, right, bottom in COVER:
        a, b = (left-p[0])*ux, (right-p[0])*ux
        c, d = (top-p[1])*uy, (bottom-p[1])*uy
        entry = max(min(a,b), min(c,d))
        if 0 <= entry <= min(max(a,b), max(c,d)):
            nearest = min(nearest, entry)
    return nearest


def practice_input(i, tick):
    # Track the closest visible rival. Push into the charge rail, then weave.
    p = players[i]
    angle = radians(p[2])
    dx, dy, distance = 500-p[0], 500-p[1], float('inf')
    for j in range(1-i%2, SEATS, 2):
        q = players[j]
        if not q[3]:
            continue
        x, y = q[0]-p[0], q[1]-p[1]
        r = max(1, hypot(x, y))
        if r < distance and wall_distance(p, x/r, y/r) >= r:
            dx, dy, distance = x, y, r
    error = (degrees(atan2(dy, dx))-p[2]+180)%360-180
    keys = 8 if error > 1.5 else 4 if error < -1.5 else 0
    phase = (tick*30//HZ + i*17) % 52
    if abs(error) < 6 and distance < 680 and phase < 24:
        keys |= 16
    if abs(error) < 65:
        if distance > 230 and abs(p[0]-500) > 55:
            keys |= 1
        elif distance < 125:
            keys |= 2
        if distance < 400 or blocked(p[0]+40*cos(angle), p[1]+40*sin(angle)):
            keys |= 32 if phase < 26 else 64
    return keys


def move(p, keys):
    p[2] = (p[2]+90/HZ*(bool(keys & 8)-bool(keys & 4))) % 360
    f = bool(keys & 1)-bool(keys & 2)
    s = bool(keys & 64)-bool(keys & 32)
    dx, dy = cos(radians(p[2])), sin(radians(p[2]))
    speed = 11/max(1, hypot(f, s))
    for axis, delta in enumerate((f*dx-s*dy, f*dy+s*dx)):
        old = p[axis]
        p[axis] = max(30, min(970, old+rounded(speed*delta)*30/HZ))
        if blocked(*p[:2]):
            p[axis] = old
    return dx, dy


def target(i, dx, dy, timing, now):
    older, newer, weight = timing
    if older > len(history):
        return None
    a = history[-older] if older else now
    b = history[-newer] if newer else now
    best, victim = wall_distance(now[i], dx, dy), None
    # A linear scan beats maintaining a broad phase for this arena.
    for j in range(1-i%2, SEATS, 2):
        if not now[j][2] or a[j][2] != now[j][2] or b[j][2] != now[j][2]:
            continue
        x = a[j][0] + (b[j][0]-a[j][0])*weight/256 - now[i][0]
        y = a[j][1] + (b[j][1]-a[j][1])*weight/256 - now[i][1]
        along, across = x*dx+y*dy, abs(x*dy-y*dx)
        if along >= 0 and across <= 30+1e-9:
            distance = max(0, along-sqrt(max(0, 900-across**2)))
            if distance < best:
                best, victim = distance, j
    return victim


def poses():
    return [(p[0], p[1], life if p[3] else 0) for p, life in zip(players, lives)]


def step(tick, commands, timing):
    global shots, hits, winner, remaining
    fire = []
    if tick and not winner:
        remaining = max(0, LIMIT-tick)
        for i, p in enumerate(players):
            if p[6] and p[6] <= tick:
                p[:] = [*SPAWNS[i], 100, p[4], 0, 0]
                lives[i] += 1
            keys = 0
            if len(commands[i]) == 3:
                last_control[i] = tick
                translation[i] = 0
                bits, actor = struct.unpack("<BH", commands[i])
                if bits < 128 and actor == lives[i]:
                    keys = bits
                    translation[i] = bits & 99  # WASD only
            elif tick-last_control[i] < ticks(1):
                # Bridge short gaps on displays slower than the simulation.
                # Never repeat a shot, cast, or mouse turn.
                keys = translation[i]
            elif FILL and tick > ticks(45) and tick-last_control[i] > 3*HZ:
                keys = practice_input(i, tick)
            if not p[3]:
                continue
            # Weapon cooldown is stored in 1/(30*HZ) seconds. Carry a
            # partial step when held fire crosses the next firing deadline.
            cooldown = p[5]-30 if p[5] else 0
            p[5] = max(0, cooldown)
            if keys:
                direction = move(p, keys)
                if keys & 16 and not p[5]:
                    fire.append((i, *direction))
                    p[5] = 4*HZ+cooldown
        shots += len(fire)
        now = poses()
        # Resolve all rays before damage. Trades are legal. The lethal shot
        # receives the point in seat order, even with simultaneous overkill.
        resolved = [(i, target(i, dx, dy, timing[i], now)) for i, dx, dy in fire]
        for i, j in resolved:
            if j is None or not players[j][3]:
                continue
            hits += 1
            damage = 50 if abs(players[i][0]-500) <= 55 else 25
            players[j][3] = max(0,players[j][3]-damage)
            if not players[j][3]:
                players[j][6] = tick+ticks(30)
                players[i][4] += 1
                scores[i%2] += 1

        if max(scores) >= 60 or tick >= LIMIT:
            winner = 3 if scores[0] == scores[1] else 1 + int(scores[1] > scores[0])
    history.append(poses())
    # Keep fractional positions and headings in the simulation. Quantize
    # only the snapshot so high rates never round a small velocity to zero.
    view = b"".join(struct.pack("<HHHBHB", rounded(x), rounded(y), rounded(a)%360,
                               hp, score, (cd+HZ-1)//HZ)
                    for x,y,a,hp,score,cd,_ in players)
    view += struct.pack(f"<{SEATS}HBBHHH", *lives, MODE_ID, winner, frames(remaining), *scores)
    view += b"".join(struct.pack("<HHB", rounded(f[0]), rounded(f[1]), f[2]) for f in flags)
    view += struct.pack("<HB6H", rounded(cart), cart_state, shots, hits, contested, pickups, drops, returns)
    return [view]*SEATS

# Mutable state needed to continue from a private host checkpoint.
CHECKPOINT_FIELDS = "MODE MODE_ID players lives last_control translation history flags cart cart_state scores remaining winner shots hits contested pickups drops returns".split()

# Robio live. One private, full-duplex socket, inherited as descriptor 0.
import socket
import struct

def checkpoint(header_tick, reader, channel):
    # Reserved seat count zero. These messages never travel to a player.
    import json
    from collections import deque
    op = reader.read(1)
    if op == b"S":
        values = [sorted(v) if isinstance(v, set) else list(v) if isinstance(v, deque) else v
                  for v in (globals()[k] for k in CHECKPOINT_FIELDS)]
        data = json.dumps([header_tick, values], separators=(",", ":"), allow_nan=False).encode()
        if not 0 < len(data) <= 1048576:
            raise ValueError("oversized game checkpoint")
        channel.sendall(struct.pack("<I", len(data)) + data)
    elif op == b"L":
        size, = struct.unpack("<I", reader.read(4))
        if not 0 < size <= 1048576:
            raise ValueError("invalid checkpoint size")
        saved_tick, values = json.loads(reader.read(size))
        if saved_tick != header_tick or len(values) != len(CHECKPOINT_FIELDS):
            raise ValueError("incompatible game checkpoint")
        for k, value in zip(CHECKPOINT_FIELDS, values):
            current = globals()[k]
            if isinstance(current, deque):
                value = deque(value, maxlen=current.maxlen)
            elif isinstance(current, set):
                value = set(value)
            globals()[k] = value
        channel.sendall(b"R")
    else:
        raise ValueError("unknown game checkpoint operation")


capacity = globals().get("SEATS", 2)
timed = globals().get("PROTOCOL", 1) == 2
with socket.socket(fileno=0) as channel:
    reader = channel.makefile("rb")
    while header := reader.read(5):
        tick, seats = struct.unpack("<IB", header)
        if not seats and globals().get("CHECKPOINT_FIELDS"):
            checkpoint(tick, reader, channel)
            continue
        assert seats == capacity
        if globals().get("PRESENCE", False):
            ONLINE_MASK = int.from_bytes(reader.read((seats+7)//8), "little")
        commands, timing = [], []
        for _ in range(seats):
            size, = struct.unpack("<H", reader.read(2))
            if timed:
                timing.append(struct.unpack("<BBB", reader.read(3)))
            commands.append(reader.read(size))
        views = step(tick, commands, timing) if timed else step(tick, commands)
        assert len(views) == seats
        channel.sendall(b"".join(struct.pack("<H", len(v)) + v for v in views))
