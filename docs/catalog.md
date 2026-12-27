# Test multiplayer mechanics

Run `robio lab --list` to find game IDs. Each ID works with `start`, `init` and `integrate`. The catalog contains 100 short playable rule examples. They share a numbered-button browser UI. Each focuses on a distinct mechanic and uses a small board or starting position. They exercise the common protocol. They do not establish compatibility with 100 external game engines or shipping games.

```sh
robio lab --list --json
robio lab --game private
robio lab --game intercept --json
robio lab --json > lab-results.json
robio init table --example trump
robio test table --wire --json
robio dev table
```

Open the printed URL in a separate window per seat. Each browser receives just its own view. The page describes the rule and actions. Seat labels start at one in the game UI. Wire seat indices start at zero. Restart the server to reset the board.

| Group | Sample IDs | What to inspect |
| --- | --- | --- |
| boards | three-lines, bridge, bracket | Occupancy, graph traversal, legal moves |
| tactics | heaps, cascade, cycle | Resource limits, chain reactions, repeat detection |
| sealed | blind-auction, unique-low, runoff | One locked decision per player, tie policy |
| private | radar, trump, draft | Asymmetric views, secret choices, follow-suit constraints |
| coop | handoff, lifeline, airlock | Shared victory, membership, role-based actions |
| economy | barter, market, quarry | Atomic transfers, priority, price updates |
| combat | silence, healer, shield | Status effects, healing order, simultaneous hits |
| sports | photo-finish, tug, slipstream | Fractional finish times, simultaneous decisions, boosts |
| arcade | intercept, storm, fuse | Fixed clock, crossing tests and idle inputs |
| systems | portal, rewind, conveyor | Cycle rejection, undo, bounded queues |

## Verification

To exercise generated browser controls through a complete match, use a local release build and run `node --experimental-websocket tests/lab_play.mjs trump triangle claim dash` in the repository. Use `--all` instead of game IDs to cover the whole catalog. Read [validation](validation.md#reproduce-the-wider-checks) for timing, visibility and replay checks.

`lab` checks each selected rule on direct and socket paths. It first feeds the game process directly, then sends inputs over one clean loopback WebSocket per seat. The runner checks hand-written private view bytes, verifies delivered snapshots against each seat's own history and compares hashes of all views at every tick. At the midpoint of the socket run, a second worker [loads a game checkpoint](live.md#game-checkpoints). The runner compares every subsequent view with uninterrupted play and reports the total in `checkpointViewChecks`. A failed assertion returns a nonzero exit status. Inspect the failing game's message in `runs`. Treat diagnostic output as private.

Each non-clocked scenario tests malformed size, invalid choice and stale revision. Turn games also inject a command from the wrong seat. Sealed games lock player one's choice, try to change it, then collect other moves. Only the owner's submission flag may change before reveal. All cases include a command after the game ends to check that results stay frozen.

Use `wire.stepUs` to inspect server work and `wire.traffic` for application and WebSocket framing bytes. The summary's `payloadBytes` counts inputs and snapshots once on the wire path, including deliberate malformed test inputs. The check count counts expected seat views once per case. The runner excludes TCP/IP, TLS, external network delay and rendering. Event-driven games have no assumed command rate and report null bit rates. Use the team and royale benchmarks for sustained simulated load.

From the source checkout run `python3 tests/lab_stress.py --rounds 1000 --seed 42` to exercise random choices, malformed and stale input, idle periods, view length, turn ownership and terminal immutability. Each trial stops after 128 decisions. A cutoff can occur when random players fail to coordinate. The test also exhausts the reachable boards between decisions for switches, knight-path, lockstep and tug, checking for a path to a terminal outcome. It runs the bundled Python rules in process, separately from the socket test. Add `--checkpoints` to restore at tick zero and additional seeded random points. With an independent random stream for choosing split points, the moves remain identical. The test checks all listed private fields immediately after each restore and compares subsequent views including invalid orders and terminal actions.

## Play the catalog in Chrome

From a release build in this checkout, use `node tests/group_browser.mjs --catalog --all` to play all 100 games in a disposable local Chrome profile. Add `--isolate` for supported worker isolation. Omit `--all` for four games. Set `CHROME` to the browser executable when needed.

The test launches a local server per game, clicks the generated buttons in a tab per player, closes and reopens every tab once and checks the private bytes, rendered numeric board, button availability and terminal message. It also checks that the board reuses its existing DOM nodes. Clocked games reopen before all players have acted, then run with simulated network faults. Sealed games reopen with a submission locked. The three-way `claim` scenario uses ordered clicks because independent tabs can arrive on separate ticks. Use the direct and wire tests for simultaneous batches and malformed orders. This check uses headless Chrome on one computer and makes no claims about mobile layout or physical network performance.

## Adapt a starter

Keep `CHECKPOINT_FIELDS` in sync with changes to mutable fields such as pending bids, hands and queues. Omit the manifest's `checkpoint` entry to use full replay. The editable `game.py` supplies `play(moves)` and optionally `view(seat)`. The first validates a decision batch and returns a winner, a draw, a shared win or a rejection. Reject before mutating state. The second selects the bytes visible to one recipient. Never place another player's hidden values in the browser source. Deterministic starter secrets illustrate filtering and are predictable if the server rules are known.

Each input carries a choice byte and little-endian u16 revision. In turn mode the active player rotates on accepted moves. Sealed mode waits for one choice from every player. Open mode handles available actions immediately. Live mode uses revision zero, samples each seat's latest choice every 30 ticks at 30 Hz and waits for every seat before starting. The live examples illustrate timing at a human pace. The FPS starters process movement every tick.

Each view begins with outcome, current player, little-endian u16 revision and a private submission byte. The remaining bytes correspond to the labels in the catalog. Outcome zero means active, 1 through the seat count identify winners, 254 is shared success and 255 is a draw. The starter stops at 65,535 accepted decisions. Replace the rule, UI and scenario together for your game's own schema and lifecycle. The runtime's opaque binary protocol does not mandate this layout.
