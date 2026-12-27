# SPDX-License-Identifier: MPL-2.0
"""Exercise concurrent duplicate bookings and releases in a local room pool."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
import json
import os
from pathlib import Path
import random
import select
import subprocess
import tempfile

CLI = Path(os.getenv("ROBIO", "target/release/robio")).resolve()


def call(root, *args):
    p = subprocess.run([CLI, *args, "--json"], cwd=root, capture_output=True, timeout=20)
    result = json.loads(p.stdout)
    assert result["ok"] == (p.returncode == 0)
    assert result["ok"] or result.get("code") in ("no_capacity", "reservation_stale"), args[0]
    assert "roomKey" not in result and "adminKey" not in result
    return result


@contextmanager
def host(root, number, durable, reopened):
    file = f"room-{number}.robio-invites.json"
    options = ["--invites", file]
    if durable:
        directory = f"state-{number}"
        file = directory+"/room.robio-invites.json"
        options = ["--state", directory]
    proc = subprocess.Popen([CLI, "host", "game", "--pool", "--teams", "2", "--port", "0",
                             *options, "--json"], cwd=root, stdout=subprocess.PIPE)
    try:
        assert select.select([proc.stdout], [], [], 15)[0], "room startup timed out"
        ready = json.loads(proc.stdout.readline())
        assert ready.get("event") == "ready" and ready["seats"] == 12
        assert ready["reopened"] == reopened and ready["durableSeats"] == durable
        yield file
    finally:
        if proc.poll() is None:
            proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
            raise
        assert proc.returncode == 0


def run(root, opts):
    rng = random.Random(opts.seed)
    contract = call(root, "init", "game", "--example", "heroes")["contractId"]
    with ExitStack() as stack:
        servers = stack.enter_context(ExitStack())

        def launch(reopen):
            servers.close()
            return [servers.enter_context(host(root, i, opts.restart, reopen)) for i in range(opts.rooms)]

        files = launch(False)
        workers = stack.enter_context(ThreadPoolExecutor(max_workers=12))
        parties = seats = refused = attempts = 0

        def book(record):
            key, count = record
            return key, call(root, "match", *files, "--players", str(count),
                             "--contract-id", contract, "--request-id", key)

        def release(result):
            return call(root, *result["release"][1:])

        for n in range(opts.rounds):
            jobs = [(f"round-{n}-party-{i}", rng.randint(1, 6)) for i in range(opts.rooms * 6)]
            queue = jobs * 3
            rng.shuffle(queue)
            outcomes = {}
            for key, decision in workers.map(book, queue):
                assert outcomes.setdefault(key, decision) == decision
            if opts.restart:
                assert files == launch(True)
                for key, decision in workers.map(book, jobs):
                    assert decision == outcomes[key]
                attempts += len(jobs)
            assigned = set()
            accepted = []
            for key, count in jobs:
                result = outcomes[key]
                if not result["ok"]:
                    assert result["code"] == "no_capacity"
                    refused += 1
                    continue
                accepted.append(result)
                assert result["contractId"] == contract and len(result["seats"]) == count
                for seat in result["seats"]:
                    assert seat % 2 == result["team"]
                    position = (result["room"], seat)
                    assert position not in assigned
                    assigned.add(position)
            assert accepted
            for result, response in zip(accepted, workers.map(release, accepted)):
                assert response["released"] == result["seats"] and response["retained"] == []
            if opts.restart:
                assert files == launch(True)
            # Opening capacity must never turn yesterday's outcome into a fresh grant.
            for key, decision in workers.map(book, jobs):
                expected = "reservation_stale" if outcomes[key]["ok"] else "no_capacity"
                assert decision["code"] == expected
            for file in files:
                status = call(root, "room", "status", file)
                assert all(s["available"] and not s["claimed"] for s in status["seats"])
            attempts += len(queue) + len(jobs)
            parties += len(accepted)
            seats += len(assigned)
    if opts.restart:
        for i in range(opts.rooms):
            replay = call(root, "replay", f"state-{i}/match.rbj", "--project", "game")
            assert replay["partyRecords"] >= replay["matchRequests"] > 0
            assert replay["teams"] == 2
    print(json.dumps(dict(hostRestarts=2 * opts.rounds * opts.rooms if opts.restart else 0, rooms=opts.rooms, rounds=opts.rounds, seed=opts.seed,
                          matchCalls=attempts, granted=parties, refused=refused,
                          seatsReleased=seats, allPoolsEmpty=True)))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--restart", action="store_true", help="reopen every pool after booking and after release")
    parser.add_argument("--rooms", type=int, default=4)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--seed", type=int, default=42)
    opts = parser.parse_args()
    if not __debug__ or not 1 <= opts.rooms <= 32 or not 1 <= opts.rounds <= 80:
        parser.error("use assertions, 1..32 rooms and 1..80 rounds")
    with tempfile.TemporaryDirectory(prefix="robio parties ") as tmp:
        run(tmp, opts)
