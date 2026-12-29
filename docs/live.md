# Live project protocols v1 and v2

Use `robio init arena --example duel`, `robio init table --example cards` or `robio init island --example royale`. Run `robio check arena`, `robio test arena` and `robio dev arena --json`. Replace the generated rules and client independently. Use any language that supports binary streams and WebSockets. The duel simulator has its own [private test protocol](protocol.md).

## Project

`robio.json` follows [this schema](robio.schema.json). The manifest is limited to 16 KiB. The optional [binary layout](layout.md) defines typed fields and limits enforced before input and view delivery.

```json
{"protocol":2,"command":["python3","game.py"],"tickHz":30,"seats":2}
```

- Choose v2 for fixed-step games that use timing and rewind. V1 remains supported for existing projects and event-driven games. Generate a new duel directory to try v2. Changing only the manifest would leave the old client and game wire formats incompatible.
- `check` validates the fields and resolves the executable. It checks the Python starter script path without launching it.
- By default `test` and `dev` run the command directly in the project directory with your local permissions. Only open trusted projects. The engine runs as a separate process. Stdout is discarded. Use stderr for diagnostics. Optional [worker isolation](self-host.md#isolate-the-game-worker) runs in a separate private directory with stderr discarded.
- Set `tickHz` to 1–128 for a fixed step while participants are connected. In v1, zero advances the game only on input, useful for cards, boards and simultaneous orders. Seat IDs run from zero to `seats - 1`. The manifest accepts 1–128 seats. Budget CPU, bandwidth and memory for your game before choosing a room size.
- `dev` emits one JSON line on readiness with `url`, `roomKey`, optional `client` HTTP URL, seat count and tick rate. Treat the URL fragment and room key as secrets. Use separate new tabs with the full URL. Reload in the same tab to resume. See [local player recovery](#reopen-a-local-player) for closed tabs. Ctrl-C stops the game and reports ticks, late loops and maximum commit time in microseconds.
- The CLI exits 2 for invalid flags, 1 for a failed operation and 0 on success. JSON error codes include `invalid_arguments`, `init_failed`, `invalid_project`, `runtime_failed`, `scenario_failed`, `view_mismatch`, `invalid_trace` and `replay_diverged`.

## Reopen a local player

With a new starter, run `robio start` or `robio dev`. Open the printed link in a fresh tab for each player. Keep the server running. If a tab closes, reopen the original link in the same browser profile. A reload keeps the same player. A fresh tab uses the first available local slot, so if several players closed their tabs, reopen the link once per player and check the player numbers. Slots belong to the browser profile. The server assigns actual seat numbers across all profiles.

Try this with `robio start table --example cards` in a trusted checkout. Open the link twice, place a bid in the first tab, then close it. The second tab should still have its own hand. Open the original link again to resume the first hand and finish the round. With Heroes, a ready vote renews from lobby snapshots even when the browser stops painting a background tab. Gameplay input and rendering still need an active window.

* `devSeatRecovery: true` in the ready event means the local client declares support via `// robio:dev-seats-v1`. Pass the entire `client` URL to the browser. The optional `:devN` fragment suffix gives the local slot limit. Native clients continue to use `url` and `roomKey`. Older clients, relay links and hosted seats keep their existing format.
* Recovery needs Web Locks, Web Crypto and writable local storage on the loopback origin. The browser locks each slot and seals its pending join attempt and rotating ticket with AES-GCM. Keys are derived from the link secret, origin, contract and slot. A copied or damaged ciphertext fails before joining. On browsers without the required APIs, use same-tab reload. If storage is blocked, allow storage before joining. A lost Welcome still has a 30-second retry window.
* Keep the URL private. A person with both the link and access to this profile can resume its closed players. Use separate browser profiles for different people. The browser can retain encrypted records and history after stopping the process. Clear the origin's site data after the playtest if needed. Restarting the local server creates a new room. If the record is lost, damaged or expired, restart for a fresh game. For durable play and independent access control, [host a room](#host-a-room).

## Serve browser assets

A project with a `client.html` can keep everything inline or declare additional public files. A project without a page can still use a native WebSocket client. For example, a browser game might use this manifest.

```json
{
  "protocol": 2,
  "seats": 2,
  "tickHz": 30,
  "command": ["python3", "game.py"],
  "assets": ["assets/style.css", "assets/play.js", "assets/maps/arena.glb"]
}
```

Reference the files from `client.html` using `<link rel="stylesheet" href="/assets/style.css">`, `<script src="/assets/play.js"></script>` or `fetch("/assets/maps/arena.glb")`. Load scripts in dependency order. Keep the game rules, test scenarios and private configuration outside the asset list. Everyone who can retrieve the page can retrieve every listed file, even without a seat invitation. Use `--roster` to require mutual TLS on every path.

1. Place public resources under the project's `assets/` directory. List each relative path explicitly. Use up to 128 unique paths of at most 240 ASCII characters and 12 path components each. Names may contain letters, digits, dots, underscores and hyphens. Use lowercase extensions. Hidden components, case collisions, credential markers, symlinks, multiple hard links and unsupported file types are rejected.
2. Use up to 2 MiB for `client.html`, 8 MiB for any one asset and 32 MiB of assets combined. The entire manifest must fit in 16 KiB. Signed export limits still apply. Keep large client installations separate from this embedded server.
3. Run `robio check` or `robio doctor --json` before launch. The CLI reports `assetCount`. On startup the server reads one immutable copy shared across connections. Restart to pick up edits. HTTP asset requests match exact paths, ignoring query strings. The server never lists directories or resolves a requested path on disk.
4. Review `robio publish --dry-run --json`. Declared files are automatically included and signed. A private dependency added with `--include` stays unavailable over HTTP unless explicitly declared as a public asset or already part of the browser page. A pinned LAN relay fetches the page and its public assets together over one verified TLS connection. Use matching CLI versions.

| Content | Supported extensions |
| --- | --- |
| Scripts and style | js, mjs, css |
| Data and models | json, bin, wasm, gltf, glb |
| Images | png, webp, avif, gif, jpg, jpeg, ico |
| Fonts | woff, woff2, ttf |
| Audio | ogg, mp3, wav |

For a declared asset set, the page permits same-origin scripts, styles, images, fonts, media and fetch requests. The content security policy allows WebAssembly compilation only when a wasm file is listed. Worker scripts, third-party resources, cross-origin API calls and JavaScript string evaluation are outside this client profile. See the [script policy reference](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Content-Security-Policy/script-src). Use the shared transport in the [native lobby example](#optional-connection-presence) for a working multi-file client.

Each peer IP has a 128 MiB burst budget for page and asset response bodies, replenished at 32 MiB/s. Excess downloads receive HTTP 429 with a two-second retry hint. Clients behind a shared IP share these limits. Concurrent admission and request limits also apply. The five-second transfer deadline favors small LAN builds. For large deployments plan separate client distribution.

## Browser-only LAN play

Robio 0.2.0 can share a temporary browser game over trusted private Wi-Fi. From the game directory run `robio play --lan`. The host keeps the terminal open and shares the **Friends** link or the QR under **Invite friends**. Use `--copy` to copy the link, `--no-open` to skip launching the host browser, and `--bind` to select one private IPv4 interface. `--port` selects the guest port. A loopback bind is for rehearsal on one computer.

- **Direct and offline.** Guests need a current browser. The host serves the invitation page, game, declared assets and gameplay socket on one local TCP port. No login, DNS, internet, certificate setup, cloud relay or guest CLI is involved. A separate host-only loopback player occupies seat zero. The server assigns guests to the remaining seats in the same simulation.
- **Trust boundary.** HTTP and ws:// carry cleartext. The link gates player admission. The browser bundle is readable on the private interface. Keep secrets out of public assets. Anyone observing or modifying traffic could capture credentials, change client code or take a seat. Avoid public networks and port forwarding. Never bypass a browser certificate warning. Use `robio play --lan --pinned` for encrypted offline play with the [installed relay](#join-a-lan-match-without-changing-browser-trust-settings), or a trusted HTTPS host for browser-only play on an untrusted network.
- **Seat lifetime.** The group invitation is a URL fragment. The browser removes it and saves a random per-tab reservation proof before contacting the room. A successful assignment opens /game using history.state.room. The checked client saves join attempts and rotated tickets in that tab. Reload the same tab to reconnect. Opening the original link in a new tab requests a new seat. Closing a tab can lose access to a reserved seat. Fresh claims close after 15 minutes. Restarting the host creates a fresh room and invalidates the old link.
- **Automation.** `robio play --lan --json` reports `lanClient`, `lanAddress`, `lanPort`, `lanEncrypted: false` and `dropInExpiresAt`. Share only `lanClient` privately. `client` is the host player. `url` and the development certificate refer to the internal loopback host. Never log the readiness event. Use the private stateDirectory with `robio invite DIR --drop-in`, `robio room pause-drop-in DIR` or `robio room resume-drop-in DIR`.
- **Custom games.** Use the generated checked transport on the page's own host. A custom transport can opt in with a `// robio:lan-v1` marker. Read the assigned credential from history.state.room and implement checked Join, confirmation, resume and retry against /play. The gateway checks the exact origin, seat grant, attempt and contract independently. LAN HTTP pages must work without secure-context APIs. Test the actual phone controls and any browser features your game uses.

See [connection troubleshooting](troubleshooting.md#the-second-device-cannot-join) if the guest cannot load the link.

## Host a room

```sh
robio host arena --lan --json
# Use the invitesFile path in the readiness event, once for each seat
robio invite /path/to/private-invitations.json --seat 0
```

- For automated hosts, `--stop-on-eof` enables a shutdown signal through stdin. Connect a dedicated pipe, keep it open for the host's lifetime and close it to stop cleanly. The host ignores pipe contents. Read the final stopped event and wait for exit before reopening the room. With no flag, closing stdin has no effect.
- For a new game run `robio host squad --example heroes --lan`. Pick a new directory under an existing parent. This command creates the starter and refuses to run existing files. For the next playtest omit `--example` to use that trusted project.
- `robio host` defaults to loopback on port 8443. Use `--port 0` to choose a free port. `--lan` chooses a single private IPv4 address and stops if ambiguous. Use `--bind 192.168.1.20` to choose a specific local interface. No firewall, NAT or router settings are changed. Players must be able to reach the chosen address.
- The server accepts TLS 1.3 on the same port for HTTPS and WSS. For development on a private or loopback address, it generates a self-signed certificate (retained only with `--state`) and reports its SHA-256 fingerprint. The invitation JSON includes the public development certificate for pinning. Verify the fingerprint out of band. A browser needs to trust the certificate. Use a trusted certificate for browser play across devices. Never disable certificate verification globally.
- For self-hosting on your own machine with an existing certificate, run `robio host arena --bind 192.168.1.20 --domain play.example.com --cert fullchain.pem --key private.pem`. The host checks the advertised DNS name or IP against the leaf certificate before launch. Clients still check certificate validity and trust. Configure DNS, reachability, certificate renewal and upstream protections separately. Public bind addresses require a supplied certificate and key. The key must be an owner-only regular file. The server reads it at startup and on an explicit [certificate reload](self-host.md#renew-a-tls-certificate) for durable rooms.
- Readiness output contains the path to an owner-only invitation file. Use `--invites PATH` for an explicit new path outside source control. For a default room the file contains a separate random capability per seat. A [drop-in room](#drop-in-play) and a party pool issue seats on demand. Give the recipient just their own link over a trusted channel. `robio invite PATH --seat 0 --json` prints a single secret including the WSS endpoint and credential for native clients. The bundle and individual outputs must stay out of logs. Unclaimed invitations expire after 900 seconds by default. Adjust `--invite-ttl-secs` from 1 to 86400. Once claimed, a seat requires both that capability and the latest rotating resume ticket. Reload in the same tab to reconnect. If the ticket is lost the operator can reissue access for just that seat. Remove expired bundles when finished.
- `GET /` serves the browser entry page. Additional paths are limited to [declared assets](#serve-browser-assets) and the endpoints below. `GET /healthz` returns a listener check. `/play` requires a WebSocket upgrade. Use the same origin for browser clients. Native clients may omit Origin. The server checks Host, restricts paths, bounds HTTP headers to 8 KiB, budgets five seconds for admission and caps concurrent handshakes. A peer address can attempt a burst of 256 connections then 32 per second. Hosted seats have a 240-message burst and refill at 180 per second. Live v2 reads up to four messages per seat per tick, queues at most tickHz + 2 input commands and processes one per tick. Excess commands can disconnect the sender. The browser transport allows at most tickHz + 2 unacknowledged v2 intents. After reaching this limit, the browser pauses until at most half the window remains outstanding. When send returns undefined, skip prediction and wait for an acknowledgement. This can lower input throughput on very slow links. After 30 seconds of silence a hosted connection gets a WebSocket Ping. Respond to control frames even while the game is idle. The host drops silent connections at 60 seconds. Set `--idle-timeout-secs` to 4–3600 to change the timeout. Pings occur at half the timeout and a valid resume remains possible. Slow or invalid clients may be disconnected. These limits do not cover volumetric denial of service or cheating in game logic.
- Generated clients use the page's host, port and transport. Earlier starters that hardcode 127.0.0.1 need the new [transport](../examples/client.js). Run trusted game code only. By default the host passes PATH, LANG, LC_ALL and TZ through to the game and sets PYTHONDONTWRITEBYTECODE=1. See [worker limits and cleanup](self-host.md#worker-limits-and-cleanup) for descriptor, file size and process group behavior. Without worker isolation the child has the server user's OS privileges. Use a restricted service account and isolate untrusted workloads. The listener has no payment, account verification or cloud dependencies. See the [OWASP WebSocket security checklist](https://cheatsheetseries.owasp.org/cheatsheets/WebSocket_Security_Cheat_Sheet.html) for deployment considerations.

For an existing TCP forward, [advertise the player-facing address and port](self-host.md#host-behind-a-tcp-forward). The listener still uses the specified bind and port. The browser, TLS name check and private invitations use the advertised endpoint. Reapply the same options on restart.

### Play on the host

For a new LAN playtest with one local player, run

```sh
robio host squad --example heroes --play --lan --state squad-room --port 0
```

Open the full local HTTP link on the host. In a second terminal run the suggested `robio invite` command. Give each friend only their own code. For single-machine testing omit `--lan`. A local relay binds to 127.0.0.1 on a separate random port. It shares the in-memory client files and connects to this room over pinned TLS. It has the same limits and game privileges as a separate `robio join` client. The private link contains a fresh local secret. Never send it to another player or log it.

* `--play` defaults to seat 0. Use `--play --seat 1` for Player 2. Opening the page starts the admission handshake. Printing the link alone leaves the seat unclaimed. Keep the seat's invitation private. Use the original tab for refreshes.
* This mode needs a browser page and a generated certificate on a private or loopback address. For `--roster` use the profile holding the selected player's key. Keep the server and game process trusted. For explicit `--pool` rooms, allocate via `robio match` and run a separate relay. For supplied certificates use a client that trusts the server certificate.
* Without `--state`, the relay keeps no ticket on disk. With `--state`, checked clients use the [local recovery record](#recover-a-player-after-closing-the-browser-or-relay). Keep both the room directory and the original player's profile. Repeat the same command without `--example heroes` after a restart and open the **new** local link. The old link stops working. The same recovery rules apply to previously issued invitations, including expiry and revocation.
* If a seat cannot resume, restart without `--play` and inspect it with `robio room status squad-room`. Verify ownership before using `room reissue`. A reissued seat needs a new invitation and a separate relay or a new host launch. Reissue can expose that seat's private game state.
* For agents, `ready.client` is the sensitive local link. `seat` is zero-based. `relayRecovery` indicates whether local storage is enabled. `resuming` indicates a recognized claim. For individual invitations, `inviteSeat` and `inviteNext` suggest a different, unclaimed seat at startup or return null if none exists. Run the argument array directly to request a code. Recheck occupancy before sharing a code. The suggestion does not reserve a seat.

### Drop-in play

Let a trusted group take the next available seats. Choose a shared code with generated TLS or a [direct browser link](#join-in-a-browser) with a trusted certificate. Keep the group small enough to fit the room. The host can play too.

```sh
# Use a new starter and a new private state directory
robio host squad --example heroes --play --drop-in --teams 2 --lan --state group-room --port 0
# From another terminal on the host
robio invite group-room --drop-in
# Each guest runs this and pastes the same code at the hidden prompt
robio join
```

Open your own local link and keep your process running. The host link is private. Share only the group code and only via a trusted channel. Treat the code like a password. Omit `--lan` for loopback. To try several players on one computer, use a different absolute `ROBIO_HOME` for each guest. Keep each directory owner-only and reuse it to recover the same seat. For a forwarded address see [guest endpoint checks](self-host.md#host-behind-a-tcp-forward).

* Use a deterministic game with a browser page, generated TLS certificate and durable `--state`. Omit `--play` for a dedicated host. A playing host needs at least two seats. The host player is reserved first, even if the local link hasn't been opened. The protected seat stays reserved on a later dedicated restart. The optional `--seat` on the first launch chooses the local player.
* `--drop-in` enables a seat pool. Omit `--pool` and `--roster`. Use `--teams 2` when even and odd seats form opposing teams. The runtime prefers the team with the most free seats and breaks ties by team and then seat number. Omit `--teams` for a free-for-all. You can also allocate parties using `robio match` against this pool.
* Guests can run `robio join --check` before joining. For a new profile, `seat: null` means space was available at check time. Checking never reserves a seat or creates a profile. A normal `join` reserves one seat before printing its local link. The browser claims it with the ordinary ticket handshake. A lost response is safe to retry with the same code and profile. A second live relay cannot take over the same profile's ticket.
* For a first join the CLI stores a private key in `$ROBIO_HOME/drop-in.robio-private.bin`, by default under `~/.robio`. It derives a different secret for each room. Keep this file and the corresponding encrypted relay record private. The group code alone cannot recover someone else's ticket. Group codes require persistent profiles. Use an individual invitation for `--ephemeral` or `--forget`.
* `--invite-ttl-secs` on the first launch sets one deadline for new reservations and initial claims, 900 seconds by default. A claimed seat can still resume after expiry with its saved credentials. Reopen with the same project, endpoint, `--state`, `--teams` and `--drop-in`, omitting `--example`. Restarting or printing the code again leaves the deadline unchanged. A different code requires a fresh room. Never publish the group code or a private relay URL.

Manage access on the host with

```sh
robio room status group-room --json
robio room pause-drop-in group-room
robio room resume-drop-in group-room
```

Pausing blocks new shared-code reservations and persists through restart and encrypted restore. Existing reservations, active players, recovery and operator allocations still work. Resuming reopens the original code until its deadline. Inspect the status for unclaimed reservations. Use `robio room release group-room --reservation ID` to release an unused reservation, or `robio room revoke group-room --seat N` to disconnect a player and disable that seat. A released or replaced assignment cannot be retrieved with the old profile. A manual reissue needs a private invitation and may expose the seat's private game state. Pause new reservations first if a code leaks.

**Trust boundary.** A guest with the code can create multiple local profiles and reserve all available seats. Rate limits bound work but cannot enforce one seat per person. Use a [certificate roster](self-host.md#require-a-player-key-for-each-seat) for closed, competitive or private matches. Do not use a group code to protect sensitive roles or secret hands from other invitees.

### Join in a browser

Use this for trusted playtests when you already control a reachable HTTPS address. Start an existing game with a current browser client and a new private room directory. Replace these example values with your own. The name must resolve to your endpoint and the certificate must cover that name. Supply the full chain leaf first and an owner-only private key. Omit `--domain` for a certificate covering the advertised IP.

```sh
robio host squad --drop-in --teams 2 --state web-room --bind 192.168.1.20 \
  --domain play.example.com --cert fullchain.pem --key server.key --port 8443
# From another terminal
robio invite web-room --drop-in
```

* Give the printed link privately to the group. The host can play by opening it too. Omit `--play`. Each browser must trust the certificate and permit persistent site storage, [Web Locks](https://developer.mozilla.org/en-US/docs/Web/API/LockManager/request) and Web Crypto. Never bypass a browser warning. The host checks the certificate name. Verify the chain, trust and reachability from a player device.
* Open the same link in the same browser profile to resume, even after the deadline for new claims. Only one active tab per profile and origin can hold this seat. Close the first tab before reloading another. Use separate profiles for different players. Keep the original link. Losing site storage, switching devices or ending a private session can strand a seat. A damaged record stops recovery. Ask the operator for help before clearing data.
* A link has the form `https://HOST/#drop-in=GROUP_KEY.CONTRACT_ID`, with two 32-digit lowercase hex values. The generated client moves the fragment into tab history state so the page can reload. Treat history, the original URL and browser profile as sensitive. Use a dedicated HTTPS origin and trusted page scripts. The link and the encrypted record together can recover a ticket. Encryption does not protect against malicious code on that origin.
* The client checks availability with opcode 15, saves a random room secret before reserving, then uses its private assignment with Checked join. It persists a pending attempt before sending it and the replacement ticket before confirming Welcome. It checks the assignment again on reconnect. The browser stores the secret, pending attempt and ticket in a local record encrypted with [AES-GCM](https://developer.mozilla.org/en-US/docs/Web/API/AesGcmParams) with a fresh 96-bit IV. It [derives the key](https://developer.mozilla.org/en-US/docs/Web/API/SubtleCrypto/deriveKey) from the group key, origin and contract. This work runs during admission and recovery only.
* Pause, expiry and access limits above also apply to browser links. Keep the endpoint fixed and use [certificate renewal](self-host.md#renew-a-tls-certificate) to preserve browser access. Existing games can export the current transport with `robio transport squad --out new-transport.js`. Review and replace the transport section of `client.html` or its external script, preserving your game code. Rebuild any signed release. Custom clients must implement the group handshake themselves.

### Join a LAN match without changing browser trust settings

For a generated host certificate and a bundled browser page, issue a code from the private operator directory or invitations file. For a pooled seat, add `--reservation ID` from the match result.

```sh
# On the host, while the room is running
robio invite match.robio-invites.json --seat 1 --code
# On the player's machine, then paste the entire line and press Enter
robio join
```

Keep the relay running and open the full local link. Treat each code as a password. Deliver it privately, verify the sender independently and accept only games you trust. A code includes the host address, certificate, protocol, contract ID, seat key, expiration and optional player ID. It pins the supplied certificate. The checksum detects typing errors. Anyone able to replace the entire code can substitute their own game. The browser runs the host's code.

Use `robio join --check` to test from the player's machine without opening the game. A pasted code also triggers this check automatically before starting the relay. It checks TLS, seat credentials, occupancy, the expected game contract and browser bundle. No client script runs during the check. Success reflects one instant. For a fresh seat, the invitation remains usable until a client claims it, the invitation expires or the operator withdraws it. For a saved seat, `resuming: true` means the host verified a recovery request without rotating the current ticket. The check uses the normal connection and download budgets. Both machines need a version supporting Probe. A host-side check only tests the host's own network path.

For automation, feed one line (up to 960 ASCII characters) on standard input. Do not put the code on the command line. To check a guest invitation entirely on the host, run

```sh
robio invite match.robio-invites.json --seat 1 --code | robio join --check --json
```

The host can also issue a private file per player. On the host run

```sh
robio invite match.robio-invites.json --seat 1 --out player2.robio-seat.json
```

Transfer only that player's file over an authenticated private channel. Confirm the expected host and fingerprint independently. The invitation pins a certificate, so accepting a file from an unknown source would trust that source. On the player's machine use

```sh
chmod 600 player2.robio-seat.json
robio join player2.robio-seat.json
```

Use `robio join player2.robio-seat.json --check` for an optional check against a current host. The older file format has no contract ID to compare. Plain file joins still work without Probe. Open the printed loopback link and keep the command running. Join connects to the literal IP in the file, verifies TLS and the exact certificate before sending credentials, and serves the trusted host's page locally. The browser uses WebSocket over loopback. The network hop uses WSS. No OS certificate installation is needed. A fresh local key protects the loopback connection. A single browser at a time can use it. Reload the same tab for ticket-based recovery. Keep the original file private until the match ends if you want to recover from a closed relay. Shared networks, routers and firewalls still need to permit the connection. For guest play with a supplied trusted certificate use the HTTPS invitation directly.

Use `robio join --expect-host IP:PORT` to pin the endpoint independently. This is required when the invitation points outside loopback and private networks. See [forwarded playtests](self-host.md#host-behind-a-tcp-forward).

### Recover a player after closing the browser or relay

If the relay is still running and the original browser tab is open, reload that tab. To recover after losing the tab, stop the old relay. On the same player profile, repeat `robio join` and paste the original code or repeat `robio join player2.robio-seat.json`. Open the **new** link. Both formats can recover the same invitation. Use the same `ROBIO_HOME` and keep the player key for roster matches. The public game server never needs a copy of your local recovery files.

* With current Checked join clients (flag bit 1), Robio saves the next handshake before sending it and saves each new ticket before the browser can confirm. Writes occur during admission only. After a crash, the host can verify an outstanding attempt or the latest ticket. If the host issued a Welcome that the relay never received, retry within the original 30-second window. Once stored, the latest ticket can resume even after the deadline for new players. Any inputs missing from the server's acknowledgement may have been lost.
* Use `robio join --check --json` with the same code or file to test the saved request. A result with `claimed: true` and `resuming: true` confirms recovery access. This does not alter tickets or disturb a live connection. Checks, the relay and the host should run matching versions. A host restart requires `--state` to preserve claims.
* The relay uses an owner-only directory under `~/.robio/relays` (or `$ROBIO_HOME/relays`). Each encrypted record contains one request with its invitation key removed. The encryption key is derived from the original invitation secret and pinned endpoint details. An invitation and the corresponding record together are sensitive. Never share either with a third party. Keep the profile on private local storage supporting locking and atomic rename. Only one active relay can write a given record.
* Use `robio join --ephemeral` for browser-only tickets. This ignores stored recovery and saves no relay ticket. Older clients without confirmed joins also rely on their own browser ticket. On shared machines use a separate OS and browser profile. Close all tabs after use.
* To remove the saved ticket after play, stop the relay and run `robio join --forget` with the original code or `robio join player2.robio-seat.json --forget`. This operates locally and leaves host access and browser history intact. Removing a needed ticket may leave the player unable to reconnect. A lost invitation, missing record, expired retry window or revoked grant may require the operator to [reissue access](#operate-a-running-host) after verifying who should own that seat. Reissue invalidates earlier recovery records.

### Bind seats to local player keys

Run `robio player --out player.pem --json` on the player's machine. The operator can inspect the public certificate with `robio player --inspect player.pem --json`, verify the ID separately and assign it to `members/0.pem`. Add `--roster members` to the host. See the [complete closed-match walkthrough](self-host.md#require-a-player-key-for-each-seat). This option disables pooled allocation and guest access, including for unlisted seats. It requires a client certificate on all TLS connections. The gateway matches the leaf certificate fingerprint to the invited seat on both join and resume. The game process continues to receive only seat numbers and game data.

Use `robio invite --out FILE` or `robio invite --code` and `robio join` with a generated LAN certificate and bundled page. Version 2 seat files include the required `playerId`. Version 1 files remain valid for guests. Use a native mutual TLS client for custom server certificates. WebSocket messages stay the same. With a roster, both `--state` and `--resume-from` require the identical ordered mapping, including unassigned seats. A roster-bound journal cannot be opened as an unrestricted development room.

### Reserve seats for a party

For [pools that survive a restart](self-host.md#recover-a-party-pool), use `robio host arena --pool --teams 2 --state pool-a`. Use `pool-a` directly as the operator argument to `match`, `invite` or `room`. These commands also accept the corresponding `pool-a/room.robio-invites.json` file. Use `--state` for every room in a retryable group if decisions need to survive restarts.

By default each seat has a separate invitation at startup. For a room where a local dispatcher assigns groups on demand, start with an empty invitation pool. Use a new operator file. For the team games and Heroes use two interleaved teams.

```sh
robio host arena --lan --pool --teams 2 --invites match.robio-invites.json
# In another terminal on the host
robio match match.robio-invites.json --players 3 --out blue-party --json
robio room status match.robio-invites.json --json
```

With a generated LAN certificate and a bundled browser page, `--out` creates a new private directory with one `seat-N.robio-seat.json` per player. Keep the directory private. Send each person **only their own file** and confirm the certificate fingerprint independently. The player runs `robio join seat-N.robio-seat.json` on their computer. The CLI returns file paths, seat numbers, expiration, fingerprints and join commands in `files`. No player keys appear in the result. A room with custom TLS or a native client can omit `--out` and issue individual invitations.

A dispatcher can supply up to 32 eligible hosts on the same machine, in preference order. For example, use `robio match a.robio-invites.json b.robio-invites.json --players 3 --json` for two equivalent rooms on different ports. By default the first operator file sets the expected game contract. Pass `--contract-id` with the 32 lowercase hex digits from the client build to select another mode or version. Each live host checks the ID before reserving any seats. Only an explicit refusal for capacity or compatibility continues the search. A missing file, a non-pool room or an uncertain outcome stops the search. Success includes `room`, `contractId` and `roomsChecked`. If every room rejects the version, the error code is `contract_mismatch`. If the compatible rooms lack space, the command exits unsuccessfully with code `no_capacity`.

Without `--out`, the match result lists a reservation ID, seats, team, expiration time and one argument array per player in `commands`. Run each argument array directly, without a shell, to retrieve that player's secret. For example, use `robio invite match.robio-invites.json --seat 0 --reservation "$RESERVATION" --out blue1.robio-seat.json` with the actual seat and ID. Keep the operator file private. Only the host can retrieve an invitation with the ID. For games with accounts, authorize the request in your own trusted service and store the mapping between account, room, seat and reservation there. A reservation does not authenticate anyone.

* One request reserves the whole party or fails. The room thread picks the team with the most free seats and the lowest team number on ties. It assigns the lowest free seat numbers. Team is seat modulo team count. The team count must divide the seat count. Omit `--teams` to group players without team constraints. These settings govern allocation only. Game rules must use the same mapping.
* Without either `--out` or `--request-id`, each call attempts a new allocation. Check status after a lost response before retrying. Unclaimed seats return to the pool when their individual invitations expire. The old reservation cannot retrieve a later player's credentials. Once a player joins, their seat stays claimed through disconnection. Revoked or manually reissued seats stay outside the pool. A plain journal restored with `--resume-from` requires manual distribution of fresh invitations because its player state may be private.
* This is local, operator-only placement. A party never spans two rooms. The match command has no public endpoint. Queueing across rooms, skill ratings, ready checks and deciding when to start play are separate game or service policies. A team of three may join an active round if the game permits it.

### Retry a party request or release unused seats

Give every distinct party attempt an opaque ID and store it before calling the CLI. For example, an operator handling a single request for three players can run the following twice and receive the same reservation while the invitations remain valid.

```sh
robio match a.robio-invites.json b.robio-invites.json --players 3 --request-id squad-4817 --json
```

* Keep the same rooms in the same order, player count, contract and request ID. Use 1–64 ASCII letters, digits, dots, underscores or hyphens. Avoid personal data. All listed operator files must be readable and distinct. A durable room ties the request to its permanent identity. An in-memory room uses the current process identity. Restarting an in-memory room or using a new state directory can start an independent request or cause a conflict. Never change the room list to work around an uncertain result.
* Each visited room records its decision, even if it declined. If the second room accepted, freeing space in the first room cannot divert a retry. Concurrent duplicates receive the same reservation. The expiration time stays fixed. Use a fresh ID for a **new** attempt after `no_capacity`. A host that recognizes the ID with changed arguments returns `request_conflict`. Expiry, revocation, reissue or release can make the original party unavailable. A retry returns `reservation_stale` instead of reallocating.
* With `--out`, the CLI uses a hash of the destination path as the request ID unless you specify one. Reuse the same spelling and directory for recovery. The program writes the complete set into a private staging directory, then renames it exclusively. It refuses existing destinations. If the reply was lost, check for the completed directory first. When it is absent, retry with the original arguments. A `party_export_failed` result includes the reservation and request ID for recovery. No automatic release occurs on a write error because another dispatcher may have delivered those files. Once anyone claims a seat, use individual invitations for remaining players. A hard crash may leave a private `.robio-build-*` folder beside the destination. Never distribute staging files.
* Use the returned `release` argument array or `robio room release ROOM_FILE --reservation RESERVATION_ID --json` on the chosen host to invalidate unused links immediately. `released` lists returned seats. `retained` lists claimed seats, including disconnected players who may resume. Revoked and manually reissued seats remain outside the pool. Repeating a release cannot cancel a replacement reservation. An unknown ID changes nothing.
* Room status reports `matchRequests` and `matchRequestLimit`. Each room retains up to 16,384 distinct retry decisions. Durable rooms restore these decisions, including capacity and contract refusals, after a restart. At the limit it continues answering existing IDs and refuses new ones with `request_limit`. Bring up a fresh pool for new parties. Plain game journals omit these operator decisions.

### Operate a running host

```sh
robio host arena --lan --invites match.robio-invites.json
# On the same machine, in another terminal
robio room status match.robio-invites.json --json
robio invite match.robio-invites.json --seat 1
robio room revoke match.robio-invites.json --seat 1
robio room reissue match.robio-invites.json --seat 1 --json
```

The private file includes the initial invitations and the local operator key. Keep the entire file on the host. Control requests use an authenticated Unix socket in a temporary owner-only directory. If the full path under `TMPDIR` exceeds the OS socket limit, only the socket moves to a fresh owner-only subdirectory of a trusted `/tmp`. Operator files and match state keep their chosen paths. These commands require the running host. Status reports seat occupancy, acknowledgements, late loops, worker restarts and byte totals without credentials or game state. For monitored hosts inspect `workerGroupUsage` and `lastWorkerLimit` as well. Each seat also reports idle timeouts, rejected clients, the subset rejected for filling the input queue and snapshot write failures. An input queue rejection indicates the client should reduce its unacknowledged window. The server serializes changes between ticks.

A temporary nonblocking write stall leaves the frame in the existing WebSocket or TLS buffer. The host retries flushing in order without resubmitting the frame. A still-blocked flush after 250 ms, a full buffer or a fatal error closes that seat. Other seats continue. Private seat status counts blocked episodes in `writeStalls`, successfully flushed episodes in `writeRecoveries` and failed sends or flushes in `snapshotWriteFailures`. The field `lastWriteError` gives a category or null. Counters are cumulative across reconnects.

Each active v2 timeline exposes `seats[i].inputQueue` in private room status. The object is null without a timeline. Counters start with the timeline and may reset on reconnect or rematch. Subtract two samples from the same timeline for an interval.

| Field | Meaning |
| --- | --- |
| `depth` / `peakDepth` | Commands accepted and still waiting, including any scheduled for future delivery, and the high-water mark |
| `scheduledTicks` | Sum of the simulated uplink delays on consumed commands |
| `waitTicks` / `maxWaitTicks` | Sum and maximum ticks from eligibility to consumption |
| `waitHistogram` | Number consumed after each wait, starting at zero. Trailing zeroes are omitted. The last possible bucket, `tickHz + 2`, includes longer waits |

A wait of zero means the host took the command at its first eligible opportunity. The histogram excludes transport, socket read delays, the initial wait for a tick, worker execution and snapshot delivery. A WebSocket pong can return while earlier game inputs are waiting for their turns. Look at the distribution of queue waits alongside the client's submission-to-snapshot time. A loopback benchmark isolates each direction of the connection.

`recentStepUs` shows the median, p95, p99 and maximum of the last 1,024 live commits in microseconds, or null before play. It covers the game exchange, optional journal sync and snapshot publication. It excludes input polling and pacing. Compare it to one million divided by tickHz and check `lateLoops` for scheduling delays. After a stall the scheduler can run at most three immediately due ticks to catch up. It keeps every game revision in order. For shorter stalls it can recover up to one second of deferred time by shortening subsequent tick intervals by at most 20% while there is spare time. A lag of one second or more drops the excess beyond the immediate ticks. Going idle or changing matches clears any outstanding delay. `recoveredWallUs` counts time recovered by shortening intervals and `discardedWallUs` counts time dropped. `maxStepUs` covers the full process lifetime. `traffic` averages include idle wall time and exclude TLS, TCP/IP, handshakes and WebSocket control frames. `journalUsage` shows remaining tick and byte capacity. Plan a fresh round in a new journal before reaching either limit.

Revoke disconnects one seat and disables both its original invitation and resume ticket. Reissue also disconnects the existing occupant and prints a new secret with a fresh invitation lifetime. Use `robio invite` for the current link. The original file is a startup record and keeps the obsolete links. Reissue only to a player authorized to see the previous occupant's private state. This operation preserves committed views, the game actor and acknowledgements. Queued uncommitted inputs are discarded. A revoked seat can still be driven by game-side bots. Other players stay connected.

## Binary WebSocket

Use the printed WebSocket URL. Send one binary message for each row. Integers are little-endian without padding. Convert the 32 hexadecimal characters of the room key to 16 raw bytes. Keep resume tickets private.

| First byte | Sender | Remaining bytes |
| --- | --- | --- |
| 1 Join | Client | Project version u8, room key [16]. For resume append seat u8 and ticket [16]. |
| 2 Welcome | Runtime | Project version u8, seat u8, capacity u8, tickHz u8, new ticket [16]. V2 appends the settings below. |
| 3 Full | Runtime | Revision u32, acknowledged sequence u32, private view bytes. |
| 4 Delta | Runtime | Revision u32, acknowledged sequence u32, change mask, absolute replacement bytes. |
| 5 Intent | Client | Sequence u32, 1–512 opaque game bytes. The connection identifies the seat. |
| 6 Timed intent (v2) | Client | Sequence u32, left revision u32, span u8, fraction u8, 1–512 game bytes. |
| 7 Full room | Runtime | Empty. No free seats. |
| 8 Invalid resume | Runtime | Empty. Stale or unknown seat ticket. |
| 9 Sparse | Runtime | Revision u32, acknowledged sequence u32, then zero or more (offset u16, absolute value u8) triples. Requires negotiation. |
| 10 Incompatible | Runtime | Empty. Stop retrying and get the correct client build. |
| 11 Checked join | Client | Project version u8, room key [16], flags u8, game contract [16]. If bit 1 is set append an attempt secret [16]. For resume append seat u8 and ticket [16]. |
| 12 Confirm | Client | New ticket [16] from Welcome. Required once before Full when bit 1 was negotiated. |
| 13 Probe | Client | First message on a fresh TLS connection. Project version u8, invitation key [16], seat u8. |
| 13 Probe result | Runtime | Project version u8, seat u8, claimed u8 (0 or 1), contract ID [16]. Connection ends. Invalid credentials receive no seat information. |
| 14 Recovery probe | Client | On a fresh TLS connection, send the exact body of a Checked join with bit 1 set, replacing only opcode 11 with 14. Accepted requests return a Probe result (13). No Welcome, ticket rotation, receipt or seat change occurs. The rules for post-expiry resume and exact retries apply. |
| 15 Drop-in | Client | First message over a fresh authenticated TLS WebSocket to an enabled room. Project version u8, group key [16], contract [16], operation u8 (0 check, 1 reserve), room-specific guest secret [16]. |
| 15 Drop-in result | Runtime | Status u8. Only status 1 appends seat u8, private invitation key [16], expiry u64 in Unix seconds. Connection ends. |
| 16 Rematch | Runtime | New match number u8 and connection challenge [16]. Requires Checked join bits 1 and 2. |
| 17 Match ready | Client | Echo the number and challenge [16] on the same connection. |
| 18 Finished (v2) | Runtime | Final tick u32 and acknowledged sequence u32. Requires Checked join bits 1 and 3. |

A shared `robio1_` code sets flag bit 2, leaves the roster flag clear and uses zero as a seat placeholder. Never use the group key directly for gameplay. For opcode 15 create a cryptographically random, nonzero 16-byte guest secret per room and profile. Save it privately before reserving. Reuse exactly that secret on every retry and never log it. An anonymous capacity check can use 16 zeros. Responses are 0 space available, 1 assigned to this profile, 2 full, 3 expired, 4 prior assignment removed, 5 decision limit or 6 paused. Invalid credentials, contracts and frame lengths produce no assignment. For status 1 use the returned private key on a separate connection for Checked join. Relays can also send a Probe or Recovery probe before joining. The reservation secret never replaces the current resume ticket. Group access adds no bytes to gameplay frames.

V2 Welcome appends playback buffer ms, rewind cap ms, simulated RTT ms and one-way jitter ms as four u16 values, then loss and hold percentages as two u8 values. The ticket is always at offsets 5–20 inclusive.

Use Checked join for new clients. Decode the [contractId](layout.md#game-compatibility) from your build as 16 bytes in printed order. Set bit 0 for sparse patches, bit 1 for ticket confirmation and bit 2 for [in-place rematches](#switch-matches-on-an-open-socket). Bit 3 enables [finish notices](#receive-a-final-result) on v2. Bits 2 and 3 each require bit 1. All higher bits must be zero. Generated transports use 15 with `finishWhen` and 7 otherwise. Use flags 3 or 11 to reconnect instead of switching in place. Upgrade hosts and relays before using new flags. Without confirmation, Checked join is 35 bytes, or 52 on resume. Adding the attempt secret gives 51 or 68 bytes respectively. After all settings Welcome echoes the exact flags byte followed by the 16 contract bytes, for 38 bytes total on v1 or 48 on v2. Verify version, length, flags and ID before saving the ticket. Repeat on every connection. These fields add no bytes to gameplay frames. A mismatch cannot claim a seat or replace a connected player. Never retry with a weaker handshake after a failure.

Legacy clients use Join (1) only when `requireContract` is false. To enable sparse patches, append one extra byte `01` to Join after the key or the entire resume ticket. The server echoes `01` at the end of Welcome after any settings. Join lengths are 19 or 36 with the extension. Welcome lengths are 22 for v1 and 32 for v2. Unextended Join remains valid and can only receive Full and Delta snapshots. Negotiate again after reconnect. New generated clients and the wire harness use Checked join with sparse patches and ticket confirmation. Upgrade servers and relays before distributing these clients.

Only apply Sparse after a full baseline. Require the remaining length to be divisible by three. Offsets must increase strictly and fall within the previous view. Copy the previous confirmed bytes, overwrite the specified offsets, then atomically accept the new revision and acknowledgement. An empty patch carries only those counters. For N bytes and K changes the encoder compares full N, mask ceil(N/8) + K and sparse 3K. Sparse is used only when strictly smaller than the mask. A changed length always forces Full. `traffic.sparseFrames` is a subset of `deltaFrames`.

After Welcome send Confirm if negotiated. The first snapshot is always Full. Start at acknowledged sequence + 1. An uncompensated fire command in the new duel with sequence 1 and both players on life 1 is hex `05 01 00 00 00 10 01 00 01 00`. The runtime consumes at most one command per seat per step in socket order. Duplicates never reapply. V1 repeats a Full, while v2 continues its regular acknowledgement stream. Gaps, malformed frames and blocked writes disconnect that client. An acknowledgement means the game processed the intent. Game-defined outcomes belong in the view.

For an N-byte confirmed view, Delta starts with ceil(N/8) mask bytes. Bit i%8 in byte floor(i/8), least-significant bit first, selects byte i. Read one replacement per set bit, in increasing order. Only apply deltas to the previous confirmed view on this connection. A length change or a delta as expensive as a full view selects Full. V1 skips unchanged views with no new acknowledgement. V2 normally schedules one timeline sample per step. [Idle snapshots](layout.md#idle-snapshots) can reduce this rate. Skipped revisions are normal. No JSON runs on this path.

### Receive a final result

With [finishWhen](layout.md#finish-a-match) the host stops game steps once every seat reports completion. For clients with bit 3, it sends a nine-byte Finished message after delivering the final snapshot. It repeats the notice about every three seconds while connected. These control bytes are separate from snapshot and input counters. Without bit 3 the connection gets the same final view and ordinary WebSocket Ping/Pong. An older client that expects advancing ticks may repeatedly reconnect.

Verify the length and exact tick and acknowledgement against the latest confirmed snapshot. Close on mismatch, an unnegotiated notice or a notice before Full. Discard outstanding predictions, stop sending commands and keep displaying the confirmed state. No later gameplay snapshot is valid on this connection before a match switch. Count repeated notices as liveness only. The generated transport sets `matchFinished` and calls `draw(state, tick, ack, true)` once to reset prediction. It leaves `ready` true until disconnection or a switch. Resume with the usual ticket, then expect Full and Finished again. The final acknowledgement can be lower than the last sequence sent.

### Switch matches on an open socket

Only a local [operator command](self-host.md#play-another-match-in-the-same-room) can start a new match. A client negotiates support for the transition at join. The capability is per connection. A transport upgrade may change bits 2 and 3 during recovery without changing the saved attempt identity. The other flags and credentials must still match.

1. After the host commits a rematch it drops all prior delayed inputs and snapshots. On a confirmed connection with bit 2, expect an 18-byte binary message `[16, matchNumber, challenge[16]]`. The number is 2–255. The random challenge belongs to one connection. Do not forward it to other players.
2. Stop sending commands. Discard prior inputs, prediction, interpolation history, displayed shot references and the delta base. Acknowledge on the same ordered WebSocket with `[17, matchNumber, challenge[16]]`. Keep the seat and ticket. Do not send another Hello or Confirm on this connection.
3. The host ignores old intents preceding the receipt. A mismatched receipt closes that connection. Until the receipt arrives the seat counts as offline. After eight seconds the host drops an unresponsive socket. Other players can start as soon as their own confirmations arrive, subject to the game's rules.
4. Wait for a new Full with acknowledgement zero. Use its revision, which may already be positive. Start the next command sequence at 1. Discard any previous match's pending actions even if a command has the same sequence number. A reconnect without the extension gets a normal Full and starts at its actual acknowledgement plus one.

The two messages cost 36 application bytes per active seat per switch. Gameplay frames keep their original layout. Pending joins, old clients and interrupted connections follow ordinary resume. Full replay verifies the authenticated match transitions when the private state is available. The public journal alone verifies checksums and game views.

### Recover a lost Welcome

The confirmed handshake adds 16 bytes to each join and one 17-byte client message on connection setup. Steady-state gameplay messages are unchanged. Upgrade the host and any relays before using this extension. Existing legacy and checked clients without bit 1 keep their original behavior.

1. Generate 16 random bytes with a cryptographically secure generator for each new join or resume. All zeroes are invalid. Save them privately with the room key and previous ticket **before** sending the request. Never include them in a URL or log. The generated client uses Web Crypto and the tab's history state. If history storage fails it retains the secrets only in memory.
2. If the connection breaks before a valid Welcome arrives, send the same bytes on the next connection. Reuse that attempt secret only for this retry. The host checks the admission credentials and can repeat a pending Welcome for up to 30 seconds from original issuance. No retry extends that period. A claimed seat can finish the exact pending handshake after invitation expiry. A new player still needs an unexpired invitation. Certificate checks and revocation always apply.
3. Validate Welcome, persist the new seat and ticket, and clear the attempt secret together. Send byte 12 followed by the 16 new ticket bytes before sending any commands. Wait for Full. A client awaiting confirmation is absent from the online mask and receives no snapshots. It cannot start the game alone. On confirmation the host sends the latest baseline, even when other players have advanced the game.
4. If confirmation or Full is lost after saving Welcome, start a **new resume** with the saved ticket and a fresh secret. Once confirmed, the original attempt can no longer recover the ticket. If the host rejects recovery, stop retrying and request a new invitation from the operator. A previously claimed seat stays reserved even if the handshake deadline passes. To preserve player privacy, verify ownership before reissuing. A process restart discards credentials and pending attempts unless the room uses `host --state`.

The generated checked client stops waiting for the initial baseline after eight seconds and retries with backoff. For v2 it also resumes if the confirmed tick stops advancing for eight seconds, even when the socket still appears open. For both versions the generated checked client also resumes if it has outstanding inputs and the cumulative acknowledgement stops advancing for eight seconds. Subsequent inputs, changes to other players and fresh ticks cannot postpone this deadline. The checks share one timer and generate no application traffic. A new baseline replaces speculative state. Inspect the confirmed result before submitting a new action. A lost reply can still mean the original action committed.

An event-driven v1 client with no pending action can wait indefinitely between turns. A Robio relay monitors its upstream v1 WebSocket separately. After 15 seconds without an incoming message it sends a WebSocket Ping. If no reply or other traffic arrives within eight more seconds, the relay closes the local socket so the browser can recover normally. This never advances the game or consumes a sequence. A direct browser without a relay depends on the socket signaling a failure or an outstanding action timing out while idle. The host heartbeat applies to both versions. `room status` reports each seat's `awaitingConfirmation` and `recoveredWelcomes`. The stopped event sums recovered Welcomes. These counters exclude ordinary successful resumes.

A valid resume invalidates the previous connection and rotates its random 128-bit ticket. The new Full includes any intervening changes. Drop the old delta base and retire commands through its acknowledgement. V2 clears delayed commands, queued deliveries and sample references on resume. Never reuse old sample references. The example client starts from the new baseline without resending unacknowledged gestures. Durable rooms retain claimed seats across restarts. In-memory rooms release their seats on shutdown. An operator can replace a lost hosted ticket. In shared-key development, restart the room to free seats. Plain match journals recover committed game state with fresh credentials.

## Live timing and rewind in v2

Use `robio dev arena --rtt-ms 120 --jitter-ms 20 --loss-pct 5 --reorder-pct 10 --seed 42`. Vary the uplink share with `--uplink-pct` (default 50). Each delay is rounded up to the project tick interval and limited to one second. Loss drops first attempts. Inputs retry after an extra 100 ms, preserving sequence order. Periodic protected snapshots retry too. Reorder holds selected packets for an extra 100 ms. Superseded snapshots are discarded before encoding deltas against the previous sent view. The handshake and initial baseline are immediate. The JSON shutdown event lists counters for each seat's last connection.

The seed reproduces samples for the same seat, direction and send tick. Human input and operating system scheduling still affect the run. The fault model operates above WebSockets and cannot measure transport-level blocking.

1. Keep a confirmed delta baseline separate from presentation. Immediately simulate each accepted local command and store it by sequence. On a new authoritative view, remove inputs through its acknowledgement, restore the confirmed pose and replay only later movement. Never apply predicted damage. Clear prediction on disconnect, death or a new life.
2. Buffer remote poses by server revision. Play them on a monotonic timeline behind the latest estimated arrival. The default extra delay is one tick rounded up in ms plus twice the configured jitter. Override with `--interpolation-ms` (0–1000). Hold the last pose on starvation and never blend across death or respawn.
3. A timed command identifies what was displayed. Use the left revision, the difference in ticks to the next delivered revision, and an unsigned weight in 1/256 increments. A held pose uses zero span and weight. For example, a halfway sample between ticks 100 and 103 sends `64 00 00 00 03 80`. Render using this same quantized weight.
4. The server checks that both revisions are adjacent in the most recent `max(256, 8 × tickHz)` snapshot IDs sent to that seat. This covers up to eight seconds of delivery stalls at full rate. The retained IDs do not extend hit rewind. At execution it derives the sample age and limits it with `--max-rewind-ms` (0–500, default 250). A zero limit or ordinary intent uses current poses. For requests crossing the limit it uses adjacent historical ticks around the bounded time. A client cannot supply a hit result. Validating history and limiting age bounds the request but cannot prove what an untrusted client actually rendered.
5. The game queries past target poses from its own history. Keep current authority for shooter movement, cooldowns, lives, health and score. Test all same-step attacks before committing damage.

### Try the network controls in Duel

Generate a new project to use the current client and v2 game rules.

```sh
robio init arena-v2 --example duel
robio dev arena-v2 --rtt-ms 120 --jitter-ms 20 --loss-pct 5 --reorder-pct 10 --max-rewind-ms 400
```

Open the printed link in two visible browser windows. Enable **Auto-strafe** in the second window so the opponent keeps moving. Try these controls in the first window.

| Feature | What to try |
| --- | --- |
| Prediction | Move with W/S and toggle **Prediction**. With prediction on, your camera moves before the server acknowledges the input. |
| Reconciliation | Click **Inject position error** with prediction on. The next update restores the authoritative pose and replays pending commands. Watch the corrections counter. |
| Interpolation | Toggle **Interpolation** while the opponent strafes. The client smooths movement between buffered snapshots and holds the last pose during gaps. |
| Lag compensation | Fire as the opponent crosses your sights. A positive tested margin with a negative current margin means you hit a target that had already moved clear on the server. Restart with `--max-rewind-ms 0` to compare. |

## Authoritative game socket

Read a connected Unix stream on file descriptor 0. Loop until EOF. Read exact lengths. The runtime sends one request, then waits for one complete response.

1. Read revision u32 and seat count u8. For a normal step, revision zero initializes the world with empty commands. Seat count zero is reserved for [game checkpoint messages](#game-checkpoints) in projects that enable them.
2. Only for projects with `"presence": true` read the online mask described below.
3. For each seat in order read length u16. In v2 always read three additional u8 values for older age, newer age and newer weight, even for empty commands. Then read exactly length command bytes. Zero means no input. The ages are relative to this step, with zero meaning the current pose. Use `olderPose + (newerPose - olderPose) * weight / 256`. Keep at least ceil(tickHz / 2) committed samples. Validate every action, including ownership and turn rules.
4. Advance the world once. For each seat in order write length u16 followed by 0–8192 bytes of that player's view. Flush once. Filter hidden information before writing. The runtime stages every view before publishing any part of a step.

Each private game exchange defaults to a five-second deadline. Use `host --worker-step-ms` to shorten it after initialization. Optional [worker budgets](self-host.md#supervise-a-room-under-load) supervise process count, memory and CPU use even during a blocked exchange. Without a journal, exit, oversized output, missing responses and I/O errors stop the room. Maintain stable field offsets for compact deltas. For larger worlds, select relevant entities per player in the game before encoding. The runtime stages two views per seat and scans changed bytes linearly. V2 additionally retains the last sent baseline and at most one second of delayed snapshots per seat. It implements no game-specific spatial index or physics.

### Game checkpoints

A durable host can skip older simulation work by asking the game to save its private state. Existing projects can omit `checkpoint` for full replay. New duel, 6v6, Heroes and Battle Royale projects include this manifest entry. Cards uses an interval of two ticks. The 100 game lab starters use 16 ticks for action-driven rules and 900 for fixed-rate games.

```json
{
  "checkpoint": {
    "intervalTicks": 900,
    "files": ["game.py"]
  }
}
```

* Use 1–1,000,000 ticks. The interval controls how often Robio saves and how many subsequent steps normally require replay. At 30 Hz, 900 ticks is 30 seconds. A save runs on the room thread. Measure the occasional extra latency before lowering this setting.
* List 1–128 distinct project files covering the serializer, game logic and static game data. Normal release path and size rules apply, including the combined 64 MiB limit. The list identifies code for cache compatibility. Review and add any private export dependencies with `--include`. Keep the executable, interpreter and external dependencies fixed between launches. Robio cannot discover unlisted dependencies.
* Remove the manifest entry if your game does not implement both messages. This setting leaves player messages and the game contract ID unchanged. Existing clients never receive the checkpoint.

The following operations use only the game socket. Integers are little-endian. Dispatch on seat count before reading presence, timing or commands. A zero seat count has no normal step payload and produces no player views.

| Operation | Request | Reply |
| --- | --- | --- |
| Save | Last committed tick u32, zero u8, ASCII S (0x53) | Size u32, then exactly 1–1,048,576 bytes of opaque game state |
| Load | Saved tick u32, zero u8, ASCII L (0x4c), size u32, then that many bytes | One ASCII R (0x52) after complete restoration |

Save leaves the game unchanged. Load is the first request to a fresh worker. Its next normal step is saved tick + 1. Include RNG state, pending actions, hidden hands, cooldowns, respawn generations and the rewind history used for hit detection. Never execute serialized code. Validate the version, lengths and values before using a decoded state. The Python starters use an explicit field list and JSON inside the occasional private blob. The real-time protocol stays binary. Each operation has its own game exchange deadline.

Run `robio test arena --wire --checkpoint-at 1 --json` with a scenario ending after tick 1. The CLI saves after the requested tick, initializes a second worker from that blob and compares every following private view on the same input stream. The result reports the saved tick, byte count and number of views compared. Use different split points before and after important transitions. A missing field can stay undetected until a later action depends on it. With a checkpoint declaration and an included scenario, signed export checks the midpoint automatically and returns `checkpointTest`. The scenario needs at least one step after initialization.

### Optional connection presence

Enable `"presence": true` at the top level in robio.json **and** change the authoritative reader. This adds no network bytes to the browser connection. It adds `ceil(seats / 8)` bytes after the seat count in every private game request. Seat i is online when bit `i % 8` of byte `i / 8` (integer division) is set. Unused bits are zero. With twelve seats and only 0, 7 and 10 connected the mask is `81 04`. Tick zero always has an empty mask. Projects that omit presence have the original game stream.

The mask samples active transports immediately before the commit. A join negotiating confirmation becomes active only after its receipt arrives. It distinguishes a connected player who sends nothing from an absent seat. It does not convey identity, focus, player intent or a guarantee that the remote device is reachable. A silent client can remain present until the host detects failure. A handoff or a complete disconnect and resume between samples can leave the mask unchanged. Compare successive samples in your game to reset lobby votes or implement a reconnect grace period. Decide separately which facts players may see.

Until a match finishes, a presence change wakes an event-driven room, including when its last player leaves. A fixed-step game gets one final tick if the last player disconnects, then pauses. Different changes within a sample are batched. The first snapshot can still show the preceding commit. Presence-only steps keep the existing acknowledgement. A journal preserves the samples and rejects a mismatched configuration. Restarting an unfinished match from a journal commits an empty mask before accepting players if anyone was connected at the last recorded step. Replacing a failed game worker in a running room preserves live connections.

For scenarios, tick zero has nobody online. The direct runner and `--wire` attach all seats by tick one. A v1 event-driven presence check can therefore have no inputs at tick one. Test more complex arrival patterns with the live server. The source checkout has a dependency-free [Rust game process](../examples/ready/game.rs) and a small lobby example.

```sh
python3 examples/ready/build.py target/ready
robio test target/ready --wire --json
robio dev target/ready
# For a matching OS and architecture
robio publish target/ready --include ready-game --include game.rs --out ready-release
```

Open the full link in two tabs. Ready up in both, reload one tab and observe the other. A disconnect observed by the room clears the departing player's ready flag. This reference uses rustc during assembly. Only the compiled game and Robio are needed to run it.

## Recovery for deterministic games

```sh
robio dev arena --journal match.rbj
# After stopping the room
robio replay match.rbj --project arena --json
robio dev arena --resume-from match.rbj
```

`start`, `dev` and `host` accept one of `--journal NEW` or `--resume-from EXISTING`. Use private local storage with file locking. Journaling is opt-in. Each commit writes the ordered game inputs, validated timing and a chained digest covering all private output bytes. It syncs to disk before clients receive the commit. This adds storage latency. Files must be owner-only regular files. One room can hold the exclusive lock. A room stops before exceeding 256 MiB or 1,000,000 simulation steps. Journals contain potentially sensitive inputs in plaintext. They omit tickets and join credentials. Hashes detect accidental changes but cannot authenticate an untrusted source.

New journals bind the game contract in the header. A different contract stops restoration before game startup. Keep the original release and its dependencies for recovery. Older journals without a contract can be opened only with a project that still has an absent or empty `ruleset` and allows legacy joins. Their replay result has `contractId: null`. An appended legacy file stays unbound. Start a fresh journal after upgrading. Check `journalContractBound` at startup.

With a journal, the server can restart a failed worker once per minute. It verifies the journal, reconstructs the committed baseline, checks the current views and acknowledgements, then retries the pending tick. Full replay runs every historical step. A durable host can also [load a private checkpoint](self-host.md#recover-long-matches) and replay the suffix. Long pauses can still cause clients to reconnect. With a plain journal, a full server restart requires `--resume-from` and generates new credentials. Give each returning player the same seat number with `host`. The shared `dev` key still assigns seats in join order. Unacknowledged commands can be lost on server shutdown. Use action IDs in the game to make irreversible operations idempotent.

For a torn final write, `robio replay match.rbj --project arena --repair-to prefix.rbj` copies only complete verified records into a new private file. The source is unchanged. Damaged complete records, bad lengths and divergent replay stop recovery. Keep the original until the new file verifies. A valid prefix alone cannot prove that previously acknowledged records were never removed.

Only use trusted, deterministic, side-effect-free game logic. The offline replay command always reruns the project from tick zero. Persist external transactions separately and deduplicate them by stable operation ID. Changed code, external data, randomness and clocks can diverge. Hidden state that never enters any view cannot be independently validated. Journaled games inherit the same reduced environment as host. The duel fixture's `.trace` format is separate.

### Durable host seats

Use `robio host arena --state room` for a replayable game whose clients should reconnect to the same seats after a process restart. Repeat the command to reopen it. See the [operator walkthrough](self-host.md#reopen-the-same-room-after-a-host-restart) for prerequisites and backup precautions. The ready event includes `durableSeats`, `stateDirectory`, `reopened`, `restoredTick` and `invitesFile`. Check `room status` for the current `claimed`, `joinable` and `revoked` flags. The startup bundle may omit expired and revoked links. Look up links by seat number, never by array position.

Each change to a seat's invitation, revocation, ticket generation or confirmation adds a 94-byte access record to `room/match.rbj`. It consumes space without advancing the game tick. The host batches admissions from the same loop and syncs the records and a separate private checkpoint before sending Welcome or Full. Operator changes sync before the response. Records contain random generations and attempt digests. A private master key derives the actual credentials and authenticates access records. The host checks the room identity, roster, contract, game outputs and checkpoint before accepting reconnects. A stale journal missing a checkpointed access change fails to open. The checkpoint cannot establish freshness for subsequent gameplay or detect a rollback of the entire private directory. Use trusted storage. An interrupted write can leave a change committed even if the reply was lost. Inspect current status before reissuing.

A room rematch uses seat 255, kind 7, next match number u8, the 32-byte original tick-zero view chain digest and seven zero bytes in a 94-byte authenticated access record. It preserves the journal hash chain and durable access state. The game clock and acknowledgements restart from zero. A checkpoint's authenticated byte offset distinguishes equal ticks in different matches.

For a durable host with a supplied certificate, a new leaf adds one 94-byte authenticated access record. The event uses seat 255, kind 6, the 32 raw SHA-256 bytes of the new leaf and eight zero bytes. Recovery applies changes in journal order, retaining the original identity file as the room binding. An unchanged leaf adds no record. A new chain or leaf takes effect for subsequent TLS connections. Earlier readers that do not understand the record will reject the journal.

A durable pool writes a single authenticated 126-byte record per successful party booking, release of any unused seats or new retryable refusal. The 128-bit seat mask covers the entire party. Repeated lookups add no records. The host reconstructs capabilities from private key material and a random generation. The journal stores digests of retry IDs, so avoid sensitive or guessable IDs. `partyRecords` counts these records within `accessRecords`. `matchRequests` counts distinct IDs. A full match journal or failed access sync stops the room. Check status before repeating a request with an uncertain outcome.

A successful drop-in placement uses a single-seat party record. Checks, repeats and refusals never add records. A pause or resume transition uses the authenticated seat record envelope with reserved ID 255, event kind 5, a pause byte (0 or 1) and 39 zero bytes. Repeating the current setting writes nothing. `accessRecords` counts all access decisions, including party records and policy changes. The private profile records the original group deadline and protected host seat. Older versions cannot reopen this mode.

After stopping the host, `robio replay room/match.rbj --project arena --json` checks the game and checksum chain and reports `accessRecords`. This offline check does not use private keys or verify the host checkpoint. The journal alone cannot reopen the room with `--resume-from`. Never discard or edit the private checkpoint to force a restore. A torn tail can be inspected with `--repair-to` on a separate copy. Preserve the original directory and verify any repair against the current private state before inviting players.

For an offline copy with the identity and access checkpoint, [back up and restore a room](self-host.md#back-up-and-restore-a-room). Both commands require exclusive journal access and replay the full game. Protect the archive key and latest trusted receipt separately.

## Project assertions

`robio test [directory] --scenario scenario.json --json` reads a JSON array of cases with strictly increasing `tick`, optional `inputs` and optional `expect`. Both arrays are indexed by seat. Use byte arrays, empty inputs for idle seats and null to skip checking a particular view. When every seat must see identical bytes, use a single `"expectAll":[1,2,3]` in place of `expect`. It adds one check per seat. A nonempty `expect` and `expectAll` on the same tick are invalid. Use individual expectations for hands, fog of war, team-only data and other private views.

Tick zero accepts no inputs. Gaps step with empty commands. A run covers at most 36,000 steps and a 1 MiB case file. This exercises the actual private game process with no wall-clock waits or client networking. Failures identify the tick, seat and first mismatching view. Output may contain private state.

Add `--wire` to run the scenario over clean loopback WebSockets with one client per seat. This checks real frame decoding and per-seat traffic. All authoritative views are checked against the supplied expectations, including steps when an [idle snapshot policy](layout.md#idle-snapshots) suppresses transmission. Each delivered snapshot is checked against the matching server view. Event-driven wire scenarios require a nonempty input on every tick after zero. A fixed-rate scenario can include idle gaps. Compare `viewHash` with the direct run for a deterministic game. It covers all seat views on every tick in order. The wire report includes application traffic, header bytes, acknowledgements and measured server step time. Rates are null for event-driven rooms. See the [game catalog](catalog.md) for example scenarios.

Project scenarios supply current-time commands only. Use `dev` to exercise the socket timeline and the actual client.

## Load test your own project

```sh
robio init escort --example payload
robio test escort --wire --json
robio load escort --ticks 600 --rtt-ms 120 --jitter-ms 25 --loss-pct 5 --reorder-pct 10 --json
```

`load` uses the project's own v2 command with one real loopback socket per seat. Use `--scenario workload.json` to specify a different input schedule in scenario format. Only `inputs` drive the run. The final tick must be positive and sets the schedule period. A longer `--ticks` repeats that schedule up to 36,000 input ticks. Gaps are idle, and all inputs are untimed. A two-seat workload can use `[{"tick":1,"inputs":[[1],[2]]},{"tick":3}]` to send one byte to each seat every third tick.

Each decoded snapshot is checked against the corresponding original private view digest and cumulative acknowledgement. The test waits for every submitted action to be acknowledged and at least one view at or beyond the last input tick to reach each seat. The trajectory hash covers every seat view from tick one through drain. No private views are printed. The same seed and deterministic rules should repeat this hash. Faults can change game results, so `load` ignores `expect`. Use `test` for game outcomes. Scripts do not adapt to game state, life IDs or the rendered pose. Use custom controllers or the bundled benchmarks to exercise those mechanics.

Measurements include active server step time from input reads through game execution and delivery, virtual acknowledgement latency, frame counts, aggregate and per-seat bytes, and peak one-second download rate. Rates include drain time. Handshakes, TLS, transport retransmission and browser rendering are outside these measurements. Use optional `--max-p95-us`, `--max-down-kbps` and `--max-worker-rss-mib` for local performance budgets. A violation returns the full report with `code` set to `budget_exceeded` and exits nonzero. For event-driven games use `test --wire` and measure bytes per action.

The `workerUsage` object in a load report covers the game process alone. Robio samples it at the start of input delivery, every simulated second and at the end of drain. Sampling happens outside the step timer. `cpuMicros` is the increase in process CPU time during that window, with platform-dependent resolution. `residentBytes` is the final resident set size. `sampledMaxResidentBytes` is the largest observed value. Short peaks can be missed. Inspect `samples` and `missedSamples`. A requested memory budget fails with `worker_rss_unavailable` if any sample is missing. Use OS quotas to enforce a live memory limit. See [worker limits and cleanup](self-host.md#worker-limits-and-cleanup) for live host reporting.

## Starter payloads

The v2 duel arena submits five bytes. The first byte has bits 0–6 for forward, reverse, left turn, right turn, fire, left strafe and right strafe. Actor and target life IDs follow as two u16 values. The browser sends type 6 for shots and type 5 for ordinary movement. It keeps at most 128 pending inputs and 128 remote samples.

The first 20 bytes of the 33-byte view contain two player records each with x, y and heading (u16 each), HP u8, score u16 and cooldown u8. Then come both life IDs (u16 each) and a private nine-byte receipt for the last shot. The receipt contains shot counter u16, evaluated age in 1/256 ticks u16, verdict u8 (0 none, 1 miss, 2 hit, 3 stale life), tested and current signed margins (two i16 values in hundredths of an arena unit, saturated for distant misses). A centerline distance of 30 units counts as a hit. A positive margin is inside the target. The latest receipt persists across dropped snapshots. Very slow connections can skip intermediate receipts.

The card template submits round and card as two bytes. Its view starts with round, both scores, both last revealed bids and the owner's pending bid, followed by that player's remaining cards. Each value is one byte. All starters are ordinary editable files and require no game SDK.

## Team games

`robio init arena --example slayer` generates a 12-seat, 30 Hz v2 project. Substitute `ctf` or `payload` for the other modes. Even seats are Blue, odd seats Gold. The 60-second clock starts with the first connection. With `--fill` in the project command, practice bots start after half a second for unclaimed seats and resume after three seconds without a command. Clients submit an input every tick, including idle. A round ends at the score limit or timeout. Slayer and CTF compare scores at timeout and allow draws. In Payload, Gold wins on timeout unless Blue reaches the endpoint on that tick.

Open the link printed by `robio dev arena`. Use W/S to move, A/D to strafe, the arrow keys to turn and Space to fire. Slayer ends when a team scores 30 eliminations. Capture the Flag ends after two captures. In Payload, Blue escorts the cart while Gold contests the escort zone.

Send the duel key mask followed by **only the shooter's current life ID** (u16). This makes an eight-byte type 5 input or a fourteen-byte type 6 timed shot including the envelope. Aim is the authoritative heading. Use the same pair of samples and interpolation weight for all remote players. The game tests six enemies, excludes deaths and life changes across the rewind interval, and resolves the nearest intersection. It uses 30-unit hit circles, three shots per second, 50 damage, 100 HP and a 1.5-second respawn. Shots can trade. The seat that deals lethal damage receives credit, with simultaneous hits applied in ascending seat order.

The host sets `ROBIO_TICK_HZ` from the project manifest for each game worker. The team examples use the simulation clock for movement and deadlines. At 30, 60 and 128 Hz they target 240 units per second on a straight lane, 90 degrees of turning per second, a 120-unit/s cart and a five-second flag return. They preserve fractional position and heading until serialization. A missing input may extend the last movement direction for less than one 30 Hz frame, without repeating a shot, turn or ability. The team and Heroes views keep their original timer units of 1/30 second, rounded up. Historical sample ages and the host tick use simulation ticks. Changing the rate requires a matching contract and updated scenario ticks.

The reference arena has a shared 177-byte view. Offsets exclude the nine-byte snapshot header. All u16 fields are little-endian.

| Offset | Contents |
| --- | --- |
| 0 | Twelve ten-byte player records in seat order, as in the duel. Score counts personal eliminations. |
| 120 | Twelve u16 life IDs. |
| 144 | Mode u8 (0 Slayer, 1 CTF, 2 Payload), result u8 (0 active, 1 Blue, 2 Gold, 3 draw). |
| 146 | Remaining ticks, Blue score and Gold score, each u16. Payload counts distance travelled for Blue. |
| 152, 157 | Blue and Gold flags. Each has x and y as u16 and a u8 carrier (seat, 254 dropped or 255 home). |
| 162 | Cart x as u16 from 200 to 800 along y=500, then status u8 (0 idle, 1 moving, 2 contested). |
| 165 | Six u16 counters for shots, hits, contested ticks, flag pickups, drops and returns. |

The capture radius is 36. A carrier drops the flag on death. Friendly contact or 150 elapsed ticks returns it. A capture requires the carrier's own flag at home. A living Blue player within 90 of the cart advances it four units per tick if no living Gold player is in that zone. No player can advance the cart faster by stacking teammates.

## Measuring 6v6

Run `robio benchmark --seed 42 --ticks 600 --json` for nine serial workloads. The default benchmark limit is 150 input ticks. Each row runs twelve scripted clients over separate loopback WebSockets against the bundled Python game with practice fill disabled. The scripts exercise movement, combat, flag recovery and cart contests. They share a predictable lane layout. They do not model human tactics.

| Profile | RTT | Per-path jitter | Uplink share | First-attempt loss | Extra 100 ms hold |
| --- | ---: | ---: | ---: | ---: | ---: |
| clean | 0 ms | 0 | 50% | 0% | 0% |
| jitter | 80 ms | ±15 ms | 50% | 0% | 0% |
| impaired | 150 ms | ±35 ms | 60% | 5% | 10% |

Run `robio simulate --example payload --ticks 600 --rtt-ms 150 --uplink-pct 60 --jitter-ms 35 --loss-pct 5 --reorder-pct 10 --seed 42 --json` to customize one workload. The single-mode default limit is 600 ticks. Both commands accept 1–1800 ticks. Inputs stop at the limit or victory. A short run can return `inProgress`. The server continues ticking to drain acknowledgements. The seed controls simulated deliveries. Compare `stateHash` for the authoritative view history, excluding wall timings. Trace recording, disconnect injection and wall errors are duel-only.

- `performance.stepUs` measures wall time from reading inputs through scheduling, game IPC, rules, encoding and socket writes on active ticks. Compare p95, p99 and `overBudgetTicks` with `budgetUs`. Startup, scripted input generation, client decoding, verification and drain ticks are excluded from this sample. `wallSeconds` includes all loop work and drain time after joining. This accelerated test does not measure real-time scheduling or browser rendering.
- `performance.ackMs` measures virtual time from each submission to receipt of its cumulative acknowledgement, including one simulation step. The ordered queue consumes at most one command per seat per tick. A held input can delay later commands. `snapshotHzPerClient` is the average delivered update rate excluding join baselines. Each entry in `clients` has its own `snapshotHz`, acknowledgement distribution, link counters and traffic.
- `traffic` counts actual binary input and snapshot bytes, including the first full baseline per seat. Rates are decimal kb/s over `ticks / 30` seconds including drain. Up is clients to server. Down is server to clients. `withWebSocketKbps` combines both with estimated unfragmented frame headers and masking. Excludes joins, control messages, TCP/IP, transport retransmissions and private game IPC. Faults operate above TCP. Reliable retries add virtual delay. Dropped or superseded snapshots can reduce delivered bandwidth and freshness.
- `snapshotSavingsPct` compares snapshot bytes with sending a full 186-byte frame for every delivered snapshot. A team delta uses either a 23-byte change mask and changed bytes or sparse triples. Heroes has a 243-byte full frame and 30-byte mask. Each client verifies revisions, acknowledgements, reconstructed views and traffic against the server. A mismatch fails the command.
- For your own paced project, stop `robio dev arena --json` with Ctrl-C. The final event includes `traffic`, `seatTraffic`, `lateLoops` and `maxStepUs`. Live rates use elapsed server wall time including idle periods. Byte totals span reconnects. Network fault counters describe the latest connection.

## Heroes

`robio init squad --example heroes` uses the team arena and motion model with a lobby, three roles and rematches. Select a role and vote for a mode. Click Ready to play. The first ready player starts a five-second countdown with practice fill. Without `--fill` all twelve must be ready. An observed disconnect clears readiness immediately. Otherwise readiness expires after three seconds without a ready command. Falling below the threshold cancels the countdown. Tied votes prefer Slayer, then CTF, then Payload. Roles are locked during play. Late arrivals take the existing seat. A ready vote after a result reopens the lobby.

Use the [team controls](#team-games) or click the arena to aim horizontally with the mouse and fire with the left button. Press E to use your role's ability and Esc to release the pointer.

The six-byte input consists of team control bits (bit 7 activates the ability), little-endian u16 life, role 0–2, mode vote 0–2 and ready 0 or 1. Repeat the ready flag while waiting. In play send zero for ready. The server rejects old life IDs and invalid field values. Each new match increments every life ID and clears scores, combat history, cooldowns and objectives. Restart the room before a life ID reaches 65,490.

| Role | Ability on E |
| --- | --- |
| 0 Warden | Halve incoming damage, rounding up, for 1.5 seconds |
| 1 Field medic | Instantly restore 35 HP to living allies including self within 190 units, capped at 100 HP |
| 2 Striker | Deal 75 damage per shot for one second |

Abilities resolve after movement and before damage. Each has a five-second cooldown. Holding E repeats when ready. The medic effect indicator lasts 0.4 seconds. The public view extends the 177-byte team view to 234 bytes. Byte 177 is phase (0 lobby, 1 playing, 2 result), byte 178 is the countdown in 30ths of a second, offsets 179 and 181 hold little-endian u16 round number and ready mask. Four arrays of twelve u8 values follow at 183, 195, 207 and 219 for role, cooldown, effect duration and mode vote. At offset 231 read a little-endian u16 online mask, then the minimum number of ready players at 233. The client sends lobby choices when they change and renews a ready vote once per second. Use the phase to distinguish a rematch lobby from the prior scoreboard.

`robio benchmark --example heroes` runs all three modes under three profiles with 12 simulated clients and fill disabled. `robio simulate --example heroes --mode payload --ticks 1200 --json` runs one match. Each client votes for the chosen mode, picks one of three roles, sends timed shots and uses its ability. The tick limit includes the lobby. Short runs can end during voting. Check `heroes.startTick`, `heroes.casts` and `round.result` before interpreting performance. Network conditions can change the outcome.

## Battle Royale

`robio init island --example royale` creates a top-down, 100-seat, solo arena. `battle-royale` is an alias for `royale`. Start it with `robio dev island`. The game process owns combat, spatial filtering and victory. The runtime handles v2 admission, delivery, acknowledgements and per-connection delta baselines as usual. The generated `--fill` command supplies practice opponents after 15 ticks and takes control after 90 ticks without commands. Remove that argument for human-only control. All 100 actors spawn at the start, even with fill disabled. A late join takes the assigned actor's existing state, including elimination. Restart the development server or use [rematch](self-host.md#play-another-match-in-the-same-room) in a durable room to start another round.

Move with WASD, aim with the mouse and hold click or Space to fire. Stay inside the shrinking amber circle. The smaller circle shows your weapon range.

### Rules and client payloads

The map spans 0–6000 on each axis. Coordinates increase east and south. The safe radius around (3000, 3000) decreases from 4250 to zero over 600 ticks. Every tenth tick, players outside lose 10 HP or 20 HP after collapse. The last survivor wins, a simultaneous wipe draws and ties at tick 660 break by HP, kills and then lowest seat ID. This compact round lasts at most 22 seconds at 30 Hz.

Submit a three-byte order. Byte 0 uses bits 0–4 for up, down, left, right and fire. Follow with a little-endian u16 aim in clockwise degrees from east (0–359). Use type 6 for a shot with the displayed sample reference and type 5 for movement. Speed is 10 units per tick or 7 per axis diagonally. Clients predict and reconcile only their own movement. Match interpolated opponents by seat ID and discard cached positions when an actor leaves sight.

Hitscan selects the first intersected living opponent within 500 units of the shooter. Hit circles have radius 25. The shooter uses the current position. Target poses use the validated rewind bracket. Shots are resolved before damage so trades are possible. Each shot deals 34 of 100 HP with a 15-tick cooldown. There are no respawns or terrain occlusion.

The variable private view is 19–613 bytes before the standard nine-byte snapshot envelope. All multibyte numbers are little-endian.

| Offset | Contents |
| --- | --- |
| 0 | Current safe radius u16, remaining players u8, result u8 (0 active, 1–100 winner seat plus one, 255 draw). |
| 4 | Shots, hits, storm eliminations and elapsed ticks as four u16 values. |
| 12 | Local x and y as u16, followed by HP, kills and cooldown as three u8 values. |
| 19 | Zero or more six-byte opponents in seat order. Each has seat u8, x and y u16 and HP u8. |

The game builds an 800-unit uniform grid of living actors. Each actor checks its cell and the eight adjoining cells. A squared-distance test includes the exact radius. Both players receive the pair when in range. Eliminated seats receive only the prefix. A changed view size forces a new full snapshot. An equal-sized delta may replace an ID, so always use the IDs in the reconstructed view. A resumed seat gets a fresh baseline.

The starter uses [idle snapshots](layout.md#idle-snapshots) after elimination and when the round ends. An eliminated client stops sending commands, drops previous opponent poses and receives roughly one scheduled refresh per second. Elimination, final result, pending acknowledgements and return to active play bypass that interval. Reconnecting to the same match restores the correct private view. The [result screen](#receive-a-final-result) keeps the connection alive without further game ticks, snapshots or game journal entries.

### Workload and metrics

Run `robio benchmark --example royale --seed 42 --json` for three runs per profile using the [network profiles and metric definitions](#measuring-6v6). To customize one filtered run use `robio simulate --example royale --seed 42 --rtt-ms 150 --uplink-pct 60 --jitter-ms 35 --loss-pct 5 --reorder-pct 10 --json`. Both default to a maximum of 660 input ticks. Use `--ticks 90` to isolate the opening movement with all 100 players. A short run may still be in progress after acknowledgement drain.

Each client has a separate loopback WebSocket. The seed selects spawns and network scheduling for the simulation. For a generated project the spawn seed is set in `game.py`, while `dev --seed` selects only the network schedule. Practice fill is disabled in the benchmark. Scripted players move toward the center or linger at the perimeter, then engage nearby opponents using held samples from their own connections. Each client sends at 30 Hz until its own view reports elimination, the round ends or the input limit is reached. Commands already in flight are drained and acknowledged. Compare each client’s `submittedInputs` with `acknowledgedInputs`. Room-level `inputTicks` measures the shared input horizon.

- The grid run returns the same timing, traffic, client and link fields as the team workload. Rates include all seats, even those eliminated. `traffic.peakOneSecondDownKbps` is the largest 30-tick rolling sum of snapshot bits divided by 1000. It includes initial baselines in the first window and is null for runs shorter than one second.
- `interest` reports mean and peak opponent counts for living observers, membership entries and exits after spawn, and records excluded relative to all living pairs. These counts cover authoritative views before network impairment, including tick zero and drain. They differ from delivered bytes.
- Each benchmark row also includes `broadcast`, a separate control with the same delta encoder and no range filter for living observers. `interest.bandwidthSavingsPct` compares delivered snapshot bytes with that control. `traffic.snapshotSavingsPct` instead compares deltas with full snapshots of the same selected views.
- The `continuous` control uses the grid but keeps every client sending, including neutral commands after elimination, and schedules snapshots every tick. `idleSnapshots.framedSavingsPct` compares total application and WebSocket header bytes against this control, including baselines and final drain. This combines the effect of ceasing commands with reducing updates. `idleSnapshots.skipped` counts unused snapshot opportunities before network simulation. `activeStateHash` must agree through the last input tick. Drain lengths can differ. The broadcast and normal grid runs also compare the full history through drain.
- The verifier compares the spatial grid with an exhaustive distance check each tick. It checks actor identities and values, each decoded private view, acknowledgements and traffic. `inputHash` covers each sender ID and ordered binary command. `stateHash` covers the global header and all local actor records every tick. Paired runs must match both hashes. These checks and client work run outside `performance.stepUs`.
- The accelerated benchmark uses simulated message faults above TCP. It excludes connection setup, browser rendering, TCP/IP overhead and transport retransmissions. It does not measure WAN capacity or concurrent rooms. Compare repeated runs on the same machine and workload.
