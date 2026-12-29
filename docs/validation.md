# Local validation and deployment limits

Use a dedicated directory for test runs. These checks exercise the Robio CLI and bundled rules on one computer. Before accepting a build, run the same checks on the target hardware with your game, its client and representative inputs.

## Full browser validation

Robio 0.2.0 includes the Rust verifier. Run it in a trusted project with Chrome or Chromium installed under /Applications on macOS or /usr/bin on Linux. Allow local loopback sockets. A fresh FPS includes its gameplay specification. Loadout uses the managed compiler on its first build.

```sh
robio validate --json
```

This creates a temporary signed release with a disposable identity. It runs protocol conformance, checks the scenario directly and over the wire, and starts two clean Chromium profiles. One uses desktop keys, the other emulates touch. The verifier observes binary frames, server acknowledgements, reconstructed views and the opponent's visible result through the browser debugging pipe. It reloads each client, checks seat continuity and ticket rotation, and requires new acknowledged input on both connections. No game-supplied test script or saved pass can authorize this run.

A third clean browser plays a separate match against the [native Rust SDK](native.md). The gate requires distinct seats, each action's effect on the opposite player, two ticket rotations, new acknowledged inputs and exact agreement with each seat's private authoritative state. It runs every remaining worker tick without wall-clock sleeps, coalescing idle displays. A terminal match must deliver matching finish notices. Continuous games use a common snapshot boundary. The report records this as `checks.crossplay`. Its `snapshotsCompared` counter includes both seats for each delivered update during completion.

Use `robio validate --native` to stage a signed server without browser files. It requires the same game, protocol, privacy, recovery and performance checks with two native players. Its report must say `native-native` with a null browser pair. A hosted browser release requires `browser-native` and both desktop and touch evidence. The verifier selects the required mode from the approved package type. A supplied report cannot grant coverage.

For the exact room-bound page and optimized assets use `robio deploy --check --json`. To retest a portable hosted deployment use `robio validate --bundle path/to/bundle --json`. A bundle contains hosting.json, server/ and public/. Validation uses loopback with the deployment's room host routed to the test room. It does not contact a hosting provider. A successful run reports `ok: true`, `verified: true`, policy `robio-e2e-v2`, an empty missing list, checks and a release identity. Identity covers the verifier executable, policy, signer, signed release, contract, configuration, origins and the complete file inventories. A fresh temporary signing key changes the release ID. An old identity can reveal drift but cannot grant a pass.

| JSON diagnostic | What to inspect |
| --- | --- |
| coverage_missing | Read missing. Provide a checked multiplayer layout, client, controls, scenario and gameplay specification. |
| E2E001 | Check signed files, asset inventory, room binding and protocol conformance. |
| E2E002 | Supply scenario.json with an action and expectations for both seats on that tick. Direct and reconstructed views must agree. |
| E2E003 | Compare declared private fields after a real action and a neutral command. Only the acting seat may change those fields. |
| E2E004 | Check the actual keyboard and touch commands, acknowledgements, opponent snapshot and visible HUD or movement. |
| E2E005 | Check reload, seat restoration, rotated credentials and input after rejoining. |
| E2E006 | Check delivery, retries and p95 step time under the fixed simulated link. |
| E2E007 | Check signed TLS host restart, durable replay, input and ticket recovery. |
| E2E008 | Check the finish condition, result and rejection of late input. |
| E2E009 | Check both clients’ joins, opponent effects, resumed inputs, final views and terminal notices. |

The load probe sends neutral traffic for 120 ticks at full capacity with seed 42, 120 ms round-trip latency, 20 ms jitter, 5% loss and 10% reordering. It requires an actual retry, all inputs acknowledged and every delivered view verified. The run must acknowledge 120 commands per seat. The p95 acknowledgement budget is 500 ms plus eight ticks rounded up to whole milliseconds. The p95 server step must fit one tick. `--max-p95-us` can tighten that limit. This is a separate simulated network run. Browser sessions use real loopback. A continuous game reports continuous completion coverage. A game with finishWhen must finish within 90 seconds of simulated neutral play. The WASM FPS must draw at 90 seconds and the Python FPS at 60.

### Custom gameplay specification

The FPS and Loadout checks are built in. Add cases in scenario.json for those profiles and leave the validation property unset. Loadout verifies private weapon and ammo, and visible opponent jumps. Other games can declare a transition in robio.json alongside [checked bindings](conformance.md). For example, a selection game might show an opponent's public signal while keeping ammunition private.

```json
{
  "validation": {
    "action": "KeyQ", "field": "signal", "before": 1, "after": 2,
    "outputId": "signal", "touchId": "select", "privateFields": ["ammo"]
  }
}
```

The action names a keyboard binding. Give its touch control the HTML id select. Each opponent must see their own signal field change from 1 to 2 when the other player acts. Use a scalar in the fixed part of layout.view. Render just its number as visible text in the element with id signal. Its screen region must change. Declare each private fixed field, including arrays, and exercise each through the bindings. Use an empty list for fully shared views. Scenarios still need explicit expected bytes. No assertion can infer undeclared secrets or the full rules of a new game. Canvas-only effects and other unsupported interactions need additional verifier support before they can earn this coverage.

