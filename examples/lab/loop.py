# The case supplies board, play(moves) and optionally view(seat).
# The runner owns turn order, sealed submissions, stale-order rejection
# and the transition to a frozen terminal state.
import struct

winner, stage = 0, 0
pending = [0]*SEATS
# Cases with extra private or historical state replace this field list.
CHECKPOINT_FIELDS = "winner stage pending board".split()


def move_value(raw):
    if len(raw) != 3:
        return 0
    move, expected = struct.unpack("<BH", raw)
    if expected != (0 if MODE == "live" else stage) or not 1 <= move <= CHOICES:
        return 0
    return move


def step(tick, commands, timing=None):
    global winner, stage, pending
    current = stage % SEATS
    if tick and not winner:
        moves = [move_value(c) for c in commands]
        if MODE == "turn":
            moves = [value if i == current else 0 for i, value in enumerate(moves)]
        if MODE == "sealed":
            pending = [old or new for old, new in zip(pending, moves)]
            moves = list(pending) if all(pending) else []
        if MODE == "live":
            # Sample each player's latest choice on one-second boundaries.
            # Hold the first step until every player has joined and acted.
            pending = [new or old for old, new in zip(pending, moves)]
            moves = pending if tick % 30 == 0 and (stage or all(pending)) else []
        if moves and (any(moves) or MODE == "live"):
            outcome = play(moves)
            if outcome != -1:
                winner = outcome or 0
                stage += 1
                if stage == 65535 and not winner:
                    winner = 255
            pending = [0]*SEATS
    turn = 1 + stage % SEATS if MODE == "turn" and not winner else 0
    return [struct.pack("<BBHB", winner, turn, stage, bool(pending[i])) + bytes(view(i))
            for i in range(SEATS)]


def best(scores):
    top = max(scores)
    return 1 + scores.index(top) if scores.count(top) == 1 else 255


def view(seat):
    return board
