# Build a new multiplayer game

Start from a game idea in a new directory. The CLI runs a server on the developer's computer. The game supplies the rules and the browser interface. No cloud account or payment is required.

**For coding agents** treat the requested player count as a starting capacity. A request for 6v6 must work with one human, two friends or twelve humans, and remain resizable later. Keep the roster dynamic through every customization. Before handoff, demonstrate a second capacity in a disposable copy, run the game tests there and leave the original at the requested size. Preserve mouse and touch controls, the shared transport and Invite friends. Exercise two players, scoring and seat recovery. Finish with the offline Cloud check below. Offer to publish when ready. Only run a real upload if the developer authorizes it. Never put private links, login codes or terminal codes in your report.

## Prompt for a coding agent

```text
Build an original fast-paced 6v6 browser FPS with Robio. Follow the new-game guide at https://www.robio.io/llms.txt. Make it playable immediately with bots and let friends join. Give it its own arena, gameplay and visual identity. Verify the result with two browser clients and show me how to play locally and on Wi-Fi.
```

## Install and create

Use Robio 0.2.0 or newer for this workflow. The default 60 Hz FPS includes an offline Rust/WASM worker. Players open a browser. Local play needs the CLI and a browser on macOS or Linux (including WSL). npm installation requires Node.js 20+. Browser validation also needs Chrome or Chromium in /Applications on macOS or /usr/bin on Linux and access to loopback sockets. The optional `--template fps-python` starter and other Python games require Python 3.9+.

```sh
robio --version
robio doctor --json
robio docs new-game
```

If Robio is missing or older, install the current release and check the version again.

```sh
npm install -g @robioio/robio
robio --version
robio doctor --json
```

Use the installed guide and the generated AGENTS.md for this version. If the available release is older, use its guide and report the missing features. Do not assume a source checkout or a newer website matches the installed CLI.

Check `capabilities.schema` is 1, `wasm` is true for the default FPS and `validationPolicy` is `robio-e2e-v2`. Look for `browserLan` before sharing direct links and `nativeProtocol` 2 before using [native crossplay](native.md). These fields describe the CLI. A successful doctor result and `browserValidation.detected` only describe setup. Require actual validation below before claiming coverage.

For a team shooter, choose an unused directory. Skip creation if you are already in the generated game.

```sh
robio new arena --template fps --players 12
cd arena
```

Choose `fps` for a flexible team shooter, `cards` for private turns, `duel` for two real-time players, `heroes` for voting and roles or `royale` for a large arena. The FPS templates accept a starting capacity. `fluxyard` is an alias for `fps`. Use `--hz 30` through `--hz 128` for local WASM games. Keep the default 60 Hz for Cloud. See [game examples](catalog.md) for more starters.

