# MODE is set by the generated starter. Even seats are blue, odd seats gold.
from collections import deque
from math import cos, floor, hypot, radians, sin, sqrt
import struct
import sys
import os

PROTOCOL = 2
HEROES = False
SEATS = int(sys.argv[sys.argv.index('--players')+1]) if '--players' in sys.argv else 12
MODE_ID = ("slayer", "ctf", "payload").index(MODE)
FILL = "--fill" in sys.argv
# Use simulation ticks for deadlines, and the original 30 Hz units for
# view fields. A five-second HUD timer must still fit in one byte at 128 Hz.
HZ = int(os.environ.get("ROBIO_TICK_HZ", "30"))
LIMIT = 60*HZ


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


def near(p, x, y, radius):
    return p[3] and (p[0]-x)**2 + (p[1]-y)**2 <= radius**2


def capture(tick):
    global pickups, drops, returns
    for team, flag in enumerate(flags):
        owner = flag[2]
        if owner < SEATS:
            flag[:2] = players[owner][:2]
            if not players[owner][3]:
                flag[2:] = [DROPPED, tick+5*HZ]
                drops += 1
        if flag[2] == DROPPED and (tick >= flag[3] or any(
                near(players[i], *flag[:2], 36) for i in range(team, SEATS, 2))):
            flag[:] = [BASES[team], 500, HOME, 0]
            returns += 1
            continue
        if flag[2] in (HOME, DROPPED):
            for i in range(1-team, SEATS, 2):
                if near(players[i], *flag[:2], 36):
                    flag[:] = [*players[i][:2], i, 0]
                    pickups += 1
                    break
    for team in (0, 1):
        stolen = flags[1-team]
        if (flags[team][2] == HOME and stolen[2] < SEATS and
                near(players[stolen[2]], BASES[team], 500, 36)):
            scores[team] += 1
            stolen[:] = [BASES[1-team], 500, HOME, 0]


def escort():
    global cart, cart_state, contested
    present = [any(near(players[i], cart, 500, 90) for i in range(team, SEATS, 2))
               for team in (0, 1)]
    cart_state = 0
    if present[0] and present[1]:
        contested += 1
        cart_state = 2
    elif present[0]:
        cart = min(800, cart+120/HZ)
        cart_state = 1
    scores[0] = rounded(cart)-200


def practice_input(i, tick):
    # Simple lane opponents for local play. Network simulations disable fill.
    p = players[i]
    if i < 2 and MODE == "ctf":
        return (2 if flags[1-i][2] == i else 1) | 16
    if i < 2 and MODE == "payload":
        advance = (cart-p[0]) * (1 if i == 0 else -1)
        return int(advance > 8) | 16
    return (1 if (tick*30//HZ) % 48 < 24 else 2) | 16


def move(p, keys):
    p[2] = (p[2]+90/HZ*(bool(keys & 8)-bool(keys & 4))) % 360
    f = bool(keys & 1)-bool(keys & 2)
    s = bool(keys & 64)-bool(keys & 32)
    dx, dy = cos(radians(p[2])), sin(radians(p[2]))
    speed = 8/max(1, hypot(f, s))
    for axis, delta in enumerate((f*dx-s*dy, f*dy+s*dx)):
        p[axis] = max(30, min(970, p[axis]+rounded(speed*delta)*30/HZ))
    return dx, dy


def target(i, dx, dy, timing, now):
    older, newer, weight = timing
    if older > len(history):
        return None
    a = history[-older] if older else now
    b = history[-newer] if newer else now
    best, victim = float("inf"), None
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
            elif (tick-last_control[i] < ticks(1) and
                  (not HEROES or ONLINE_MASK & (1 << i))):
                # Bridge short gaps on displays slower than the simulation.
                # Never repeat a shot, cast, or mouse turn.
                keys = translation[i]
            elif FILL and tick > ticks(15) and tick-last_control[i] > 3*HZ:
                keys = practice_input(i, tick)
            if not p[3]:
                continue
            # Weapon cooldown is stored in 1/(30*HZ) seconds. Carry a
            # partial step when held fire crosses the three-shot/s deadline.
            cooldown = p[5]-30 if p[5] else 0
            p[5] = max(0, cooldown)
            if keys:
                direction = move(p, keys)
                if keys & 16 and not p[5]:
                    fire.append((i, *direction))
                    p[5] = 10*HZ+cooldown
        if HEROES:
            apply_powers(tick)
        shots += len(fire)
        now = poses()
        # Resolve all rays before damage. Trades are legal. The lethal shot
        # receives the point in seat order, even with simultaneous overkill.
        resolved = [(i, target(i, dx, dy, timing[i], now)) for i, dx, dy in fire]
        for i, j in resolved:
            if j is None or not players[j][3]:
                continue
            hits += 1
            damage = shot_damage(i, j) if HEROES else 50
            players[j][3] = max(0,players[j][3]-damage)
            if not players[j][3]:
                players[j][6] = tick+ticks(45)
                players[i][4] += 1
                if MODE == "slayer":
                    scores[i%2] += 1

        if MODE == "payload":
            escort()
            if cart == 800:
                winner = 1
            elif tick >= LIMIT:
                winner = 2
        else:
            if MODE == "ctf":
                capture(tick)
            if max(scores) >= (2 if MODE == "ctf" else 30) or tick >= LIMIT:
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