Treat a nonzero exit or absent verification as a failed gate. Hosted deployment checks the staged files before requesting approval and again after final room binding. The corresponding service must rerun the verifier on the upload and pin its own evidence. A standalone server, external site or offline export with missing coverage has no verified browser result. Anyone controlling a local executable can modify it. Only a trusted service can enforce hosted publication independently of the uploader.

## Protocol conformance

See [protocol conformance v1](conformance.md) for custom bindings, the worker profile, evidence fields and the independent Rust model. Older 0.1.9 downloads predate this policy.

## FPS conformance v1

In a WASM FPS project created with Robio 0.2.0, run `robio conformance --json` to exercise the required checks independently of `scenario.json`. Run only trusted games locally. Robio starts temporary workers and, when required, opens the client in a disposable browser profile.

| Failure | Required check |
| --- | --- |
| FPS001 | The ABI 1 FPS adapter accepts exactly three fixed input bytes. Use a button mask followed by a little-endian 16-bit life number and enable contract checks. Updating a contract marker cannot extend the adapter. |
| FPS002 | All seats join, send commands, reconstruct snapshots and receive acknowledgements. A second worker resumes from a checkpoint and reproduces subsequent views. The shipped module must also match the built-in gameplay trace. |
| FPS003 | A changed browser game must join the expected room, send neutral input, press and release the forward and fire keys, and receive acknowledgements for the expected commands. Install Chrome on macOS or Chrome or Chromium under /usr/bin on Linux. Missing evidence fails the check. |

The JSON report distinguishes `bundled` (the exact shipped client, module and standard contract with no extra assets, covered by browser CI), `controls-passed` (an observed browser run) and `server-only` (no browser verified). A null gameplay reference means the worker has custom rules. Add game-specific scenarios and exercise two players. Passing these checks alone does not establish visual correctness, touch controls or custom gameplay semantics.

`robio check` performs static validation. `robio test --wire`, `robio preflight`, signed exports with `robio publish --out` and deployment staging apply the required checks to WASM projects. `robio deploy --check` also exercises the staged, room-bound client after optimization. No game option skips a required check. Keep using the normal project-specific tests as well. The worker profile runs for Python and native server programs too. A browser profile cannot test a native application.

## Test local browser recovery

Build the release CLI, then run these checks with Chrome installed. Set `CHROME` to the executable if needed. Add `--isolate` on a supported host.

```sh
node tests/group_browser.mjs --dev
node tests/group_browser.mjs --dev --fps
```

