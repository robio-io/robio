# Export and self-host a game

Start from a trusted project. Local development needs no account, email or credentials. The installed runtime and any dependencies of the game process must be available on the target machine. Use matching runtime versions. A signed export is a portable game directory. It contains no bundled OS, interpreter, database or subscription.

```sh
robio init arena --example payload
robio test arena --wire --json
robio publish arena --dry-run --json
robio setup --json
robio publish arena --out arena-release --json
```

To test the exact package through a real TLS host before keeping it, use `robio preflight arena --out arena-release --json` in place of the final export command. This [release check](validation.md#check-a-release-in-one-command) requires a scenario, checks network delivery and restarts a local host, then verifies its journal and signed file set. A plain `robio preflight arena` uses a disposable signing key and discards the build. Both commands run trusted game code.

1. Inspect the preview's files and sizes. With no destination `publish` always previews. It never uploads, opens checkout, charges a card or provisions servers.
2. Keep the `developerId` from setup in a trusted place. The first export can also create this local Ed25519 identity automatically. To save optional unverified contact information, use `robio setup --email you@example.org` before the first export. The owner-only file `~/.robio/identity.json` contains an unencrypted private key. Protect and back it up separately. Set `ROBIO_HOME` to an absolute owner-only directory for a different identity. No email is sent. The key and email stay out of the release receipt.
3. Export to a new directory. By default Robio includes `robio.json`, `game.py`, `client.html`, `scenario.json`, the [public assets](live.md#serve-browser-assets) listed in the manifest and the starter license when present. Use repeated `--include relative/file` for additional game dependencies. The limit is 512 files and 64 MiB total. Use relative ASCII paths with letters, digits, dots, dashes and underscores. Hidden names, symlinks and common credential files are excluded. Review selected contents yourself. Name and content checks cannot identify every secret.
4. The export runs the staged scenario if included, checks for changed files and signs a receipt with content digests and executable flags. The scenario runs with the same reduced environment as a hosted game. The new directory becomes visible after the checks pass, using an exclusive rename on macOS or Linux. Use a local filesystem with that capability. A hard crash can leave a private temporary directory named .robio-build-* beside the destination. Require a successful exit and verification before use. Copy the entire release directory to a trusted host preserving executable permissions. Keep private journals, TLS keys and invitation files outside it.
5. On the target, compare the signer to the developer ID received independently from the developer. Verify checks integrity without executing the project. Without a pin a replaced package can be signed by someone else. Pin the ID again on startup. To require one exact build, also pass the releaseId from the trusted export. It covers the signer, runtime version and included file metadata and digests. This prevents a different signed build by the same developer from being accepted accidentally. Signatures give no assurance that a program is safe to execute.

```sh
robio verify arena-release --developer "$DEVELOPER_ID" --release-id "$RELEASE_ID" --json
robio host arena-release --developer "$DEVELOPER_ID" --release-id "$RELEASE_ID" --lan --invites room.robio-invites.json
```

To [play on the host](live.md#play-on-the-host) with a generated certificate and browser client, add `--play` and use seat 1 for the first guest. Keep service and player identities separate on dedicated servers.

For a dedicated server, in a separate shell on the host use `robio invite room.robio-invites.json --seat 0` for the first player. Give each player only their own link. Check occupancy with `robio room status room.robio-invites.json`. For a lost ticket see [operate a running host](live.md#operate-a-running-host). For generated LAN certificates, confirm the certificate fingerprint through a separate trusted channel. For normal browser trust, provide a valid certificate and key with the matching DNS name. See [host a room](live.md#host-a-room) for interface selection, TLS and expiry, and the [live protocol](live.md) for recovery.

For coordinated upgrades, keep the prior release with its journals. Upgrade the host and relay first. Send the expected build ID from `robio codec PROJECT --json` as `robio match --contract-id ID` when [placing parties](live.md). Enable `requireContract` after updating all clients. See [game compatibility](layout.md#game-compatibility).

With a generated certificate and a browser page, use `robio invite room.robio-invites.json --seat 0 --code` for a [pasteable invitation](live.md#join-a-lan-match-without-changing-browser-trust-settings). Give each player a separate code. They run `robio join` and paste when prompted. To diagnose connectivity, have the player run `robio join --check` first. It checks access without claiming the seat. For a roster, both commands require the enrolled profile.

For a pool of LAN rooms, `robio match ROOM_FILE --players 3 --out blue-party` writes separate invitation files in one step. Keep these files away from public assets and release directories. Give dispatchers stable request IDs for [retry and release](live.md#retry-a-party-request-or-release-unused-seats). Preserve the original room list and ordering across retries.

## Host behind a TCP forward

A game may listen on one address while players reach another. Use this only with an existing, authorized TCP route to the game machine. Robio does not configure a router, discover a public IP or test remote reachability from the host. For a same-network match without forwarding, use `--lan` alone.

For example, suppose the host has a private LAN address and port 8443 on that machine is reachable at a different IP and port. Replace the documentation address `192.0.2.12:9443` below with the real player-facing endpoint. Forward opaque TCP, preserving TLS all the way to the host.

```sh
# On the host, from a directory with the trusted squad game
robio host squad --lan --port 8443 --advertise 192.0.2.12:9443 --play --state forwarded-room
# In another terminal on the same machine
robio invite forwarded-room --seat 1 --code
```

Give one code privately to its player. Have them confirm the endpoint and certificate fingerprint separately. From the player's network, run the check and paste the code when prompted. Check the host fingerprint and game ID before playing. Run the second command with the same address and paste the same code.

```sh
robio join --expect-host 192.0.2.12:9443 --check
robio join --expect-host 192.0.2.12:9443
```

* Use an exact IP and nonzero port. IPv6 uses brackets, for example `--advertise '[2001:db8::10]:9443'`. Link-local, multicast, unspecified, scoped and IPv4-mapped IPv6 addresses are rejected. An address outside loopback, private IPv4 and IPv6 unique-local space requires `--expect-host` for codes and files. Any mismatch fails before the relay makes a connection. Use the same option for recovery. An IP check alone cannot authenticate the person sending the code.
* `--play` dials the listener directly while verifying the advertised identity. The host player can play without a round trip through the router. Other players need a path to the advertised endpoint. A local player may be unable to reach a router's public IP from inside the same network. Test from the intended network. An upstream NAT or firewall can prevent access.
* For a forward on the same IP or DNS name with only a port change, use `--advertise-port 443` instead of `--advertise IP:PORT`. For a DNS name, supply `--domain play.example.com --cert fullchain.pem --key private.pem --advertise-port 443`. Use HTTPS links with that certificate. Public listener addresses still require a supplied certificate and key. A forward with a generated certificate is intended for trusted playtests using pinned Robio clients. Review [operating boundaries](#operating-boundaries) before any internet exposure.
* The host checks the TLS name, HTTP Host and browser Origin against the advertised endpoint. TCP proxies can make clients appear to share a source IP and therefore share admission and download limits. Do not send proxy headers or terminate TLS upstream. Keep the operator socket private.
* `--json` and `room status` report `listenAddress`, player-facing `url`, `forwarded` (a different literal address or port) and `expectedHost` when required for the relay. A forwarded configuration does not imply a working route. Keep the same bind, port and advertised endpoint across restarts and restores. A changed endpoint requires a new room.

## Play another match in the same room

When you want everyone to start over together, use a room launched with `robio host --state`. Run these on the host while it is still running.

```sh
robio room status squad-room --json
robio room rematch squad-room --match 2 --json
```

The first match is number 1. Read `matchNumber` and use the `rematchNext` argument array in status for the next match. Save that exact command before sending it. A successful change returns `started: true`. Repeating a request for the current match returns `started: false`. A skipped or stale number fails. After a lost reply, check status and retry the **same** target. The control socket accepts requests only from the local operator. Guests cannot request a reset through the game socket.

* **Check completion.** With [finishWhen](layout.md#finish-a-match), status shows `matchFinished: true` when all views report the end. The game worker has stopped. The room still accepts authorized connections and access changes. A fresh guest gets that seat’s final view. Pause drop-in admission if this would reveal private results. Use `rematchNext` to start again. Without the rule `matchFinished` stays false even if the game displays a winner.
* **Choose the right moment.** This immediately ends the current game, including incomplete turns. Robio treats game views as opaque and cannot infer a winner. Use game-specific rules for automatic rounds, voting or carrying over a score. Heroes also has a built-in lobby rematch.
* **Keep the same people.** Claims, unused invitations, parties, rosters, admission pauses, revocations, tickets and expiry times survive. An expired group link still works for its returning profiles. It cannot admit new guests. Use a fresh room for a fresh audience. Nothing extends a deadline or frees a claimed seat.
* **Keep the page open.** Current generated clients switch over their existing connection. Older transport versions reconnect using the original ticket. A client that fails to confirm the switch within eight seconds disconnects and can resume. If a second switch overtakes a pending switch the client reconnects. Keep relay processes and profiles available.
* **Keep the game deterministic.** A temporary second worker starts under the same restrictions. Its tick-zero private views must match the original baseline before the server commits anything. A changed signed release or changed checkpoint dependencies stop the operation. Allow resources for the two workers briefly. The new worker starts at tick zero with empty input and no online players. Each seat receives its own current Full after it confirms or rejoins.
* **Retain the journal.** A durable room supports up to 255 matches in one journal. The 256 MiB and one million simulation step limits span the whole room. Check `journalUsage` before starting another match. One change adds a 94-byte authenticated record. Full replay reruns each game in order. Private recovery may skip older matches covered by a verified checkpoint. A new host or replay tool must understand rematch records. Save the matching release and an encrypted backup before upgrading.

In status, `tick` and player acknowledgements count within the current match. `totalTicks` counts committed non-initial gameplay steps across matches. After restart, inspect `restoredTick` and `matchNumber`. In shutdown, replay and backup replay reports, `ticks` is cumulative and `matchTick` is local to the latest match. For a client protocol implementation see [switching matches](live.md#switch-matches-on-an-open-socket).

## Reopen the same room after a host restart

For a deterministic game with guest seats, a fixed roster or a party pool, use `--state` from the first launch. This example runs on loopback. Add `--lan` on every launch for a reachable private interface.

```sh
robio init squad --example heroes
robio host squad --state squad-room --port 0 --json
```

In another terminal, check the room and export a single invitation.

```sh
robio room status squad-room --json
robio invite squad-room --seat 0 --out blue.robio-seat.json
robio join blue.robio-seat.json
```

Open the printed browser link. Keep the player tab and relay open. Stop just the host, then repeat `robio host squad --state squad-room --port 0 --json`. Look for `reopened: true` and `restoredTick`. The original port, certificate, claims, current tickets, revoked seats and game acknowledgements survive. The browser reconnects and receives a fresh private baseline. The last few inputs may be uncommitted. If the browser or relay also quit, [repeat the join with the original invitation and profile](live.md#recover-a-player-after-closing-the-browser-or-relay). If you lose the client credentials, verify ownership and use `room reissue`. The new occupant inherits that actor's private game state.

* Start with a new directory under an existing trusted parent, outside the release. Use private local storage with file locking and atomic rename. Choose a different directory for each new match. A missing directory creates a new identity, so check that the intended volume is mounted before unattended restarts.
* Keep the same release, game dependencies, roster assignments, bind address and port. With `--port 0` the original port must be available. Reapply network and worker options each time. For an external TLS identity supply the most recently approved leaf and its key. See [certificate renewal](#renew-a-tls-certificate) if they have changed.
* Keep the whole directory private. It contains plaintext signing material for room access, the generated TLS key, a checkpoint, an operator file and a sensitive match log. Stop the host for a consistent backup. Keep an accurate system clock. Restoring an old backup of **all** files can restore obsolete credentials. If you cannot establish freshness or suspect exposure, use a fresh room and distribute new credentials.
* New operator credentials replace the old file on startup. Use `room status` and `invite` for live decisions. Original invitation and pending attempt deadlines continue during downtime. Changing `--invite-ttl-secs` on reopen affects future reissues. Traffic counters start over.
* `--state` owns its operator file and journal. It excludes `--invites`, `--journal` and `--resume-from`. Use the directory name wherever an operator command accepts its private file. The [journal limits and recovery rules](live.md#durable-host-seats) apply. Use plain `--journal` when a new set of credentials on each process restart is desirable.

## Back up and restore a room

Use this for a stopped deterministic host created with `--state`. Both commands run the **trusted** project under the selected worker policy to verify game history from the beginning. Allow time for full replay and space for both copies. Use the same game and dependencies. For a signed game, verify the trusted developer and release IDs first and pass the signed directory as `--project` on both commands.

1. Stop the host. Save to a new file under an existing private parent outside the room and release. Keep the original room offline while switching copies.

```sh
robio backup squad-room --project squad --out squad-01.rbb --json
```

2. Keep the **latest** `backupId` in a separate trusted record. Copy the file at `keyFile` to secure storage separate from the archive. The default is `$ROBIO_HOME/backup-key.robio-private.bin` under `~/.robio` unless configured. Backup creates it once and reuses it. This file contains a raw 256-bit secret with a version prefix. Losing the key prevents recovery. Exposing it puts all archives made with that key at risk. To use a previously saved key, supply `--key-file PATH` on either command. Use owner-only, single-link regular files (mode 0600) for keys and archives.
3. Set `BACKUP_ID` from your trusted record. An older valid archive and its older ID can revive revoked access or lose gameplay. If there were subsequent access changes or you cannot establish freshness, create a fresh room and reissue access. Never run both copies of an identity.

```sh
robio restore squad-01.rbb --project squad --backup-id "$BACKUP_ID" --out squad-recovered --json
```

4. Check the replay summary against your receipt. Restore writes a new private directory without starting a server. For the loopback example above, run the following command and check for `reopened: true`.

```sh
robio host squad --state squad-recovered --port 0 --json
```

Reuse the original bind address, saved port, advertised endpoint (reported as `authority`), release pins, worker and network flags. Reapply `--pool` and any team settings or supply the original `--roster` directory. Keep any externally supplied certificate, key and domain separately and supply them again. Changing the endpoint requires a new room. Players need their original profiles and invitations. Deadlines continue while offline.

The archive contains exactly the host identity (including any generated TLS key), private access checkpoint and match journal. It omits game files, the optional game cache, player profiles and operator credentials. Startup issues new operator credentials. The format uses AES-256-GCM on blocks up to 64 KiB with random nonces, authenticating the header, stream and block position. The header exposes component lengths and the release ID for signed games. The backup ID is the BLAKE3 digest of the archive. Restore checks the ID and authentication before executing game code. It checks the exact signed release when the backup used one. For a development project, independently check the code before execution.

Neither command overwrites an existing destination. Interrupted operations can leave owner-only `.robio-build-*` staging directories containing sensitive plaintext. Protect them like live state. Use only successfully installed outputs. See [durable recovery](live.md#durable-host-seats) for handling a torn journal.

## Recover long matches

All 107 newly generated CLI starters use [game checkpoints](live.md#game-checkpoints) automatically with `host --state`. For example, start a fresh Heroes room and play for more than 30 seconds. Check the operator status in a separate terminal.

```sh
robio host squad --example heroes --state squad-room --port 0
# In another terminal
robio room status squad-room --json
# After stopping the host, reopen the same game
robio host squad --state squad-room --port 0 --json
```

Inspect `journalUsage.gameCheckpoint` at startup, in status and at shutdown. A null value means the room is using ordinary journaling without game checkpoints. `savedTick` is the most recent usable image known to the host. `restoredFromTick` identifies the image loaded during the latest recovery. `replayedSteps` counts the game exchanges replayed after loading, including tick zero when replaying from scratch. `journalUsage.lastReplayUs` times journal processing and game replay, excluding listener setup. `lastSaveUs` covers capturing the blob and attempting to install it, excluding the intervening game step. Monitor `writeFailures` and `rejectedAtRestore` if recovery takes longer than expected.

The server saves state just before the next interval boundary. At interval 900 it captures tick 899 and installs the cache only after tick 900 commits. This leaves at least one step to reproduce and check on reload. The host authenticates the cache with a room key, checks the command and declared file digests, scans the original journal bytes and verifies their prefix against the cache. It reconstructs all input acknowledgements, seat access and party history independently. It reruns the remaining steps and checks their private view digests. The scan still scales with journal size. This optimization leaves the journal and its original limits intact.

* `game.robio-private.bin` is a replaceable, owner-only cache. It can contain every player's secrets in plaintext. Exclude it from public assets, release files and diagnostics. Missing, damaged, wrong-room or incompatible cache files fall back to full replay. If a write fails, the committed journal remains authoritative and the host retries at the next interval.
* An authenticated image with a conflicting journal prefix, invalid load reply or divergent replay stops recovery. Keep a private copy of the room and the original software. Run `robio replay squad-room/match.rbj --project squad --json` with the host stopped to verify the whole match. After verifying the source and backups, move only the optional game cache out of the stopped room to request full replay.
* Preserve `access.robio-private.json`. The access checkpoint protects permission changes from rollback. Never remove it or replace it with an older copy to make recovery succeed. A game checkpoint offers no protection against restoring an entire stale directory.

## Renew a TLS certificate

Use this procedure for a running room started with `--state`, `--cert` and `--key`. Generated certificates are pinned by the LAN relay and cannot be replaced this way. Robio does not obtain certificates or monitor the files for changes.

1. On the host, run `robio room status web-room --json`. Confirm `tlsReloadable` and record `certificateSha256`. The earliest expiry in the supplied chain is `certificateExpiresAt`, in Unix seconds.
2. Have your certificate manager install the new leaf and intermediate certificates in PEM format at the original certificate path, leaf first. Install the matching key as an owner-only regular file at the original key path. Use private staging and atomic replacements. Keep the endpoint and client roster unchanged.
3. After both files are in place, run `robio room reload-tls web-room --json` on the host. This can be a renewal hook. Check `previousSha256`, `certificateSha256` and `certificateExpiresAt`. The command never accepts replacement paths or private key bytes. A repeated reload with the same leaf refreshes the chain and returns `tlsRenewed: false` without another journal record.
4. Verify a fresh connection from a player device. Existing sockets continue using their established sessions. New handshakes use the replacement configuration. Browser links, room secrets, admission deadlines, game state and player tickets stay unchanged. Distribute the new fingerprint separately to native clients that pin the server certificate. Prepare those clients before switching.

The host checks the advertised name, current dates, key pairing and server usage, and validates the supplied chain order and issuer signatures. Supply at most 16 certificates and omit the trust root. Each client still needs a trusted issuer and a complete usable chain. If validation fails, correct the files and retry. The prior configuration stays active. For an interrupted command, inspect status before retrying. The journal records a changed leaf before new connections can use it. After an operator file write error, retry the command with the same files to refresh the file. Keep a recent backup and use a Robio version that understands renewal records when reopening it.

**If the server was offline during renewal**, restart with the original host command and updated certificate files. An unexpected leaf change stops startup and reports the previous SHA-256. Verify that fingerprint against a trusted earlier status or the backup's `replay.certificateSha256`. Verify the new certificate independently. Authorize that single transition by adding `--renew-tls-from PREVIOUS_SHA256` to the host command. Remove the flag on subsequent launches. Changing the advertised endpoint still requires a new room. Never edit the private room identity or journal.

## Host a trusted group

For one shared invitation use [drop-in play](live.md#drop-in-play). Keep the original `--drop-in` and team settings when restarting a restored room. The code and deadline stay the same. Check `dropInPaused` and `dropInExpiresAt` in the host readiness event. Use a new state directory for a new code. A code can fill every open seat. For identity checks use [a roster](#require-a-player-key-for-each-seat).

For a [direct group link](live.md#join-in-a-browser) add `--cert fullchain.pem --key server.key` and the correct `--domain` for a DNS endpoint. Omit `--play`. Check that the browser trusts the certificate and that the advertised origin serves only this game. Run `robio invite ROOM --drop-in` on the host for a single HTTPS link. Give the host player the same link. Use [certificate renewal](#renew-a-tls-certificate) to preserve the group link across certificate changes. For a LAN without a browser-trusted identity use the generated certificate and guest CLI.

## Recover a party pool

For on-demand team placement, choose a new state directory. The Heroes example assigns teams by even and odd seat numbers. For games without teams, omit `--teams 2`.

```sh
robio host squad --pool --teams 2 --state pool-a --port 0
# In a separate terminal
robio match pool-a --players 3 --request-id blue-01 --out blue-party --json
robio room status pool-a --json
```

Send each player only their own file. Relaunch the host with the same command after a restart. A pooled room requires the original team count. Its operator credentials rotate, and invitations keep their original deadlines. A player who already joined needs their current ticket. Keep a running relay and its player tab open through a host restart.

If a dispatcher lost the result, check whether `blue-party` exists. The following lookup uses the original request ID, reports the same reservation when still valid and writes no files.

```sh
robio match pool-a --players 3 --request-id blue-01 --json
```

For multiple rooms, put each on its own port with a separate `--state` directory. Pass all directories in the same order on every retry. Never clone a room directory to add capacity. Preserve the original room identities and use a new ID for a new decision. See [retry and release](live.md#retry-a-party-request-or-release-unused-seats) for expiry, cancellation and capacity limits.

## Require a player key for each seat

Use plain invitations for guests. For a closed match, add a roster. This lets a host check that the player has the private key corresponding to an enrolled certificate even if someone copies the invitation. The host still decides which person or account to assign to each seat.

On **each player's computer**, create or reuse a local player key. Use a new output filename for each export.

```sh
robio player --out my-player.pem --json
```

Send only the public PEM to the host. Confirm the printed `playerId` with the host through a separate trusted channel. The ID is the lowercase SHA-256 fingerprint of the DER certificate. It can link a player across games. Use separate owner-only absolute `ROBIO_HOME` directories for unrelated identities. Protect and privately back up `~/.robio/player-identity.json`, which contains an unencrypted private key. It is separate from the developer signing key. Anyone with a copy can impersonate that player if they also obtain the seat credentials.

On **the host**, save the two public files as `alice.pem` and `bob.pem`. Verify the IDs before assigning seats. Inspection reads only the public file. This example uses the two-seat card game.

```sh
robio player --inspect alice.pem --json
robio player --inspect bob.pem --json
mkdir members
cp alice.pem members/0.pem
cp bob.pem members/1.pem
robio host table --example cards --lan --roster members --invites match.robio-invites.json --journal game.rbj
```

From another shell in the same directory, create one file per player. Send each file privately to its owner and confirm the server fingerprint independently. Keep the full operator file private.

```sh
robio invite match.robio-invites.json --seat 0 --out alice.robio-seat.json
robio invite match.robio-invites.json --seat 1 --out bob.robio-seat.json
```

On **Alice's computer**, with the same player profile as before, run the following and open the printed local link. Bob uses his own file. Keep the relay running. The browser uses a local credential. The relay presents the player certificate to the LAN host without giving the private key to the page.

```sh
chmod 600 alice.robio-seat.json
robio join alice.robio-seat.json
```

* The host loads the roster once at startup. Only numbered seats with a certificate can join. Each PEM must contain one public certificate. Duplicate certificates, invalid seat numbers and symlinks fail before the game launches. Empty seats still exist in the game. Choose rules that handle absent players. Dynamic `--pool` allocation and fixed rosters are mutually exclusive.
* Mutual TLS applies to all paths including health checks. Native clients present the enrolled certificate and prove key possession during TLS, then send the normal binary Join with the matching invitation and any required resume ticket. For a supplied server certificate use a native client configured for mutual TLS. The browser relay requires a generated LAN certificate. No direct browser link is issued for enrolled seats.
* To replace a lost invitation use `robio room reissue match.robio-invites.json --seat 0` privately, then export a fresh seat file with `robio invite`. This rotates access for the same player. It cannot replace their private key.
* To restore this match after stopping the host, run `robio host table --lan --roster members --resume-from game.rbj --invites restored.robio-invites.json`. The original seat assignments must match. Issue new invitations only to approved players. With this plain journal, revocations apply to the running room. To keep them after a restart, use `--state` from the beginning. A lost player key requires restoring its private backup or starting a new match. Replay can check the game offline without any player credentials. Protect the journal against tampering and disclosure.

## Isolate the game worker

For a first trial in an empty directory, run

```sh
robio init squad --example heroes --isolate
robio preflight squad --json
robio host squad --play --state squad-room --port 0
```

`--isolate` saves `"isolate": true` when generating a project. Set that field in an existing manifest before signing to require it on every worker launch. An operator can also pass `--isolate` even when a project sets the field to false. This override is for the current invocation, including child hosts and replacement workers. It leaves an existing project and signature untouched. Repeat it on later commands, including replay, backup, restore and restart. The setting is independent of client compatibility. Switching isolation mode invalidates the game checkpoint and requires full replay.

Use `robio doctor --json` to look for the platform launcher at `worker.isolation.launcher`. Discovery and manifest checks do not test OS permissions. Run `robio preflight squad --isolate --json` on each target system and check for success and `workerIsolation: true`. If the launcher is missing, a policy cannot be applied or the game cannot start, a required isolated launch fails. Robio never retries it with reduced restrictions.

### Which files can the worker use?

Every launch gets a new private working directory. Robio stages the local executable, or a relative script in the first argument after a system interpreter, plus `checkpoint.files` and `workerFiles`. For an interpreter with flags before the script, list the script explicitly. Use relative paths in the game. An example manifest fragment for a game without checkpoints is

```json
{
  "command": ["python3", "game.py"],
  "isolate": true,
  "workerFiles": ["maps/arena.txt"]
}
```

For checkpoints include every worker dependency in `checkpoint.files` as well. Use up to 128 additional files with the same relative path and credential checks as exports and at most 64 MiB total staged data. Avoid linked files. Use `--include maps/arena.txt` for preflight and export. Declaring a worker file never publishes it as a browser asset. The runtime removes the worker directory on normal exit. A hard crash may leave a private `.robio-build-*` under the system temporary directory.

The game keeps its bidirectional protocol socket on descriptor 0. Both output streams go to the null device. Robio starts the launcher with a fixed environment using system PATH, C locale, UTC and Python bytecode writes disabled. Do not rely on a login shell, home directory, network services or writable game data. The host retains sockets, keys, room files and logs. For a startup error inspect the command, runtime and dependency list and run the [restriction tests](validation.md#test-worker-isolation).

### Platform limits

* **macOS** uses the deprecated `/usr/bin/sandbox-exec` utility (see `man sandbox-exec`). It applies a default-deny profile with allowances for the staged game, system libraries, selected runtime directories, file metadata and system queries. The profile supports a native project executable and common system, Python.org and Apple Silicon Homebrew installations. It can fail under an outer sandbox or after an OS update.
* **Linux** requires [Bubblewrap](https://github.com/containers/bubblewrap) at `/usr/bin/bwrap` with [user namespace controls](https://manpages.debian.org/trixie/bubblewrap/bwrap.1.en.html) including `--disable-userns`. The kernel and local policy must permit unprivileged user namespaces. The launcher uses separate process, network, IPC, user and UTS namespaces, drops capabilities and exposes the read-only game, interpreter, runtime libraries and selected devices. Use a local binary or an interpreter under `/usr/bin`, `/bin` or `/usr/local/bin`. The new session prevents accurate process group accounting. Robio rejects sampled worker group budgets and reports unavailable worker usage. A required RSS benchmark ceiling fails without a sample. Set hard limits on the whole service using the operating system. Step deadlines still apply.

On Ubuntu 24.04, [AppArmor's user namespace restrictions](https://documentation.ubuntu.com/release-notes/24.04/#unprivileged-user-namespace-restrictions) can prevent Bubblewrap from configuring its private loopback interface. From a trusted source checkout, run `cargo test --locked --bin robio linux_isolated_python -- --ignored --nocapture` to see launcher errors independently of game code. If the launcher reports `Failed RTM_NEWADDR`, ask the administrator to review the Bubblewrap application profile. The CI runner loads a launcher-specific profile for this test. Robio never changes machine policy. Keep network isolation enabled and rerun `robio preflight --isolate` after preparing the host.

Keep the game, project parent, runtime, system libraries and client code trusted. These controls limit accidental access by game code. They do not isolate public browser scripts, prevent resource exhaustion, hide all system information or provide a boundary for running hostile tenant code. Use dedicated low-privilege accounts and OS-level resource limits. Review each game and its private views before inviting players.

## Worker limits and cleanup

A hosted game starts in its own process group. Robio keeps its listener, player connections and journal outside that group. A normal stop, failed initialization or journal recovery terminates the project process group, including helpers that stayed in it. Replacements use the same worker limits. An unexpected exit of the Robio process itself, a helper that changes process groups, or a process with different privileges can leave work running. For unattended deployments supervise the whole service with the operating system.

For `host`, journaled rooms, journal replay and the scenario run by `publish`, Robio applies the following defaults before executing the game.

| Setting | Default | Host override |
| --- | --- | --- |
| File descriptors per process | 1,024 | `--worker-fds` from 32 to 65,536 |
| Size of each regular file the game can grow | 64 MiB | `--worker-file-mib` from 1 to 4,096 |
| Core file size | 0 | Fixed |
| Newly created worker files | Mask group and other permissions | Fixed initial mask |

Robio keeps a lower inherited OS limit and applies each ceiling as a soft and hard limit. The reported `workerLimits` are the requested ceilings. A host override applies to that launch and its in-process recovery. Repeat it on the next start if needed. Keep project scenarios and replay compatible with the defaults. A restricted launch needs access to `/dev/fd` or `/proc/self/fd` to prevent extra inherited descriptors from reaching the game. Descriptor 0 is the game socket, stdout is discarded and stderr carries game diagnostics unless isolated. Without isolation, plain local development, `test` and `load` use the development environment.

Use `robio room status match.robio-invites.json --json` to inspect `workerUsage.residentBytes` and `workerUsage.cpuMicros`. CPU time includes the current game's startup and resets on worker replacement. Check `workerRestarts` when comparing samples. A missing OS sample is reported as null. These numbers cover the main game process only. Budget separately for Robio, child processes, external services and network buffers.

### Supervise a room under load

For a supervisor such as Kubernetes, `robio host --termination-log PATH` accepts a dedicated existing empty regular file. On a host error it writes only `host_failed` and the optional structured worker limit. Use a fresh file on every launch. A forced kill may leave the file empty. Normal stdout and stderr can still contain private material.

The game has five seconds to produce its first complete set of views. `--worker-step-ms` can lower the deadline for each subsequent exchange to 1–5,000 ms. It covers writing the request and reading and checking all private views. It also applies to historical steps during host recovery. It excludes journal sync and client delivery.

To try additional limits on a generated Heroes project, use a fresh state directory or reopen the same room with the same settings.

```sh
robio host squad --state guarded --port 0 --worker-step-ms 500 --worker-rss-mib 256 --worker-cpu-pct 100 --worker-processes 1
# In another terminal
robio room status guarded --json
```

Choose these optional budgets using your own measurements. A single-process limit can reject engines that require helpers. Use `robio doctor --json` to inspect defaults and platform support. Set no group budgets to avoid the extra monitoring thread entirely.

| Option | Range | What the host checks |
| --- | --- | --- |
| `--worker-rss-mib` | 1–1,048,576 | Sum of current resident memory for the game and visible members of its process group. Shared pages can count more than once. |
| `--worker-cpu-pct` | 1–65,536 | Sustained CPU time for sampled group members. 100 is one core. 200 is two. |
| `--worker-processes` | 1–1,024 | Number of processes in the group, including the leader. Threads are counted through their CPU use. |

Setting any group budget starts one monitor per host. It samples at startup and roughly every 100 ms, including when the room is empty or the game is blocked. It checks up to 1,024 processes. Linux requires a visible `/proc` and scans process IDs for group membership. macOS queries the group directly. A missing leader, inaccessible group accounting or an oversized group can stop the worker.

CPU accounting adds observed CPU time since the last sample and subtracts the configured fraction of elapsed wall time. The excess cannot fall below zero. A breach occurs when the excess exceeds one second of the configured CPU allowance or 250 ms of CPU time, whichever is greater. At 50%, a single busy core can run for about a second before exceeding the budget. The monitor ends the offending worker group. It does not gradually slow the game down.

* `workerGroupUsage` reports sampled CPU microseconds, excess CPU time, sample count, current and peak resident bytes, and current and peak process count. With no sampled limits this field is null. The separate `workerUsage` numbers cover the leader. Both reset on replacement.
* When recovery succeeds, `lastWorkerLimit` reports `reason`, `observed` and `limit`. An unrecovered failure includes `workerLimit` in its JSON error. Memory values are bytes. Excess CPU uses microseconds. Game step timing uses milliseconds. `worker_accounting_unavailable` uses zeros because there was no usable observation.
* An initialization failure prevents admission. After startup, a journaled room can replace the worker once per minute, restore committed state, and retry the interrupted step under the same limits. A second failure during recovery or within the cooldown stops the room. A room without a journal stops on the first failure. Inspect the game and its budget before restarting.

Sampling can miss very short processes, spikes and CPU spent between the final sample and a process exit. A helper can leave the group. Memory allocation can outrun detection. Use OS-level controls for hard isolation, especially for untrusted code.

These limits reduce the impact of accidents in trusted code. The game can still read files accessible to the service user, create many files, use CPU and memory, start processes and open network connections. Set aggregate disk, process, CPU and memory budgets outside Robio. Never run unreviewed game code under a developer account.

## Operating boundaries

Run one room per process on its own port under a dedicated low-privilege user. By default the authoritative command runs with that user's permissions. Use an isolated environment, a trusted PATH and runtime, read-only game files and separate writable state. Keep credentials in private regular files. Robio refuses final symlinks for operator bundles, seat files, local keys, and supplied TLS private keys. Restrict inbound traffic and outbound access as appropriate. Keep private game diagnostics off shared logs. The built-in HTTP service serves the page, explicitly listed public assets and a health check. Review the public list separately from private release dependencies. Large client downloads need a separate delivery arrangement.

For an internet-facing service, provision network reachability, DNS, trusted TLS, upstream abuse protection, monitoring, backups, resource isolation, operator access and replacement capacity. Robio does not open router ports, provide NAT traversal, authenticate player accounts, guarantee cheat prevention or manage a cluster. A reachable IP alone does not solve these deployment tasks.

## Run a private room under systemd

This example runs a trusted signed game on loopback. Start with a dedicated system account and group named `robio` with no login shell. Install the CLI at `/usr/local/bin/robio`, put the immutable export in `/opt/robio/game`, and set `DEVELOPER_ID` and `RELEASE_ID` in a root-owned `/etc/robio/room.env` from the reviewed receipt. Keep the binary, release and unit read-only to the account. Verify the release and test Bubblewrap as that user before rollout. Check [Linux isolation requirements](#platform-limits). The example limits are starting values for a small room.

Save this unit as `/etc/systemd/system/robio-room.service`.

```ini
[Unit]
Description=Robio private room
After=network.target
RequiresMountsFor=/var/lib/robio /opt/robio/game
StartLimitIntervalSec=300
StartLimitBurst=3

[Service]
User=robio
Group=robio
StateDirectory=robio
StateDirectoryMode=0700
RuntimeDirectory=robio
RuntimeDirectoryMode=0700
WorkingDirectory=/var/lib/robio
Environment=ROBIO_HOME=/var/lib/robio/profile TMPDIR=/run/robio PATH=/usr/local/bin:/usr/bin:/bin
EnvironmentFile=/etc/robio/room.env
UMask=0077
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
MemoryMax=512M
CPUQuota=150%
TasksMax=64
LimitNOFILE=1024
LimitCORE=0
ExecStart=/usr/local/bin/robio host /opt/robio/game --developer ${DEVELOPER_ID} --release-id ${RELEASE_ID} --state /var/lib/robio/room --port 8443 --isolate --worker-step-ms 500 --json
StandardOutput=null
StandardError=null
KillMode=mixed
KillSignal=SIGTERM
TimeoutStopSec=60
Restart=on-failure
RestartSec=10

[Install]
WantedBy=multi-user.target
```

Run `systemd-analyze verify /etc/systemd/system/robio-room.service`, reload the manager and start the service. Check `systemctl status robio-room`. The dedicated runtime directory makes the operator socket accessible outside the service's private temporary directory. Check the intended room volume before the first start. Once initialized, add `ExecStartPre=/usr/bin/test -f /var/lib/robio/room/match.rbj` under Service and reload the unit so missing state stops startup. Configure an explicit interface and firewall separately for LAN play. Allow the main process to stop the worker before the service manager cleans up remaining processes. Test that shutdown completes before the timeout.

### Monitor and rotate backups

Run operator commands locally as the service user with the same ROBIO_HOME and trusted PATH. Use a separate monitor process. The unit suppresses raw CLI and worker output because it can contain private data. Install the source distribution's `scripts/room_health.py` read-only under `/opt/robio`. Send only its fixed alert codes to shared monitoring and alert separately when the service or monitor stops.

```sh
python3 /opt/robio/room_health.py /var/lib/robio/room --watch
```

A single poll exits nonzero on an alert. Watch mode samples every 30 seconds. It flags new late loops or discarded time, worker restarts, three or more new authenticated resumes on one seat between polls, less than 1 GiB free, or 10% or less journal bytes or ticks remaining. The first sample reports cumulative late loops and worker restarts. The per-seat `resumes` counter excludes probes and repeated Welcomes. Host restart resets counters. Investigate network instability before revoking access. Inspect private status locally for timing and worker limits. Check volume quotas separately. If replay fails or differs, keep the room stopped and investigate the exact release and last good backup.

Schedule a maintenance window after each match or daily. Stop the unit and confirm it is inactive. As the service user with a private backup directory outside the room, run

```sh
umask 077
cd /var/lib/robio
export ROBIO_HOME=/var/lib/robio/profile
stamp=$(date -u +%Y%m%dT%H%M%SZ)
robio backup room --project /opt/robio/game --out "backups/$stamp.rbb" --isolate --json > "backups/$stamp.json" &&
  python3 /opt/robio/room_health.py room --replay /opt/robio/game --receipt "backups/$stamp.json" --isolate
```

Confirm success before restart. Store the latest trusted receipt separately, replicate the encrypted archive off-host, and escrow the key separately from both. Restore into an unused directory on an isolated recovery machine, compare replay with the trusted receipt and check seat assignments before cutover. Keep seven verified daily copies and four weekly copies as an example rotation. Prune only after a new restore test succeeds. On failure preserve the prior generation and inspect storage and permissions. Follow [backup freshness rules](#back-up-and-restore-a-room) even when rolling back. Never reconnect two copies of the room. For upgrades keep the prior CLI and pinned export. Test the new reader on a stopped copy before accepting writes. Roll back to the previous reader only if it can verify the latest journal. Otherwise preserve the journal for migration and use a fresh room with new credentials.

## HTTPS reverse proxies

Keep the default strict Host check when your proxy preserves the complete authority. If a trusted TLS proxy strips port 8443 from the expected host, set `ROBIO_EDGE_ORIGIN=1` on the room process to accept the exact DNS name on `/play` and `/healthz`. Keep the original browser Origin intact. The runtime ignores forwarded headers when checking browser origins and client addresses.
