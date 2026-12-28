#!/usr/bin/env python3
"""Maintainer-only comparison. Python is needed here to run the reference worker."""
import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]
REFERENCE = ROOT / 'examples/fluxyard'
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('output', type=Path, help='new results folder')
parser.add_argument('--cli', type=Path, default=ROOT / 'target/release/robio')
parser.add_argument('--seconds', type=int, default=15, choices=range(5, 31))
parser.add_argument('--repeats', type=int, default=3)
parser.add_argument('--quick', action='store_true', help='skip pacing for debugging')
args = parser.parse_args()
out = args.output.resolve()
out.mkdir(mode=0o700)
cli = str(args.cli.resolve())
os.environ['ROBIO_HOME'] = str(Path(os.environ.get("ROBIO_HOME", out/'home')).resolve())


def run(*cmd, wasm=False):
    # No system PATH, external game runtime or developer tools for the WASM side.
    env = dict(os.environ)
    if wasm:
        env = dict(PATH=str(out/'empty'), HOME=str(out), ROBIO_HOME=env['ROBIO_HOME'])
    p = subprocess.run([cli, *cmd, '--json'], env=env, stdout=subprocess.PIPE)
    if p.returncode:
        raise RuntimeError(p.stdout.decode())
    result = json.loads(p.stdout)
    assert result['ok']
    return result


def schedule(hz):
    # Record life IDs from the Python rules once. Both contenders receive the
    # same bytes, including movement, strafing, shots, death and respawn.
    code = (REFERENCE/'game.py').read_text().split('# Robio live.')[0]
    game = {}
    old = os.environ.get('ROBIO_TICK_HZ')
    os.environ['ROBIO_TICK_HZ'] = str(hz)
    exec(compile(code, 'game.py', 'exec'), game)
    if old is None:
        del os.environ['ROBIO_TICK_HZ']
    else:
        os.environ['ROBIO_TICK_HZ'] = old
    rows = []
    for tick in range(1 + args.seconds * hz):
        commands = []
        for seat, life in enumerate(game['lives']):
            phase = (tick * 30 // hz + 7 * (seat // 2)) % 90
            keys = 16 | (1 if phase < 45 else 2)
            if seat >= 2:
                keys |= 32 if phase < 45 else 64
            if seat >= 8:
                keys |= 4 if phase < 45 else 8
            commands.append(bytes([keys, life, 0]) if tick else b'')
        game['step'](tick, commands, [(0, 0, 0)]*12)
        if tick:
            rows.append(dict(tick=tick, inputs=list(map(list, commands))))
    assert not game['winner'] and game['hits'] and sum(game['scores'])
    return rows, {k:game[k] for k in ('shots','hits','scores')}


def prepare(hz):
    wasm, py = out/f'wasm{hz}', out/f'python{hz}'
    t = time.perf_counter()
    report = run('new', wasm, '--template','fluxyard','--hz',str(hz),wasm=True)
    print(hz,'Hz, build seconds',round(time.perf_counter()-t,3),report['workerBytes'],flush=True)
    py.mkdir()
    spec = json.loads((REFERENCE/'robio.json').read_text())
    spec['tickHz'] = hz
    (py/'robio.json').write_text(json.dumps(spec))
    shutil.copy(REFERENCE/'game.py',py)
    rows, counts = schedule(hz)
    for folder in (py,wasm):
        if folder == py:
            for file in ('scenario.json','client.html'):
                shutil.copy(wasm/file,folder)
        (folder/'trace.json').write_text(json.dumps(rows,separators=(',',':')))
        for test in (['test',folder],['test',folder,'--wire']):
            run(*test,wasm=folder==wasm)
    print(hz,'Hz recorded',counts,flush=True)
    return counts


def measure(hz, engine, rep):
    folder = out/f'{engine}{hz}'
    result = run('load',folder,'--scenario','trace.json',
                 *([] if args.quick else ['--paced']),wasm=engine=='wasm')
    (out/f'{hz}-{engine}-{rep}.json').write_text(json.dumps(result,indent=2))
    p, usage = result['performance'], result['workerUsage']
    assert result['participants']==12 and result['ticks']==args.seconds*hz
    assert all(c['acknowledgedInputs']==result['ticks'] for c in result['clients'])
    assert not usage['missedSamples'] and p['ackMs']['count']==result['ticks']*12
    assert result['assertions']['allDeliveredViewsVerified']
    ack = p['wallAckMs'] or dict(p50=0,p95=0,p99=0)
    summary = dict(cpuPct=usage['cpuMicros']/1e4/p['wallSeconds'],
                   rssMiB=usage['sampledMaxResidentBytes']/2**20,
                   cpuUsPerTick=usage['cpuMicros']/result['ticks'],
                   stepP50us=p['stepUs']['p50'],stepP95us=p['stepUs']['p95'],
                   stepP99us=p['stepUs']['p99'],ackP50ms=ack['p50'],
                   ackP95ms=ack['p95'],ackP99ms=ack['p99'],missed=p['overBudgetTicks'])
    print(hz,engine,rep,{k:round(v,3) for k,v in summary.items()},flush=True)
    return result['trajectoryHash'],summary


summary = dict(system=platform.platform(),python=platform.python_version(),
               seconds=args.seconds,repeats=args.repeats,paced=not args.quick,rates={})
for hz in (30,60,128):
    summary['rates'][hz] = dict(activity=prepare(hz),python=[],wasm=[])
for rep in range(args.repeats):
    for hz in (30,60,128):
        rate = summary['rates'][hz]
        for engine in (('python','wasm') if rep%2==0 else ('wasm','python')):
            digest,metrics = measure(hz,engine,rep)
            assert rate.setdefault('trajectory',digest)==digest, (hz,engine,'different player views')
            rate[engine].append(metrics)
        (out/'results.json').write_text(json.dumps(summary,indent=2))
for hz,rate in summary['rates'].items():
    for engine in ('python','wasm'):
        med = {k:statistics.median(r[k] for r in rate[engine]) for k in rate[engine][0]}
        print('median',hz,engine,{k:round(v,3) for k,v in med.items()})
