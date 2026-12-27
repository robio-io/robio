# Optional 6v6 lobby and hero rules. The base view stays at offsets 0..176.
HEROES = True
PRESENCE = True
ONLINE_MASK = (1 << SEATS) - 1
MODES = ("slayer", "ctf", "payload")
GUARD, MEDIC, RANGER = range(3)
LOBBY, PLAYING, RESULTS = range(3)
MIN_READY = 1 if FILL else SEATS
phase, countdown, start_at, round_number = LOBBY, 0, 0, 0
heroes = [(i//2)%3 for i in range(SEATS)]
votes = [0]*SEATS
ready_until = [0]*SEATS
cool = [0]*SEATS
active = [0]*SEATS
casts = [False]*SEATS
team_step = step


def apply_powers(tick):
    # Resolve after all movement, before all damage. No revive on heal.
    for i,p in enumerate(players):
        active[i] = max(0,active[i]-1) if p[3] else 0
        cool[i] = max(0,cool[i]-1)
        if not p[3] or cool[i] or not casts[i]:
            continue
        cool[i] = 5*HZ
        active[i] = ticks((45,12,30)[heroes[i]])
        if heroes[i] == MEDIC:
            for ally in players[i%2::2]:
                if near(ally,p[0],p[1],190):
                    ally[3] = min(100,ally[3]+35)


def shot_damage(i,j):
    amount = 75 if heroes[i]==RANGER and active[i] else 50
    return (amount+1)//2 if heroes[j]==GUARD and active[j] else amount


def reset_arena(tick):
    global MODE, MODE_ID, phase, countdown, start_at, round_number
    global cart, cart_state, remaining, winner, shots, hits, contested, pickups, drops, returns
    ballots = [vote for vote,until in zip(votes,ready_until) if until>tick]
    MODE_ID = max(range(3),key=ballots.count)
    MODE = MODES[MODE_ID]
    phase, countdown, start_at = PLAYING, 0, tick
    round_number += 1
    players[:] = [[*point,100,0,0,0] for point in SPAWNS]
    history.clear()
    for i in range(SEATS):
        lives[i] += 1
        last_control[i] = -4*HZ
        translation[i] = 0
        ready_until[i] = cool[i] = active[i] = 0
        casts[i] = False
    flags[:] = [[x,500,HOME,0] for x in BASES]
    scores[:] = [0,0]
    cart, cart_state, remaining = 200, 0, LIMIT
    winner = shots = hits = contested = pickups = drops = returns = 0


def step(tick,commands,timing):
    global phase, countdown
    orders = [b'']*SEATS
    elapsed = tick-start_at
    for i,raw in enumerate(commands):
        casts[i] = False
        if not (ONLINE_MASK & (1 << i)):
            ready_until[i] = 0
            raw = b""
        if not raw:
            if phase == PLAYING and FILL and elapsed > ticks(15) and elapsed-last_control[i] > 3*HZ:
                casts[i] = (elapsed+ticks(i*13))%(5*HZ) == 0
            continue
        if len(raw) != 6:
            continue
        keys,life,hero,mode,ready = struct.unpack("<BHBBB",raw)
        if life != lives[i] or hero>2 or mode>2 or ready>1:
            continue
        if phase != PLAYING:
            if ready or phase == LOBBY:
                phase = LOBBY
                heroes[i], votes[i] = hero, mode
                ready_until[i] = tick+3*HZ if ready else 0
        elif not ready:
            orders[i] = struct.pack("<BH",keys&127,life)
            casts[i] = bool(keys&128) and bool(players[i][3])

    if phase == LOBBY:
        count = sum(t>tick for t in ready_until)
        if count < MIN_READY:
            countdown = 0
        elif not countdown:
            countdown = 5*HZ
        else:
            countdown -= 1
            if not countdown:
                # Leave enough generation space for every possible respawn.
                if max(lives) >= 65490:
                    raise RuntimeError("restart room before generation rollover")
                reset_arena(tick)
    current = tick-start_at if phase == PLAYING else 0
    base = team_step(current,orders,timing)[0]
    if phase == PLAYING and winner:
        phase = RESULTS
    mask = sum(1<<i for i,t in enumerate(ready_until) if t>tick)
    extra = struct.pack("<BBHH",phase,frames(countdown),round_number,mask)
    extra += bytes(heroes+[frames(v) for v in cool+active]+votes)
    extra += struct.pack("<HB",ONLINE_MASK,MIN_READY)
    return [base+extra]*SEATS

# Mutable state needed to continue from a private host checkpoint.
CHECKPOINT_FIELDS += "phase countdown start_at round_number heroes votes ready_until cool active casts ONLINE_MASK".split()
