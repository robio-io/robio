# SPDX-License-Identifier: MPL-2.0
"""Deterministic property checks for the trusted, bundled lab rules only."""
import argparse
from io import BytesIO
from pathlib import Path
import random
from itertools import product
from collections import defaultdict, deque
import struct
import json

ROOT = Path(__file__).resolve().parents[1] / 'examples' / 'lab'


def check_paths(game):
    """Exhaust every reachable board between rounds for four slow games.

    Turn symmetry permits merging states that differ only in who's next.
    Include rejected moves and both players' simultaneous choices.
    """
    name, fields, source = game
    moves = range(1, int(fields[4])+1)
    actions = list(product(moves, repeat=2)) if fields[3] == 'sealed' else [(x,0) for x in moves]
    env = dict(MODE=fields[3], SEATS=2, CHOICES=int(fields[4]))
    exec(source, env)
    def key():
        return tuple(env['board']), tuple(sorted(env.get('seen', ())))
    root = key()
    todo, discovered = deque([root]), {root}
    exits, parents = set(), defaultdict(set)
    while todo:
        state = todo.popleft()
        for action in actions:
            env['board'][:] = state[0]
            if 'seen' in env:
                env['seen'] = set(state[1])
            if env['play'](list(action)) in (1,2,254,255):
                exits.add(state)
                continue
            child = key()
            parents[child].add(state)
            if child not in discovered:
                discovered.add(child)
                todo.append(child)
    todo.extend(exits)
    while todo:
        for parent in parents[todo.popleft()]:
            if parent not in exits:
                todo.append(parent)
                exits.add(parent)
    assert exits == discovered, (name, discovered-exits)
    return len(discovered)


# Use the generated game socket codec with in-memory byte streams. The
# independent CLI wire suite also exercises the same operations over IPC.
CODEC = compile((ROOT.parent / 'loop.py').read_text().split('\ncapacity = globals()', 1)[0],
                'checkpoint', 'exec')


class Reply(BytesIO):
    sendall = BytesIO.write


def restored(source, env, tick):
    saved = Reply()
    env['checkpoint'](tick, BytesIO(b'S'), saved)
    packet = saved.getvalue()
    assert 0 < len(packet) - 4 <= 1048576
    assert struct.unpack('<I', packet[:4])[0] == len(packet) - 4
    copy = {name: env[name] for name in ('SEATS', 'CHOICES', 'MODE')}
    exec(source, copy)
    exec(CODEC, copy)
    response = Reply()
    copy['checkpoint'](tick, BytesIO(b'L' + packet), response)
    assert response.getvalue() == b'R'
    # Include hidden values that might only become visible on a later turn.
    for field in env['CHECKPOINT_FIELDS']:
        assert env[field] == copy[field], (field, tick)
    return copy['step']


def stress(game, rounds, seed, checkpoints):
    name, fields, source = game
    _, _, count, mode, choices, _, labels = fields
    seats, size = int(count), 5 + len(labels.split(','))
    clock = 30 if mode == 'live' else 1
    rng = random.Random(f'{name}.{seed}')
    steps = finished = saves = compared = 0
    split = random.Random(f'checkpoint.{name}.{seed}')
    for trial in range(rounds):
        env = dict(MODE=mode, SEATS=seats, CHOICES=int(choices))
        exec(source, env)
        if checkpoints:
            exec(CODEC, env)
        shadow = None
        def step(tick, commands):
            nonlocal shadow, saves, compared
            result = env['step'](tick, commands)
            if shadow is not None:
                assert shadow(tick, commands) == result, (name, trial, tick, 'divergent save')
                compared += seats
            if checkpoints and not env['winner'] and (tick == 0 or not split.randrange(5)):
                shadow = restored(source, env, tick)
                saves += 1
            return result
        before = step(0, [b'']*seats)
        assert len(before) == seats and all(len(x) == size for x in before)
        for tick in range(1, 129):
            steps += 1
            stage = env['stage']
            stamp = stage if clock == 1 else 0
            if clock == 1:
                # Old commands, unsupported actions and bad payload lengths must
                # leave all fields untouched, even during sealed submissions.
                invalid = [rng.choice((b'', b'1', b'_'*512, bytes(3),
                           struct.pack('<BH', 1, (stage-1) % 65536))) for _ in range(seats)]
                assert step(2*tick-1, invalid) == before, (name, trial, tick, "stale")
            moves = [struct.pack('<BH', rng.randint(1,int(choices)), stamp)
                     if rng.randrange(4) else b'' for _ in range(seats)]
            time = tick*30 if clock == 30 else tick*2
            if clock == 30:
                # Unaligned commands may update only their owner's pending bit.
                early = step(time-1, moves)
                assert all(x[:4]+x[5:] == y[:4]+y[5:] for x,y in zip(before,early))
                moves = [b'']*seats
            after = step(time, moves)
            assert len(after) == seats and all(len(x) == size for x in after)
            assert all(x[:4] == after[0][:4] and x[4] <= 1 for x in after)
            winner, turn, new_stage = struct.unpack_from('<BBH', after[0])
            assert new_stage in (stage, stage+1)
            if new_stage == stage:
                assert all(x[5:] == y[5:] for x,y in zip(before,after)), (name, trial, tick)
            assert turn == (1 + new_stage % seats if mode == 'turn' and not winner else 0)
            if winner:
                assert winner in (254,255) or winner <= seats
                assert step(time+clock, [b'\x01\0\0']*seats) == after
                finished += 1
                break
            before = after
    return dict(game=name, steps=steps, finished=finished, saves=saves, compared=compared)


def games():
    loop = (ROOT / 'loop.py').read_text()
    for family in sorted(ROOT.glob('*.py')):
        for block in family.read_text().split('# @')[1:]:
            head, body = block.split('\n', 1)
            fields = head.split('|')
            yield fields[0], fields, compile(loop+'\n'+body, fields[0], 'exec')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--seed', type=int, default=42)
    parser.add_argument('--rounds', type=int, default=100)
    parser.add_argument('--game')
    parser.add_argument('--checkpoints', action='store_true', help='compare random game restores and private views')
    args = parser.parse_args()
    if not __debug__ or not 1 <= args.rounds <= 100000:
        parser.error('enable assertions and use 1..100000 rounds')
    paths = {g[0]: check_paths(g) for g in games()
             if g[0] in ('knight-path', 'switches', 'lockstep', 'tug') and (not args.game or g[0]==args.game)}
    runs = [stress(g, args.rounds, args.seed, args.checkpoints) for g in games() if not args.game or g[0]==args.game]
    if not runs:
        parser.error('unknown game')
    print(json.dumps(dict(seed=args.seed, pathsChecked=paths, games=len(runs), rounds=args.rounds*len(runs),
        steps=sum(r['steps'] for r in runs), finished=sum(r['finished'] for r in runs),
        checkpoints=sum(r['saves'] for r in runs), checkpointViewChecks=sum(r['compared'] for r in runs),
        noFinishes=[r['game'] for r in runs if not r['finished']])))