Both tests use a disposable profile, two tabs, a lost Welcome and an actual server. Cards checks private bids, the full-room message, a reload while a different slot is free, simultaneous recovery after a browser restart, the joint reveal and rejection of swapped encrypted records. Heroes checks both role choices and a Payload vote in the background tab, then rejoins the ongoing match under 120 ms RTT, 20 ms jitter, 5% loss and 10% reordering. The server stays up. Use the durable host checks for server restart. For coverage across all 100 mechanics see [Play the catalog in Chrome](catalog.md#play-the-catalog-in-chrome).

## Test idle players

Run `robio benchmark --example royale --seed 42 --json` and inspect `idleSnapshots`, `continuous` and `assertions.sameActiveWorldAsContinuous`. Both workloads use spatial filtering. Compare total framed bytes for the same active match. The control sends commands and schedules views for everyone through elimination. See [workload definitions](live.md#workload-and-metrics).

To repeat the comparison across ten spawn and network seeds, build the release CLI and run `python3 tests/royale_matrix.py > royale-report.json`. Select a smaller set with `--seeds 42 71`. The report checks player acknowledgements, spatial and continuous controls, and framed byte counts. Its summary gives minimum, median and maximum percentage saved by network profile, the highest per-run p95 server step in microseconds and the number of over-budget steps. Run on an unloaded machine for timing comparisons. A simulated step measurement excludes the client harness and verification.

For a hosted browser test run `node tests/group_browser.mjs --royale --isolate`. This uses a local TLS host and player relay, one Chrome player and practice bots. With every simulated first transmission lost and the host idle timeout set to four seconds, it checks elimination, absence of opponents and further gameplay input, final result, nine additional seconds of connectivity with no new snapshots, game ticks, worker or journal growth, reloading the result, same-socket rematch and independent journal replay. Remove `--isolate` if testing on an unconfined host with trusted code.

Run `cargo test --offline --locked --test players terminal_commit` to complete a TLS match with extra commands queued, deliver a late input, crash the host, audit an encrypted backup, resume the last committed private state and start a rematch. The test checks the acknowledgement and preserved presence mask.

The Rust test `cargo test --offline --locked --test load idle_updates` uses a different two-player protocol and verifies the exact count of withheld updates for each recipient, including an acknowledgement, a changing result and a return to active play during the interval.

## Check a release in one command

Use a trusted project with a `scenario.json` containing at least one expected private view. From the project or its engine checkout with a `robio-game` sidecar, run

```sh
robio preflight --json
```

Preflight executes game code with the host's reduced worker environment. It creates a disposable signed copy, local TLS listener, invitations and a private match log in a temporary directory. It generates a temporary signing key in memory. No developer account, persistent identity, hosting service or network subscription is needed. The listener binds to loopback. By default the game itself runs with your user privileges and can access the filesystem or network. Check unfamiliar code before execution.

| Stage | Verified behavior |
| --- | --- |
| `project` | Load the manifest and executable. Require a scenario. Reject continuous-game performance limits on v1. |
| `package` | Copy the selected dependencies, run the staged scenario, check expected private views and file integrity, sign and verify the build. |
| `wire` | Run the same scenario through one real WebSocket per seat. Compare private view hashes across all seats and ticks to the direct run. If checkpoints are enabled, resume a second worker at the midpoint and compare continued play. |
| `load` | For a continuous v2 game with a positive final tick, use the full input schedule once with seed 42, 120 ms RTT, 20 ms jitter, 5% loss and 10% reordering. Check delivered views, acknowledgements, traffic and supplied limits. A v1 game skips this stage. |
| `host` | Launch a local TLS host pinned to the signer and release. Check the client bundle if present, claim one seat with confirmation, submit the first available scenario action and check its acknowledgement. Stop the host, reopen the same durable room, recheck the original invitation and resume with a rotated ticket. Independently replay both stopped journals and compare hashes, ticks, access counts and acknowledgements. |
| `integrity` | Verify the same signed file set after all game executions. |
| `install` | With `--out`, move only the tested game into a new destination. Leave existing files alone. |

For a v2 project, an example CI check with explicit ceilings is

```sh
robio preflight arena --max-p95-us 16000 --max-down-kbps 3000 --max-worker-rss-mib 256 --json
```

These are example ceilings for measured p95 step time, mean aggregate snapshot payload rate and sampled game process memory. Set them from your own requirements. Fast scenarios may send few inputs. An acknowledgement records delivery to the game. It does not prove that the game accepted the action as legal. Use scenario expectations to test player-visible outcomes. The impaired run measures delivery and skips exact expected outcomes. Check `warnings` and `scenario.seatsWithExpectations` for gaps. This command does not render a client, verify arbitrary game rules, or measure sustained capacity or LAN reachability.

Use `--include PATH` for each extra dependency. For example, after `python3 examples/ready/build.py lobby` run `robio preflight lobby --include ready-game --include game.rs`. For a kept build, add `--out lobby-release`. This uses the persistent local signing key and can create it at the signing stage, even if a later check fails. The output directory appears only on success. Ordinary exits remove the staging area. Process termination by force can leave a private `.robio-build-*` directory. Protect and review it before cleanup.

With `--json`, require exit status zero and `ok: true`. On failure inspect `failedStage`, `message` and `load.violations` when present. On success the default `next` array proposes a kept build with the same extra files and performance limits. With `--out`, `next` starts a loopback host pinned to the exact build. For a build with a browser client, `playNext` also enables [the local player](live.md#play-on-the-host). Pass arrays directly without a shell. The report excludes invitations, raw private views and tickets. Game diagnostics can still appear on stderr.

## Test worker isolation

Read the [platform requirements](self-host.md#isolate-the-game-worker) first. Use a release build and a non-root account on each intended deployment OS. Run from the checkout with a trusted system Python and Rust compiler.

```sh
python3 -B tests/isolation.py
python3 -B tests/preflight.py --all --isolate
python3 -B tests/chrome.py --host-plays --forward --isolate
ROBIO_ISOLATE=1 ROBIO_RELAY_FORWARD=1 node --experimental-websocket tests/relay_stress.mjs
```

The first check uses dummy private files and a disposable loopback listener. The game must read its approved map and fail to read unrelated file contents, create files or reach the listener. It repeats checks through replay, encrypted restore and supervised replacement, checks file validation and runs a native Rust game. The second runs release checks for all 107 starters. The final two require Chrome and Node respectively. They exercise browser recovery and a 100-player relay restart. These checks cover the worker only. They cannot establish safe execution of arbitrary third-party code. A launcher discovered by `doctor` can still fail under a container, restricted kernel policy or outer sandbox. Keep the restrictions in place and use a compatible runner.

## Choose a test

| Question | Command | What it checks |
| --- | --- | --- |
| Does a local project have working prerequisites? | `robio doctor arena --json` | Manifest, executable and project limits, without starting the game |
| Can an interrupted handshake recover? | `cargo test --offline --locked --test host -- lost_welcome ticket_confirmation lost_confirmation` | Lose Welcome, interrupt confirmation, expire or revoke an invitation and verify the latest baseline. The Node suite also exercises automatic retries through both guest and mutual TLS relays |
| Can a host crash preserve private seats? | `cargo test --offline --locked --test players durable` | Kill a host before confirmation, recover a private hand, enforce revocation, rotation, roster and expiry, reject stale or damaged records. The Node test also restarts a signed Heroes room with two clients. |
| Do saved games preserve private information and rewind history? | `robio test arena --wire --checkpoint-at 1 --json` | Compare all private views after restoring at tick 1 with uninterrupted play. The scenario must continue after that tick. |
| Can a full room reconnect? | `cargo test --offline --locked --release --test players durable_royale -- --ignored --nocapture` | Open 100 TLS seats in eight lanes, collect all ACKs, kill and reopen the host, rotate every ticket, check restored sequences and replay. Timings include host startup. |
| Can a stale client reserve a seat? | `cargo test --locked --offline contract` | Check layout changes, strict admission and resume, mixed-mode pool selection and journal compatibility. The browser suite checks stale tabs. |
| Does each player see the intended state? | `robio test arena --wire --json` | Scenario expectations and reconstruction of per-seat views through real WebSockets |
| How does this game handle delayed input? | `robio load arena --ticks 600 --rtt-ms 120 --jitter-ms 20 --loss-pct 5 --json` | Repeated input schedule, ACKs, delivered private views, server timings and bytes for a v2 project |
| Can a CI job enforce a budget? | `robio load arena --ticks 600 --max-p95-us 16000 --max-down-kbps 3000 --max-worker-rss-mib 256 --json` | Example limits for p95 server work, mean aggregate snapshot traffic and sampled worker memory. Set budgets for your game |
| What does each example exercise? | `robio lab --list --json` | Requirements and labels for 100 focused multiplayer mechanics |
| Does the catalog actually work? | `robio lab --json` | Handwritten expectations and matching direct and socket trajectory hashes |
| Is interest filtering correct? | `robio benchmark --example royale --json` | 100 clients on three profiles against a matched broadcast control, validating visibility and comparing traffic |
| Can a multi-file client ship safely? | `cargo test --locked --offline assets` | Check explicit paths, signed inclusion, tampering, snapshots and private file exclusion. The Node suite also exercises the pinned relay |
| Do host budgets preserve committed views? | `cargo test --offline --locked --test players interrupted_steps` | Interrupt a partially written hand with a step timeout or an extra helper. Verify exactly one commit, the restart limit and the next process restart. |
| Are helpers cleaned up on worker failures? | `cargo test --offline --locked --test workers` | Two independent hosts, a worker crash, a failed initialization, descriptor inheritance, helper CPU and memory breaches in idle rooms and OS limits on replacement |
| Do closed matches enforce seat assignments? | `cargo test --locked --offline --test players -- --include-ignored` | Test copied invitations, anonymous clients, relay resumption, conflicting restores and 128 distinct authenticated connections |
| Can pooled groups recover? | `cargo test --offline --locked --test players -- durable_party durable_pool` | Recover reservations and refusals after restart, keep revoked seats private, simulate a failed checkpoint with 128 seats and check a torn release |
| Can a lost reply reserve a second party? | `cargo test --locked --offline --test host` | Drop an operator connection, repeat requests concurrently, reopen an earlier pool, release unused seats, race private directory exports and verify 100 distinct seat files |
| Is a running host keeping up? | `robio room status match.robio-invites.json --json` | Occupancy, late loops, recent timings, cumulative traffic, input rejections, timeouts, worker restarts and journal capacity |

The team examples check a shared view for all 12 players with `expectAll`. The Battle Royale scenario uses per-seat `expect` arrays at ticks 1, 6 and 11. Players move apart or together, then return. A separate all-pairs distance calculation in `tests/royale_rules.py` checks all 300 expected views against the 800-unit sight radius. Use `robio test arena --wire --checkpoint-at 5 --json` on a new Royale starter to exercise visibility changes across a restart of the game worker.

The runtime cannot determine which game facts should be secret. Include opposing seats in scenario assertions. Keep the expected bytes and any failing reports private. A matching hash proves the tested executions agreed. Both executions can still implement the same incorrect rule.

## Reproduce the wider checks

Run from the source checkout with a release build, Python 3.9+, Node 22.4+ and working loopback networking. See [Contributing](../CONTRIBUTING.md) for toolchain and descriptor requirements. Use the `ROBIO` environment variable to select a binary for the Python matrix and Node browser tests.

```sh
cargo test --locked --offline --release -- --include-ignored
ROBIO=target/release/robio node --experimental-websocket --test tests/browser.mjs
node --experimental-websocket tests/lab_play.mjs --all
python3 tests/lab_stress.py --rounds 10000 --seed 42 --checkpoints
python3 tests/network_matrix.py --random 92 --ticks 1200 --seed 42
python3 tests/seat_codes.py --full-room
python3 tests/preflight.py --all
python3 tests/release_matrix.py --all
python3 tests/party_stress.py --restart --rounds 10
```

* The lab play test starts a durable host with `--play` for each game and checks the generated page and button handlers over real WebSockets. Each additional seat uses its own temporary profile and pinned invitation. Node provides a simulated DOM. The test compares private bytes, available actions and terminal results for every player, closes the host through stdin, and independently replays the journal. Timed games use 120 ms RTT, 20 ms jitter, 5% loss and 10% reordering. Malformed inputs and disabled moves belong to the direct scenarios. The browser test plays the simultaneous contest in `claim` as separate moves since independently arriving clicks can reach different server steps.
* The rule stress test runs 10,000 trials per mechanic in Python. A trial stops after 128 decisions. It checks invariants including turn ownership, malformed orders, private submissions and immutable results. A cutoff means no outcome was reached within the test window. Report cutoffs separately from completed games.
* The network matrix uses eight boundary cases plus 92 generated profiles for each of eight workloads. The workloads are the duel, three team modes, their three Heroes variants and Battle Royale. The duel records and replays a disconnect. Other workloads run twice at up to 1,200 input ticks, compare state, outcomes and traffic, and require verified acknowledgements and private views. Timing and snapshot byte totals in the report count the first run only.
* Impairments alter application delivery on loopback. Delay is capped at one second in each direction. A 100% loss setting drops first attempts. Reliable messages retry and protected snapshots permit eventual recovery. This does not simulate an indefinitely severed connection, real TCP head-of-line blocking or internet congestion.
* The terminal test checks hidden code entry and echo restoration after success, malformed input and interruption. With `--full-room`, it also reserves 100 Battle Royale seats and checks every invitation on six concurrent CLI workers before and after a restart. It compares journal bytes, checks that no seat was claimed and releases all 100 seats together. This measures admission checks only. The release matrix checks a code over TLS on each host launch, including after a durable reservation is restored.
* The release matrix creates temporary identities and fresh projects. All hosts run with group monitoring enabled. For every exported scenario it checks that the second worker resumed at the midpoint, returned a bounded checkpoint size and matched every subsequent private view. It checks that each game has a distinct contract ID, tracks the same ID through the browser, release, invitations and host status, compares direct and socket scenarios, exports, pins the developer and exact build, starts separate TLS hosts in sequence, verifies the served page and checks operator status. Before each reopen, it creates an encrypted backup, moves the original directory aside, restores to a new directory and compares the full replay reports. The complete run checks 214 restores. It revokes a seat, reopens the room, verifies its certificate and revocation, reissues access and checks replay. For each game it also starts and reopens a pool, exports a full party, retries after restart, compares every exported file byte for byte, releases all unclaimed seats and verifies the journal. It never uploads. These 107 starters are seven main examples and 100 short rule examples, all using the same runtime. The native Rust ready room is tested separately.
* The party stress test uses twelve concurrent CLI workers. With `--restart` it restarts every room twice per round, after reservations and again after release. It retries both accepted and refused requests, checks disjoint team assignments and confirms no seats remain held.
* The Node checks run generated client logic with browser APIs mocked for the DOM and drawing. End-to-end tests use real WebSockets. Separate fake-clock tests simulate an unresponsive socket during join and after a v2 baseline. They check retry credentials, unchanged ticks, a fresh baseline after resuming and timer cleanup for event-driven v1. Test actual rendering, keyboard, pointer lock and accessibility separately on the supported browsers.

### Verify shared-code admission

Run from the checkout with a release build and loopback access.

```sh
python3 -B tests/drop_in.py
ROBIO_DROP_IN=1 node --experimental-websocket tests/lab_play.mjs --all
python3 -B tests/chrome.py --drop-in --host-plays --forward
ROBIO_DROP_IN=1 ROBIO_RELAY_FORWARD=1 node --experimental-websocket tests/relay_stress.mjs
```

The first test reserves a protected host seat and assigns the other eleven profiles in a Heroes room. It checks read-only probes, duplicates, capacity, pause, expiry, release, revocation and replay across encrypted restore. The lab run plays every catalog example to a terminal result using one host and one shared code per game. It checks each private view with DOM and drawing stubs. The Chrome test checks real browser claims with a shared invitation and recovers the players after the deadline for new reservations. Omit `--host-plays` to run two guest relays instead. The stress test defaults to 100 independent profiles on one Battle Royale server. It reuses one shared code, requires each player to recover the same seat after host and relay loss, verifies journal counts and compares final replay hashes. Use `ROBIO_RELAY_PLAYERS=8` for a shorter run. Under [worker isolation](#test-worker-isolation) pass `--isolate` to Chrome or set `ROBIO_ISOLATE=1` for the relay run.

These tests use trusted local profiles. A shared code can fill all seats, including through profiles created by the same person. Choose a roster for a closed group.

### Verify rematches

Use the current release build and a trusted checkout. The first command includes the slow receipt-timeout test. For a quick sample omit `--all` from the catalog test and use `ROBIO_RELAY_PLAYERS=8` for the stress tests.

```sh
cargo test --offline --locked --release --test players rematch -- --include-ignored
ROBIO_ISOLATE=1 ROBIO_DROP_IN=1 node --experimental-websocket tests/lab_play.mjs --all --rematch
ROBIO_ISOLATE=1 ROBIO_DROP_IN=1 ROBIO_RELAY_FORWARD=1 node --experimental-websocket tests/relay_stress.mjs --rematch
ROBIO_ISOLATE=1 ROBIO_DROP_IN=1 ROBIO_RELAY_FORWARD=1 node --experimental-websocket tests/relay_stress.mjs --rematch --reconnect
```

The catalog harness plays two complete matches in each room using generated controls and real relays with a simulated DOM. It checks expected private views, button availability, terminal screens and independent replay. The Battle Royale test starts up to 100 separate profiles and kills the host and relays. It restores an encrypted backup, recovers the same players, sends a final burst of commands and switches matches. Every seat must receive a new baseline with acknowledgement zero and then have command one acknowledged. The default rematch uses existing sockets, including a deliberately stale command before each receipt. The `--reconnect` comparison uses flags 3 with groups of up to six simultaneous reconnects from one loopback address. Its elapsed time includes these batches. Status and replay must agree on the match, total ticks, final tick, access records and journal hash.

### Check a shared HTTPS link

Use the release build, OpenSSL and a local Chrome or Chromium executable. Set `CHROME` if needed. Omit `--isolate` to exercise a trusted game worker without OS restrictions.

```sh
node tests/group_browser.mjs --cards --isolate
node tests/group_browser.mjs --domain --isolate
```

The test creates a disposable root, intermediate and two leaf certificates, pins only the two leaf public keys in temporary Chrome profiles and serves the generated game on loopback. A separate TLS client uses just the disposable root to verify both chains and the exact leaf before and after live renewal. One tab reconnects across the handoff. Both seats must survive the next host restart. Run `cargo test --offline --locked --test players tls_` to exercise an enrolled player, rejection of broken replacements, a stale journal, explicit offline renewal and encrypted restore. No guest CLI runs. The cards case uses an IP address and keeps a bid private through a host and browser restart. The DNS case uses localhost, two Heroes players and Payload with 120 ms RTT, 20 ms jitter, 5% loss and 10% reordering. The harness discards the first assignment and the first Welcome for one player and verifies that recovery allocated no extra seat. It also checks a wrong contract, pause, competing tabs, expiry, returning players, a same-socket rematch after expiry, damaged storage, revocation and independent replay. The Heroes test switches from Payload to CTF and then Slayer, checking the roles on the third match. The firstPlayMs field times automated setup through the first concealed bid or acknowledged Payload play, including the intentional admission failures. The card players get fresh hands and keep the new bid private. This covers the direct handshake locally. Test your real certificate chain, routing and browser support from the intended network separately.

### Play with two headless browsers

Run `python3 tests/chrome.py` for a real browser check. The test defaults to Google Chrome on macOS and Chromium on Linux. Set `CHROME` to the path of a trusted compatible executable if needed. It launches two new temporary profiles, keeps the browser sandbox enabled and uses a game on loopback. The test adds a small driver to a disposable copy of Heroes before signing the game. The driver clicks through the role and Payload vote controls and sends keyboard events. Each browser joins via its own enrollment key and invitation code. The test waits for both players' acknowledged commands, restarts the host during play, checks that both seats resumed, kills both relays, closes both browsers and opens new profiles with the original invitation codes. It verifies new acknowledgements and compares the final journal hash, tick count and twelve access records independently. Use `python3 tests/chrome.py --host-plays` to take the host's `playNext` path instead. That test uses `inviteNext` to seat the guest, reopens the local player after a clean stop, then kills the combined host and relay during play and restores an encrypted backup under another profile using the original key file. It checks both seats after reopening without a game cache. Scripted browser events leave physical input, pointer lock, visual quality and accessibility for manual testing.

### Test a forwarded room

```sh
python3 tests/chrome.py --forward
python3 tests/chrome.py --forward --host-plays
ROBIO_RELAY_FORWARD=1 ROBIO_RELAY_PLAYERS=100 node --experimental-websocket tests/relay_stress.mjs
```

The Chrome test advertises an IPv6 loopback endpoint that forwards TCP to an IPv4 loopback listener. It interrupts all forwarded connections during gameplay while leaving the host and local relays alive. It checks that each affected browser reconnects, advances its command acknowledgements and adds exactly one ticket rotation and confirmation. It then runs the normal host and relay restart tests. With `--host-plays` only the guest traverses the forward. The embedded player connects locally. The separate Node run exercises port translation on IPv4, checking three forwarded TLS connections per player per round, then full journal replay. Run these on a machine with enough free file descriptors for the proxy sockets and clients.

These checks verify routing, seat authentication and recovery on one machine. They do not contact a public endpoint. Check the [real player route](self-host.md#host-behind-a-tcp-forward) separately with `robio join --expect-host IP:PORT --check` from the intended network.

### Simulate a silent one-way outage

```sh
node --experimental-websocket tests/silent_route.mjs
node --experimental-websocket tests/silent_route.mjs --fps
```

These tests use the generated client with simulated rendering. A loopback TCP forwarder discards bytes in one direction of an established TLS connection while both sockets stay open. The card test commits one hidden bid, discards the reply and checks the restored view and single submission. It leaves a healthy session idle across a heartbeat, then discards replies to the relay's Ping and checks recovery without another game action. The duel test discards commands while snapshots keep arriving, waits for the acknowledgement window to fill and checks that the resumed client clears speculative inputs and can move again. New connections have a healthy route. An ongoing outage still requires the network path to return.

### Test a private network interface

The signed two-player roster test can also run over IPv6 loopback or the machine's private IPv4 address. Choose one command. The LAN option briefly opens a TLS listener on the private network with a temporary roster. Use it only on an authorized network. Both clients still run on this machine. To verify reachability across a router or firewall, run `robio join --check` from a second device.

```sh
ROBIO=target/release/robio ROBIO_TEST_IPV6=1 node --experimental-websocket --test --test-name-pattern='opposing players' tests/browser.mjs
ROBIO=target/release/robio ROBIO_TEST_LAN=1 node --experimental-websocket --test --test-name-pattern='opposing players' tests/browser.mjs
```

### Restart the client relays

Run `cargo test --offline --locked --test players -- relay_ recovery_probes` for the relay crash and access tests. These cover a lost Welcome, crash before confirmation, stale records after confirmation, expired invitations, revocation, ownership checks, malformed probes, private file permissions, simultaneous relays, opt-out and local deletion.

For an end-to-end test with separate CLI processes, start small. The larger run needs room for 100 child processes, their listener threads and at least 320 file descriptors. Set `ROBIO_RELAY_MEMORY=1` to include each round's mean resident set, sampled via `ps` on the relay processes. Shared memory can appear in multiple resident sets.

```sh
ROBIO_RELAY_PLAYERS=12 node --experimental-websocket tests/relay_stress.mjs
ROBIO_RELAY_PLAYERS=100 node --experimental-websocket tests/relay_stress.mjs
```

This test uses the 100-seat Battle Royale starter on loopback. It launches 1–100 independent player profiles with stored codes, authenticates over pinned TLS, checks a full private baseline and sends one action per seat. It kills the host and every relay. It backs up the stopped room, takes the original directory offline, restores it with the pinned backup ID and checks the private replay. A new host opens the restored room. New browser-protocol clients have no ticket or page history. Each one checks the same player's code through a fresh relay, resumes with the previous acknowledgement, receives a rotated ticket and gets a second action acknowledged. The test verifies all access events and compares the final journal hash and tick count to independent replay. It uses six concurrent players per batch, below the per-IP admission cap. Timings start after host readiness and code generation and include relay startup, page download, admission and the first new acknowledgement. Game traffic uses 120 ms simulated RTT, 20 ms jitter, 5% loss and 10% reordering. These are restart measurements. Use the sustained tests below for continuous gameplay.

## Compare recovery times

```sh
cargo test --offline --locked --test players -- checkpoint
python3 tests/checkpoint_matrix.py --seed 42 --extra 4
ROBIO_RESTORE_TICKS=17400 cargo test --offline --locked --release --test players paced_checkpoint -- --ignored --nocapture
```

The first command tests cache damage, file rules, missing state, hidden bids, revocation, failed writes, pool recovery and all seven primary games. The Python test extends the seven scenarios, including play after respawn, the last storm phase, private bids, cooldowns and round changes. It checks a second worker at multiple fixed and seeded split points, comparing subsequent private views as well as the full trajectory hash and socket delivery. The timed test runs a native TLS player and practice bots with Heroes at 120 Hz with the same five-second lobby as at 30 Hz. It interrupts a worker during play, disconnects the player and kills the host after the final commit. It measures readiness twice against the same journal, first with the saved game and then through full replay. It checks the player acknowledgement and unchanged journal both times, then independently replays the full match. The tick target ranges from 960 to 108,000. Below 1,800 ticks the test uses 120-tick checkpoints. Longer tests use 900. Compare timings on your own deployment hardware. These runs share the machine's filesystem cache.

## Exercise sustained traffic

```sh
ROBIO_SOAK_BUDGETS=1 ROBIO_SOAK_ROOMS=6 ROBIO_SOAK_SECONDS=120 cargo test --offline --locked --release --test host concurrent_paced_tls_rooms -- --ignored --nocapture
ROBIO_SOAK_ROOMS=3 ROBIO_SOAK_SECONDS=3600 ROBIO_SOAK_HEROES=1 cargo test --offline --locked --release --test host concurrent_paced_tls_rooms -- --ignored --nocapture
```

The first workload uses 336 TLS clients across six local processes. `ROBIO_SOAK_BUDGETS=1` sets limits of one game process, 256 MiB total sampled RSS, 100% CPU and 500 ms per game step after initialization. It checks group telemetry and zero worker restarts. Three Battle Royale rooms release their workers at the final result. Clients verify Finished against their last tick and acknowledgement and stop sending inputs. They continue checking liveness and recovery. The harness samples worker usage during active play. Three Heroes rooms play successive rounds. The second workload runs only Heroes and syncs every commit to disk. After stopping those hosts, the harness independently replays the logs and checks the final tick, journal hash and first player's ACK. All rooms use 120 ms RTT, 20 ms jitter, 5% first-attempt loss and 10% reordering. Clients schedule commands at 30 Hz and pause at 32 outstanding inputs until the queue drains to 16. The harness reports skipped opportunities separately and requires at least 20 send attempts per second on average for continuous games, including stalls. For a completed Royale round it checks that at least two thirds of scheduled opportunities before Finished were used and reports post-result idle slots separately. One client per room resumes midway. A run exceeding 30 minutes exercises resume after the original 15-minute invitation expires.

The live tests also insert a 1.7-second worker stall in a two-client session. The client that observes the window must drain its queue and remain connected. The deliberately overproducing client must be disconnected with a queue rejection. This test verifies isolation and recovery after a short stall. A blocked worker still prevents the entire room from committing until it replies or reaches its deadline.

## Before opening a public service

* Start with a trusted game process on a dedicated service account. Restrict secrets, file access, outbound connections, CPU and memory at the OS boundary. A separate process and a signed export do not sandbox code.
* Verify reachability from another machine. Exercise real WAN conditions, TLS renewal, reconnects, client updates, restart times, disk pressure and backups. Monitor the full tick budget, time to acknowledgement, traffic peaks, tail latency and correction frequency on representative devices.
* Authenticate and authorize account-to-seat assignments outside the game client. Test the game's ownership checks, hidden information, idempotent economic operations and handling of abandoned rounds. Invitation possession grants seat access. It cannot prove identity or prevent cheating.
* Use a reviewed ingress configuration, upstream abuse mitigation and an independent security review. Room admission caps and bounded queues constrain specific resource costs. They cannot ensure availability under every load.
* Keep the CLI, release image and game rules under version control. Test each target OS, architecture and filesystem. This runtime uses Unix sockets and targets macOS and Linux. Run one room per process and port. Managed fleet placement, internet relay, user registration, verified email and paid checkout remain separate deployment work.

## Repeat the custom integration trials

Point `ROBIO` at the installed binary. From a source or distribution root run

```sh
python3 tests/integration.py --out target/trials
node tests/group_browser.mjs --integration corridor
node tests/group_browser.mjs --integration auction
```

Omit `--out` for disposable projects. The destination must be new. Use `robio start target/trials/corridor` or `robio start target/trials/auction` to play. Each project retains its original rules and renderer outside the sidecar. The test generates a worker and checked browser transport, rejects a stale contract, checks both seats over sockets and reruns with a checkpoint. The browser checks use two profiles, late admission, a host restart, a replacement browser process and full replay. Corridor exercises simulated latency, jitter, loss and reordering. Auction uses event-driven play.

Corridor encodes each input as the last observed revision and an action (forward, back, shoot or pass). The six view bytes are revision, position, gate, nearby rival, own key and own experience. Outside interest, the gate reads 2 and the rival reads 0. One authoritative owner controls the key. A transfer advances both players' revisions. The short fixture stops accepting changes at revision 255. Progress lasts for the room, including compatible checkpoint recovery. Cross-version migration and account-wide inventory require a separate game-specific design. Auction keeps losing offers and balances private. These are small custom fixtures for regression tests. External game trials should start from independent original projects and measure the actual adapter work.

## Repeat the capacity measurements

```sh
python3 tests/capacity.py --hardware "Apple M2" --budgets docs/capacity-m2.json > target/capacity.jsonl
```

Use the release binary. On another machine supply its hardware label and omit `--budgets` for initial measurements. This repeats each editable v2 starter scenario for 600 input ticks on local sockets, first without impairment and then at 120 ms RTT, 75% uplink, 20 ms jitter, 5% loss and 10% reordering. Each JSON line includes the trajectory hash, step and acknowledgement percentiles, missed budgets, sampled worker CPU and memory and traffic. The acknowledgement clock is virtual. Traffic excludes TLS, TCP/IP and retransmissions. Run paced tests separately for simultaneous rooms. Use host interface counters on dedicated hosts for actual transfer costs.

The example Apple M2 thresholds use the larger value from two release runs per profile, rounded up after applying 3× to p95 step time, 2× to sampled peak worker memory and 1.2× to mean snapshot kb/s. They are provisional regression alarms for the specified workload. Compare the same seed, tick count and inputs. A changed game or hardware needs a reviewed baseline. For a two-hour durable run use `ROBIO_SOAK_SECONDS=7200` with the Heroes command above. Allow additional time for replay.