For a custom WASM command or private inventory, Robio 0.2.0 provides `robio new range --template loadout`. This small example needs the managed compiler on first creation. See [custom WASM games](layout.md#custom-wasm-games) and [generate Rust and TypeScript codecs](layout.md#generate-rust-and-typescript-codecs). Use `robio generate --out sdk` for either starter.

## Make it your own

Read AGENTS.md and the files in this directory. Create a distinct game matching the request. A renamed template alone is unfinished.

- **game.rs** owns the simulation, scoring, collisions, cooldowns, spawn points and per-seat views. Accept intent from the assigned player. Validate it on the server. Keep all state needed after a restart in the checkpoint. Use the configured rate for timing. After changing this file run `robio wasm-build` before testing. The first rebuild retrieves a pinned compiler into a private cache. No Cargo project or manual toolchain setup is needed. Only compile trusted sources. Keep the single-file design with no imports. The default FPS uses a shared public view. For ABI 2, return one private view per seat. Cloud receives the compiled game.wasm. Keep secrets and hidden per-player state out of the shared view. Python starters use game.py instead.
- **client.html** draws the game and captures input. Edit controls, HUD, effects, camera and prediction here. Keep prediction in sync with server movement. The included browser transport handles WebSockets, acknowledgements and reconnects. Keep that code intact unless the protocol changes.
- **robio.json** declares the worker, seat limit, simulation rate, binary layout and public assets. On Python projects use `workerFiles` for extra server dependencies and include them in `checkpoint.files`. Repeat `--include relative/path` for each extra dependency in preflight and publish. Put browser assets under assets/ and list them in `assets`. Use relative paths.
- **scenario.json** contains deterministic actions and expected player views. Add cases for your mechanics, a valid action, an invalid or stale action and a result. Check expected outcomes independently. Include both teams. Preserve offline play.

The FPS starter uses protocol 2 at 60 Hz by default. Input is three bytes, a button mask then a little-endian 16-bit life number. Buttons are forward 1, back 2, left turn 4, right turn 8, fire 16 and strafe 32 or 64. Each ten-byte pose has two unsigned 16-bit coordinates, a 16-bit heading, one health byte, a 16-bit score and one cooldown byte. All poses precede the life counters and objective block. Keep the wire format when changing visuals or tuning gameplay.

For wire changes read `robio docs live`, `robio docs layout` and `robio codec --kind view --json`. The combined reference from `robio docs protocol --json` uses `live` for the game protocol, `simulator` for the offline simulator and `protocol` for a version number. Update both ends before refreshing the contract marker. Use `robio transport --out transport-new.js` for a new transport and replace the actual inline transport. Keep your own client code. See [payload layouts](layout.md).

## Capacity and bots

For FPS, 12 is the **maximum** for a 6v6 room. Start alone, join in progress and leave empty slots to bots. New WASM games use presence to keep silent players in control and wait three seconds after a disconnect before allowing takeover. Preserve `presence` when editing the game. Remove `--fill` from the worker command to disable bot input. Odd capacities give blue one extra slot. To change capacity for the next room, stop the server and run

```sh
robio resize --players 16
robio preflight
```

Use 2 to 128 total seats. Resize keeps the generated FPS layout in sync with the worker and browser. It preserves gameplay edits. For custom scenarios or wire layouts, supply matching assertions with `--scenario FILE` as shown below. If you still use the standard layout and clock, `--reset-scenario` can restore the supplied fixture instead. Both options back up a modified scenario. Adapt the assertions to the new roster and your rules before trusting the results. Start a fresh room and issue new invitations after resizing. Benchmark large matches on the target hardware.

### Keep a custom game resizable

- Read the generated `--players` value in the worker. Generate spawn positions, bot state, team sizes, player arrays and binary packing from it. The browser must derive the seat count from the view or send it explicitly. Avoid fixed offsets after variable-length arrays.
- Retain `perSeat` on every per-player field in robio.json. It is the number of elements for one player. For example, a one-byte ammo value per player starts as `{"name":"ammo","type":"u8","count":12,"perSeat":1}`. The CLI checks that count equals capacity times perSeat. Keep global fields independent.
- Write a small scenario generator accepting a capacity and output path. Generate assertions for a new capacity without changing the current project. Run `robio resize --players 8 --scenario eight.json` from the game directory with that file. This updates the worker argument, seat limit, field counts and inline contract marker. Robio validates the new fixture shape and saves the old custom scenario before installing the replacement. The CLI cannot rewrite game-specific logic or offsets.
- Test both sizes with real inputs. Leave a repeatable resize command in README.md. For a local human playtest always give the developer a one-command launch.

## Verify before handing off

Robio 0.2.0 includes `robio conformance --json` for independent protocol checks. Keep `requireContract`, `layout.input` and `layout.view` current. The WASM FPS uses three input bytes. Forward and fire default to W and Space. For remapped or custom actions declare `bindings` in robio.json with the key code and complete press and release bytes. Each press must have an observable effect compared with neutral input. Edited games with browser bindings need Chrome or Chromium for validation. Run `robio docs conformance` or see [custom games and the evidence fields](conformance.md). `protocol-only` and `server-only` do not establish browser functionality.

```sh
robio check
robio test
robio test --wire
robio preflight
robio validate --json
```

Require a successful exit and `verified: true` before claiming browser coverage. Run `robio docs validation` for the custom gameplay specification, required touch control and visible opponent result. Fix any missing coverage. Only the service can issue its own hosted verification.

Use `--json` for automation. Compare the test view hashes and confirm recovery and replay. Run `robio load --ticks 300` on a real-time game. The starter tests only cover the supplied example. Validate your own mechanics and original interface.

Run `robio play --json` from a trusted game and use the ready event’s `client` URL in two fresh browser contexts. The `url` field points to the WebSocket endpoint. Check opposing teams, movement, damage, scoring, reload and seat recovery. Stop test processes. Keep invitations and room keys private. Tell the developer what you tested and include the controls and these launch instructions in the game README.

## Play locally and invite a friend

Run `robio play` to open the local game. Use `--no-open` to print the private link instead. For the FPS starter, use WASD, click the arena for mouse aim and hold the left button to fire. Arrow keys and Space also work. On touchscreens move with the left stick, drag to turn and hold FIRE. Press Ctrl-C to stop.

For a temporary match on trusted Wi-Fi, use `robio play --lan`. Only the developer runs Robio. Friends open the **Friends** link or scan the QR under **Invite friends**. Add `--copy` to copy the link. With `--json`, privately share only `lanClient`. Keep `client` and the rest of the readiness event private. No internet, account, installation or certificate setup is needed on a guest device. Keep the host running. Guests reload the same tab to resume. Ctrl-C ends the room.

Direct HTTP and WebSocket traffic is unencrypted. Use a network where you trust the other participants and operator. For encrypted offline play run `robio play --lan --pinned --copy`. Guests with Robio installed run `robio join --open` and paste the shared code. Version 0.1.9 uses that flow with `--lan` alone. To persist a room use [durable hosting](live.md#drop-in-play).

No port forwarding is needed between reachable peers on the same LAN. Allow the displayed TCP port on the private network. If more than one interface is listed, add `--bind` with the host's private IPv4 address. Guest Wi-Fi isolation can block peers. For browser links see [LAN troubleshooting](troubleshooting.md#the-second-device-cannot-join). Only the pinned mode uses `robio join --check`.

For a browser-only guest on another network, use a reachable host, matching DNS and trusted TLS. See [self-hosting](self-host.md) for port forwarding, public endpoints and verification. The local play link works only on the host. Never bypass browser certificate warnings.

## Robio Cloud private preview

The free [Cloud dashboard](https://cloud.robio.io/) is invitation-only. Friends join from a browser without accounts. Local games and LAN invitations work without an account. Run these commands in a trusted project. Check `robio deploy --help` first. Hosted verification requires a compatible Cloud service.

```sh
robio deploy --check
```

This packages and checks the server and browser files locally. It creates a local signing identity on first use. The preview supports compiled Robio WASM and Python game.py with protocol 2, contract checks, 2–16 seats, up to 60 Hz and 36 MiB per deployment. Larger games can still run locally. Each developer gets three releases, two active rooms, ten total room hours and 1 GiB of counted traffic. Ten rooms are shared across the preview. There are no paid overages.

**Publish only with permission** from the game directory.

```sh
robio deploy
```

The command checks the game locally and opens your browser. No separate login command, credit card or infrastructure credentials are required. The game files stay local until you approve. Use `--no-open` to open the printed URL manually.

1. **First time** — Enter your invited email and the eight-digit code sent to your inbox. This creates your account. A signed-in browser goes straight to the approval. If you haven't been invited, choose **Request access** on the updated dashboard or [request a place](https://cloud.robio.io/#access). This ends the command without uploading. Continue playing locally. If invited, run `robio deploy` again.
2. **Approve once** — Check your account, project name, hosting destination and whether this updates a game. Enter the separate terminal code in the browser. Both codes expire after five minutes. Approve only a command you started. Each approval authorizes one signed upload. Keep the terminal open until Cloud confirms startup.
3. **Share** — Send the full private game link, or use the dashboard QR. With Robio 0.2.0, `robio deploy --copy` also copies that link. Keep it out of logs and public posts.

The folder name identifies your game. Robio 0.2.0 lowercases it, replaces spaces and underscores with hyphens and prefixes short or number-leading names with `game-`. For example, `6v6 Arena` becomes `game-6v6-arena`. If another folder resolves to the same project, cancel and use `--cloud arena-two` for a separate game. Use that same name on future deployments. Use `--endpoint` only for a trusted alternate preview.

To update, rerun the command in the same folder and approve the update. Existing matches continue. To undo a bad update, choose **Roll back** on the earlier release in the dashboard and confirm. Open your reusable link in a fresh browser tab to check the result. Keep at least one known working release. For full quotas, see [publishing recovery](troubleshooting.md#publishing-to-robio-cloud).

Anyone with the private link can start the current release and use your allowance. The room sleeps after five empty minutes or ends after one hour. Open the same game link to start again. Publishing an update keeps that link. Stop hosting or pause to revoke access. Replacing a link leaves existing players in their match. **Invite friends** in the game shares only the current match. The address bar hides its credentials. For blocked connections, try a different trusted network allowing TLS ports 12400–12432. If the previous CLI or host returns only a match link, restart in the dashboard and send the fresh link when it expires.

For server-only hosting use `robio deploy --cloud arena --server-only --site https://game.example.com --out ../arena-release`. Serve only `../arena-release/external/` on that exact HTTPS origin. Update this external site whenever switching releases. Keep the server bundle private. The client must allow the WSS origin in its connection policy.

## Prepare a reviewed deployment

Use offline deployment staging to prepare a release for your own infrastructure. Run `robio setup` once to create a local signing key. Run `robio preflight` on your trusted game before packaging it. Assign a dedicated HTTPS site origin and the matching room slot.

```sh
robio deploy . --site https://arena.games.example.com --room https://room.example.com:8443 --out ../arena-release --json
```

For [native and browser crossplay](native.md), keep the same worker and use the default Cloud deployment. Run `robio generate --out ../arena-sdk` for the native app. Use `robio deploy --native` only when publishing a managed room with no browser site. The CLI checks the service's verification policy before uploading.

For your own web host, add `--server-only` and serve just the resulting `external/` directory at the root of your HTTPS site. For a self-hosted native server export, use `robio deploy . --server-only --out ../native-release` without either origin. Keep the entire output directory private except the designated static files.

The portable bundle contains a `hosting.json` manifest with `target` set to `portable`. With the explicit `--out` and origins above, the command runs the packaged game scenario and writes files locally. It does not create a URL, upload, provision or charge. An operator must approve the build, configure the room and deploy the static files. The generated transport uses the selected WSS room. Custom clients must implement that connection themselves. Use a private invitation from the running room to play. Keep the signing key, game worker, invitations and credentials off the web host.

Robio packages assets and uploads games in Rust. HTTPS uses the operating system’s trusted certificates. If publication fails during certificate verification, check your system clock, trust store and any custom `SSL_CERT_FILE` or `SSL_CERT_DIR` settings. Install esbuild on PATH for automatic script and style minification. Use `--no-optimize` to preserve source assets while still binding the generated client to the room. Declare public resources in `assets` and use plain relative paths like `assets/arena.png`. The hosted route rejects query strings.
