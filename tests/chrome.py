# SPDX-License-Identifier: MPL-2.0
"""Opt-in integration test with two disposable headless Chromium profiles."""
import argparse
import json
import os
from pathlib import Path
import select
import shutil
import subprocess
import sys
import tempfile
import time

from forward import forward


# Only add this driver to the temporary test copy. Use the generated UI and
# transport for all gameplay. Leave the actual starter and the user's profile alone.
DRIVER = """
<script>
setInterval(() => {
  if (!ready || !roster || roster.online !== 3) return
  if (roster.phase === 0 && !locked) {
    document.querySelectorAll(".roles button")[seat + 1].click()
    document.querySelectorAll(".modes button")[2].click()
    document.querySelector(".lobby-actions button").click()
  }
  if (roster.phase === 1 && mode === 2) {
    for (const code of ["KeyW", "Space", "KeyE"])
      window.dispatchEvent(new KeyboardEvent("keydown", {code}))
  }
}, 100)
</script>
"""


def stop(process):
    if process.poll() is None:
        process.terminate()
    try:
        process.wait(timeout=8)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def play(root, binary, chrome, host_plays, proxy, isolate, drop_in):
    processes = []

    def run(*args, user="dev", live=False, code=None):
        env = dict(os.environ, ROBIO_HOME=str(root / user))
        command = [binary, *args, "--json"]
        if not live:
            result = subprocess.run(command, env=env, cwd=root, stdout=subprocess.PIPE, timeout=30)
            assert result.returncode == 0, args[0]
            return json.loads(result.stdout)
        proc = subprocess.Popen(command, env=env, cwd=root, stdout=subprocess.PIPE,
                                stdin=subprocess.PIPE if code else subprocess.DEVNULL)
        processes.append(proc)
        if code:
            proc.stdin.write(code.encode() + b"\n")
            proc.stdin.close()
        assert select.select([proc.stdout], [], [], 15)[0], "readiness deadline"
        ready = json.loads(proc.stdout.readline())
        assert ready.get("event") == "ready", args[0]
        return proc, ready

    def wait_for_acks(target):
        end = time.monotonic() + 30
        while time.monotonic() < end:
            status = run("room", "status", "state")
            ack = [seat["ack"] for seat in status["seats"][:2]]
            if status["connected"] == 2 and min(ack) >= target:
                return ack
            time.sleep(.25)
        raise AssertionError((status["connected"], status["tick"], ack))

    def host():
        args = release["playNext" if host_plays else "next"]
        assert args[:2] == ["robio", "host"] and args[-1] == "--json"
        route = ["--advertise", proxy.endpoint] if proxy else []
        admission = ["--drop-in","--teams","2","--invite-ttl-secs","12"] if drop_in else ["--roster","members"]
        result = run(*args[1:-1], *route, *admission,
                   "--state", "state", "--rtt-ms", "120", "--jitter-ms", "20",
                   "--loss-pct", "5", "--reorder-pct", "10", live=True, user="p0" if host_plays else "dev")

        assert result[1]["workerIsolation"] == isolate and result[1]["dropIn"] == drop_in
        if proxy:
            proxy.attach(result[1])
        return result

    run("init", "arena", "--example", "heroes", *(["--isolate"] if isolate else []))
    with (root / "arena/client.html").open("a") as page:
        page.write(DRIVER)
    manifest = root / "arena/robio.json"
    data = json.loads(manifest.read_bytes())
    data["checkpoint"]["intervalTicks"] = 30
    data["requireContract"] = True
    manifest.write_text(json.dumps(data))
    release = run("preflight", "arena", "--out", "dist")
    assert release["workerIsolation"] == isolate
    if not drop_in:
        (root / "members").mkdir()
        for i in range(2):
            run("player", "--out", f"members/{i}.pem", user=f"p{i}")

    def launch_client(generation, i, local=None):
        if local is None:
            route = ["--expect-host", proxy.endpoint] if proxy else []
            proc, relay = run("join", *route, live=True, code=invitations[i], user=f"p{i}")
            if proxy:
                assert relay["host"] == proxy.endpoint
        else:
            proc, relay = None, local
        assert relay["contractId"] == start["contractId"] and relay["relayRecovery"]
        assert relay["resuming"] == (generation > 0) and relay["seat"] == i
        # Keep the single-use loopback link out of process arguments.
        page = root / f"start-{generation}-{i}.html"
        page.write_text("<script>location.replace(" + json.dumps(relay["client"]) + ")</script>")
        page.chmod(0o600)
        args = [chrome, "--headless", "--user-data-dir=" + str(root / f"profile-{generation}-{i}"),
                "--disable-background-networking", "--disable-extensions", "--no-first-run",
                "--disable-sync", "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
                "--window-size=1040,900", page.as_uri()]
        browser = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        processes.append(browser)
        return proc, browser

    try:
        server, start = host()
        if host_plays:
            args = start["inviteNext"]
            assert args[:2] == ["robio", "invite"] and args[-1] == "--json"
            guest = run(*args[1:-1])
            assert guest["seat"] == (None if drop_in else 1)
            invitations = [None, guest["joinCode"]]
        elif drop_in:
            invitations = [run("invite","state","--drop-in")["joinCode"]]*2
        else:
            invitations = [run("invite", "state", "--seat", str(i), "--code")["joinCode"] for i in range(2)]
        clients = [launch_client(0, 0, start if host_plays else None), launch_client(0, 1)]
        before = wait_for_acks(95)
        forwarded_players = 1 if host_plays else 2
        route_acks = None
        if proxy:
            record = run("room", "status", "state")
            connections = proxy.connections
            proxy.interrupt(forwarded_players)
            route_acks = wait_for_acks(max(before) + 65)
            recovered = run("room", "status", "state")
            assert proxy.connections == connections + forwarded_players
            assert recovered["journalUsage"]["accessRecords"] == record["journalUsage"]["accessRecords"] + 2*forwarded_players
            assert recovered["tick"] > record["tick"] and server.poll() is None
        stop(server)
        assert server.returncode == 0
        server, resumed = host()
        cache = resumed["journalUsage"]["gameCheckpoint"]
        assert resumed["reopened"] and cache["restoredFromTick"] > 0
        assert start["certificateSha256"] == resumed["certificateSha256"]
        if host_plays:
            assert resumed["client"] != start["client"] and bool(resumed["inviteNext"]) == drop_in
            stop(clients[0][1])
            clients[0] = launch_client(1, 0, resumed)
        after = wait_for_acks(max(route_acks or before) + 95)
        # Lose both browser histories and both relays. In --play mode this
        # also takes down the host, which runs the local player's relay.
        for relay, browser in clients:
            proc = server if relay is None else relay
            proc.kill()
            proc.wait(timeout=8)
            stop(browser)
        if host_plays:
            archive = run("backup", "state", "--project", "dist", "--out", "room.rbb")
            assert archive["replay"]["rosterBound"] != drop_in and archive["releaseId"] == release["releaseId"]
            (root / "state").rename(root / "lost-state")
            recovered = run("restore", "room.rbb", "--project", "dist", "--out", "state",
                            "--key-file", archive["keyFile"], "--backup-id", archive["backupId"], user="recovery")
            assert recovered["replay"] == archive["replay"] and not recovered["started"]
            assert not (root / "state/game.robio-private.bin").exists()
            server, resumed = host()
        if drop_in:
            time.sleep(max(0, start["dropInExpiresAt"]+1-time.time()))
            assert start["dropInExpiresAt"] == resumed["dropInExpiresAt"]
        launch_client(2, 0, resumed if host_plays else None)
        launch_client(2, 1)
        restored = wait_for_acks(max(after) + 95)
        stop(server)
        assert server.returncode == 0
        done = json.loads(server.stdout.readline())
        assert done["rejectedClients"] == 0
        replay = run("replay", "state/match.rbj", "--project", "dist")
        assert replay["journalHash"] == done["journalHash"] and replay["rosterBound"] != drop_in
        assert replay["ticks"] == done["ticks"]
        # Two seats, each with a confirmed join and two confirmed resumes.
        assert replay["accessRecords"] == 12 + (2 * forwarded_players if proxy else 0) + (2 if drop_in else 0)
        assert replay["partyRecords"] == (forwarded_players if drop_in else 0)
        if proxy:
            assert proxy.connections >= 8 * forwarded_players
        print(json.dumps(dict(chromeClients=2, hostPlays=host_plays, dropIn=drop_in, workerIsolation=isolate,
                              forwardedConnections=proxy.connections if proxy else 0, acksAfterRoute=route_acks,
                              accessRecords=replay["accessRecords"], acksBefore=before, acksAfterHost=after, acksAfterRelays=restored,
                              restoredFrom=cache["restoredFromTick"], ticks=replay["ticks"],
                              backupBytes=archive["bytes"] if host_plays else None,
                              replayVerified=True, rejections=done["rejectedClients"])))
    finally:
        for proc in reversed(processes):
            stop(proc)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--drop-in", action="store_true", help="one group code with recovery after expiry")
    parser.add_argument("--isolate", action="store_true", help="require OS isolation of the game worker")
    parser.add_argument("--host-plays", action="store_true", help="run player zero in the host process")
    parser.add_argument("--forward", action="store_true", help="route guest TLS via an IPv6-to-IPv4 loopback TCP forward")
    args = parser.parse_args()
    default = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" if sys.platform == "darwin" else "chromium"
    chrome = shutil.which(os.environ.get("CHROME", default))
    cli = shutil.which(os.environ.get("ROBIO", "target/release/robio"))
    if not chrome or not cli or not __debug__:
        raise SystemExit("Set CHROME and ROBIO to trusted executables and keep Python assertions enabled.")
    with tempfile.TemporaryDirectory(prefix="robio-chrome-") as directory:
        with forward(args.forward) as proxy:
            play(Path(directory), Path(cli).resolve(), Path(chrome).resolve(), args.host_plays, proxy, args.isolate, args.drop_in)
