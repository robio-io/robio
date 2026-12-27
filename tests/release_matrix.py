# SPDX-License-Identifier: MPL-2.0
"""Exercise the standalone CLI from fresh directories, with no real developer identity."""
import argparse
import hashlib
import http.client
import json
import os
from pathlib import Path
import select
import shutil
import ssl
import subprocess
import tempfile
from urllib.parse import urlsplit

PRIMARY = ("fps", "duel", "cards", "slayer", "ctf", "payload", "heroes", "royale")


def verify_host(run, command, folder, game, contract, pool, reopen=False, original=None):
    state = folder / ("pool" if pool else "room")
    private = state / "room.robio-invites.json"
    args = [*command, "--port", "0", "--json"]
    if pool:
        args.append("--pool")
    args.extend(["--state", state, "--worker-rss-mib", "256", "--worker-cpu-pct", "100",
                 "--worker-processes", "1", "--worker-step-ms", "500"])
    def probe(*args):
        encoded = run("invite", private, "--seat", "0", "--code", *args)
        secret = encoded["joinCode"]
        assert secret.startswith("robio1_") and len(secret) <= 960
        assert "roomKey" not in encoded and "adminKey" not in encoded
        report = run("join", "--check", stdin=secret.encode() + b"\n")
        assert report["joinable"] and not report["claimed"] and report["seat"] == 0
        assert report["contractId"] == contract and report["certificateSha256"] == ready["certificateSha256"]
        assert secret not in json.dumps(report)
        return secret

    if reopen:
        previous = json.loads(private.read_bytes())
        archive = folder / (state.name + ".rbb")
        receipt = run("backup", state, "--project", folder / "release", "--out", archive)
        state.rename(folder / (state.name + "-offline"))
        restored = run("restore", archive, "--project", folder / "release",
                       "--backup-id", receipt["backupId"], "--out", state)
        assert restored["replay"] == receipt["replay"] and restored["releaseId"] == receipt["releaseId"]
        assert not private.exists() and not restored["started"]
    proc = subprocess.Popen(args, stdout=subprocess.PIPE)
    try:
        if not select.select([proc.stdout], [], [], 15)[0]:
            raise TimeoutError("host readiness deadline")
        ready = json.loads(proc.stdout.readline())
        assert ready.get("event") == "ready", game
        assert "roomKey" not in ready and "adminKey" not in ready
        info = run("room", "status", private)
        for sample in [ready, info]:
            assert sample["workerGroupUsage"]["processes"] == 1
            assert sample["workerGroupUsage"]["samples"] >= 1
            assert sample["workerLimits"]["stepMs"] == 500
        assert info["lastWorkerLimit"] is None and info["workerRestarts"] == 0
        assert info["connected"] == 0 and len(info["seats"]) == ready["seats"]
        bundle = json.loads(private.read_bytes())
        assert all(x["contractId"] == contract for x in [ready, info, bundle]), game
        assert ready["durableSeats"] and info["durableSeats"]
        assert ready["reopened"] == reopen
        if reopen:
            assert previous["adminKey"] != bundle["adminKey"]
            assert previous["url"] == bundle["url"]
            assert previous["certificateSha256"] == bundle["certificateSha256"]
        if reopen and not pool:
            assert info["seats"][0]["revoked"]
            assert all(link["seat"] != 0 for link in bundle["invites"])
            replacement = run("room", "reissue", private, "--seat", "0")
            assert replacement["roomKey"] != previous["invites"][0]["roomKey"]
            assert run("invite", private, "--seat", "0")["roomKey"] == replacement["roomKey"]
            probe()
        elif pool:
            assert bundle["invites"] == []
            booking = ["match", private, "--players", str(ready["seats"]), "--contract-id", contract]
            if reopen:
                party = run(*booking, "--request-id", original["requestId"], "--out", folder / "recovered")
                assert party["reservation"] == original["reservation"]
                assert party["expiresAt"] == original["expiresAt"]
                assert info["matchRequests"] == 1
            else:
                party = run(*booking, "--out", folder / "party")
            assert party["seats"] == list(range(ready["seats"]))
            assert party["contractId"] == contract and "links" not in party
            repeated = run(*booking, "--request-id", party["requestId"])
            assert repeated["reservation"] == party["reservation"]
            assert len(party["files"]) == ready["seats"]
            code = probe("--reservation", party["reservation"])
            if reopen:
                assert original["localProbeHash"] == hashlib.sha256(code.encode()).digest()
            keys = set()
            serialized = json.dumps(party)
            for index, saved in enumerate(party["files"]):
                path = Path(saved["file"])
                assert saved["contractId"] == contract and saved["seat"] == index
                assert path.stat().st_mode & 0o077 == 0
                doc = json.loads(path.read_bytes())
                assert doc["seat"] == index and doc["certificateSha256"] == ready["certificateSha256"]
                key = bytes(doc["key"]).hex()
                assert len(key) == 32 and key not in keys and key not in serialized
                if reopen:
                    assert path.read_bytes() == Path(original["files"][index]["file"]).read_bytes()
                keys.add(key)
            party["localProbeHash"] = hashlib.sha256(code.encode()).digest()
            if reopen:
                assert run(*party["release"][1:])["released"] == party["seats"]
                assert all(s["available"] for s in run("room", "status", private)["seats"])
        else:
            invite = run("invite", private, "--seat", "0")
            assert invite["contractId"] == contract
            assert invite["client"] == bundle["invites"][0]["client"], game
            assert len(bundle["invites"]) == ready["seats"]
            probe()
            assert run("room", "revoke", private, "--seat", "0")["revoked"]
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.load_verify_locations(cadata=bundle["developmentCertificatePem"])
        target = urlsplit(ready["origin"])
        assert target.hostname == "127.0.0.1" and target.scheme == "https"
        for path in ["/healthz", "/"]:
            conn = http.client.HTTPSConnection(target.hostname, target.port, context=context, timeout=5)
            try:
                conn.connect()
                digest = hashlib.sha256(conn.sock.getpeercert(binary_form=True)).hexdigest()
                assert digest == ready["certificateSha256"]
                conn.request("GET", path)
                response = conn.getresponse()
                assert response.status == 200, (game, path, response.status)
                body = response.read()
                if path == "/":
                    assert contract.encode() in body
                    assert body == (folder / "release/client.html").read_bytes()
            finally:
                conn.close()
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
    assert json.loads(proc.stdout.readline())["event"] == "stopped"
    if pool:
        return party


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--all", action="store_true", help="also check all 100 lab starters")
    opts = parser.parse_args()
    if not __debug__:
        parser.error("assertions must be enabled")
    binary = Path(shutil.which(os.environ.get("ROBIO", "target/release/robio")) or "").resolve()
    if not binary.is_file():
        parser.error("build the release executable or set ROBIO")
    with tempfile.TemporaryDirectory(prefix="robio matrix ") as tmp:
        base = Path(tmp)
        env = dict(os.environ, ROBIO_HOME=str(base / ".robio"))

        def run(*args, stdin=None):
            command = [binary, *args, "--json"]
            result = subprocess.run(command, env=env, cwd=base, input=stdin, capture_output=True, timeout=30)
            data = json.loads(result.stdout)
            assert result.returncode == 0 and data["ok"], (args[0], data.get("message"))
            return data

        games = list(PRIMARY)
        if opts.all:
            games.extend(x["id"] for x in run("lab", "--list")["games"])
            assert len(set(games)) == len(games) == len(PRIMARY) + 100
        signer = run("setup")["developerId"]
        contracts = set()
        checks = 0
        restored_views = 0
        for game in games:
            folder = base / game
            project = folder / "source"
            release = folder / "release"
            contract = run("init", project, "--example", game)["contractId"]
            assert len(contract) == 32 and contract not in contracts, game
            contracts.add(contract)
            assert run("doctor", project)["project"]["contractId"] == contract
            direct = run("test", project)
            wire = run("test", project, "--wire")
            assert direct["viewHash"] == wire["viewHash"], game
            preview = run("publish", project, "--dry-run")
            export = run("publish", project, "--out", release)
            assert not export["uploaded"] and not export["billed"]
            assert export["bytes"] == preview["bytes"]
            assert export["developerId"] == signer
            assert export["scenarioChecks"] == direct["checks"]
            saved = export["checkpointTest"]
            assert saved["tick"] == direct["ticks"] // 2
            assert 1 <= saved["bytes"] <= 1048576
            assert saved["comparedViews"] == (direct["ticks"]-saved["tick"]) * wire["wire"]["participants"]
            restored_views += saved["comparedViews"]
            checks += direct["checks"]
            verified = run(*export["next"][1:-1])
            assert verified["signerPinned"] and verified["releasePinned"]
            assert all(x["contractId"] == contract for x in [direct, wire, preview, export, verified])
            command = [binary, *verified["next"][1:]]
            verify_host(run, command, folder, game, contract, pool=False)
            verify_host(run, command, folder, game, contract, pool=False, reopen=True)
            replay = run("replay", folder / "room/match.rbj", "--project", release)
            assert replay["accessRecords"] == 2 and replay["durableSeats"]
            original = verify_host(run, command, folder, game, contract, pool=True)
            verify_host(run, command, folder, game, contract, pool=True, reopen=True, original=original)
            replay = run("replay", folder / "pool/match.rbj", "--project", release)
            assert replay["partyRecords"] == 2 and replay["matchRequests"] == 1
        print(json.dumps(dict(games=len(games), distinctContracts=len(contracts), privateViewChecks=checks, checkpointViewChecks=restored_views, verifiedTlsHosts=4 * len(games), checkedCodes=4 * len(games), reopenedRooms=2 * len(games), encryptedRestores=2 * len(games), verifiedPools=len(games))))


if __name__ == "__main__":
    main()
