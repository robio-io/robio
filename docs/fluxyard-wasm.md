# Fluxyard on Rust and WebAssembly

Robio 0.2.0 creates a 60 Hz Rust/WASM game with `robio new arena`. The same starter is available as `--template fps` or `--template fluxyard`. Existing Python games continue to work. Use `--template fps-python` for the older 30 Hz Python starter. The game server runs WASM. Clients use the Robio wire protocol and need no WASM engine.

## Play and edit

If you have the prebuilt game folder, run `./robio play pulserail` from the extracted directory. This path is offline. To create your own copy with a different name, use

```sh
./robio new relay --template fluxyard --players 12 --hz 60
./robio play relay
```

Movement uses WASD. Click the arena for mouse look, hold Space to shoot, and stand on the green rail for double damage. Open a second browser session to join as another player. Empty seats get bots. Stop the host with Ctrl-C before resizing or editing the game.

```sh
./robio resize relay --players 8
./robio wasm-build relay
./robio test relay --wire
./robio preflight relay
```

- The starter ships with a prebuilt module. The first `robio wasm-build` after a source edit retrieves a pinned Rust compiler and wasm32 standard library over HTTPS from static.rust-lang.org. The CLI verifies both archive digests before extracting to its private cache under ROBIO_HOME or ~/.robio. No PATH changes, global toolchain, Cargo, Node, Python or external WASM runner are required for the WASM project. Subsequent builds reuse the cache.
- Edit the single Rust file game.rs and run `wasm-build` before restarting. A source stamp catches stale builds. The CLI ignores external Cargo projects and compiles from a private staging folder. Only compile trusted source. The compiler itself is not sandboxed.
- Capacity is 2–128 total seats. Choose 30–128 Hz at creation. Larger rosters have not been load tested here. Keep game.wasm with the project. Local preflight signs the compiled game and checks a private TLS restart without publishing.
- This proves one game with one public view shared by the room. It does not implement hidden per-player state or a general WASM SDK.

## Where publishing works

Run `robio deploy --check` for an offline check. Invited developers can run `robio deploy` and approve in their browser. Share the private game link or QR code. Players need no developer account. The CLI uploads the compiled game.wasm and signed server manifest separately from the browser bundle. Neither game.rs nor the compiler is uploaded. Cloud supports 2–16 seats and 30–60 Hz WASM rooms.

## Worker contract

Robio supervises another copy of its own executable as the worker. The host uses the same v2 private socket protocol as Python. The adapter accepts Fluxyard's three-byte controls and the three rewind bytes. A command of length zero means no input. It copies the seven-byte record per seat into the module's exchange buffer, invokes step once, checks the returned size and broadcasts that view. Guest code cannot import host functions or WASI. Wasmi validates and translates bytecode before the match. It enforces a linear memory limit of 8 MiB, a bounded function table and a fresh fuel allowance each tick. These limits do not cap native runtime RSS or compilation costs.

Checkpoint support is specific to this guest. Persistent state is in linear memory and checkpoints are taken between calls. Restore requires the same module and tick. The compressed memory image is private and is not a portable save format. Cloud launches the built-in WASM host under the same OS worker isolation as the Python preview. This path has been tested on Apple silicon macOS and Linux ARM64. It has not been hardened for running arbitrary third-party modules.

## Memory and tick pacing

The previous Wasmtime JIT compiled native code in every worker. Wasmi avoids that compiler footprint, in exchange for more execution time per tick than the JIT. The guest uses a 128 KiB stack, preallocated shot and scratch buffers, and a ring that reuses the oldest rewind frame. The linear memory cap stays at 8 MiB.

The macOS live tick loop and the paced test use one-shot kqueue timers with NOTE_CRITICAL to minimize coalescing. There is no busy wait. Other platforms retain the standard sleep path. In the JSON load report, `phasesUs` separates late starts, receipt of input, worker exchange including validation, and snapshot publishing. `largestPhaseOnMiss` identifies which of the three work phases was longest on each over-budget tick. It cannot identify which OS process interrupted a thread.

## Maintainer reproduction

From the source checkout, build with the pinned Rust toolchain. The application developer only needs the resulting CLI. The comparison harness itself requires Python 3.9+ for the original game.

```sh
CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 cargo build --release --locked --features wasm
export ROBIO_HOME="$PWD/target/fluxyard-test-home"
python3 scripts/fluxyard-bench.py target/fluxyard-comparison
cargo test --features wasm --locked --test fluxyard -- --ignored
```

Choose a new output directory for each run. The script records the life IDs from the original Python game for each rate, then replays the same trace against each worker. Twelve local WebSocket clients send a command per tick, including shooting, moving and strafing. The worker runs in a separate process. The harness checks direct and wire scenarios, every input acknowledgement, and a digest of every seat's view at every tick. A mismatch aborts the comparison. The default is three trials per combination, 15 seconds each, with the order reversed in the middle trial. Run on an otherwise idle machine. Use `--quick --repeats 1` only to check correctness without pacing.

Interpret each metric independently.

- Worker CPU is the change in process CPU time divided by measured wall time, as a percentage of one core. The samples exclude compiler, engine startup, clients and Robio's parent process.
- Worker RSS is sampled after initialization, approximately once per simulated second and at completion. Peak sampled RSS includes shared pages. It is neither a hard upper bound nor a measure of incremental memory per additional room.
- Server step time includes input processing, IPC, game simulation, encoding and sending views. A budget miss means the measured step exceeded one tick interval. It does not count a late wakeup before the step began.
- `load --paced` sweeps batches through 101 send phases. `wallAckMs` runs from the WebSocket send until the harness decodes the acknowledging snapshot. It includes tick wait, scheduling and loopback transport. The existing `ackMs` remains a virtual tick count expressed in milliseconds. Neither measures browser rendering or an internet path.

## Local measurements

Apple silicon Mac, macOS 27.2.1, Python 3.14.2, Rust 1.100.1, Wasmi 2.0.6, 12 players. Each cell is the median of three 15-second trials at that rate, except over-budget counts which are summed. All 235,440 inputs were acknowledged. Both workers produced identical per-tick player views at each rate.

| Hz | Worker | CPU, one core | Peak RSS MiB | Step p50 / p95 / p99 ms | ACK p50 / p95 / p99 ms | Steps over budget |
|---:|:--|--:|--:|--:|--:|--:|
| 30 | Python | 1.36% | 17.14 | 0.761 / 1.055 / 1.164 | 17.59 / 32.63 / 33.38 | 0 / 1,350 |
| 30 | Rust/WASM | 0.38% | 9.31 | 0.387 / 0.521 / 0.647 | 17.28 / 32.43 / 33.28 | 0 / 1,350 |
| 60 | Python | 2.61% | 17.14 | 0.686 / 0.896 / 1.051 | 9.12 / 16.45 / 16.72 | 0 / 2,700 |
| 60 | Rust/WASM | 0.64% | 9.34 | 0.353 / 0.497 / 0.664 | 8.75 / 16.33 / 16.64 | 1 / 2,700 |
| 128 | Python | 4.88% | 17.25 | 0.639 / 0.787 / 0.952 | 4.56 / 7.71 / 7.87 | 0 / 5,760 |
| 128 | Rust/WASM | 1.34% | 9.30 | 0.341 / 0.403 / 0.475 | 4.29 / 7.68 / 7.76 | 0 / 5,760 |

- 30 Hz recorded 1,117 shots, 147 hits and 34 eliminations per trial.
- 60 Hz recorded 1,130 shots, 145 hits and 32 eliminations per trial.
- 128 Hz recorded 1,141 shots, 143 hits and 31 eliminations per trial.

This measures one room on a shared development machine. A WebSocket send and decode happen in the same test process as the server. Scheduling noise affects the tails. The CPU and RSS columns cover the game worker alone. Do not use these trials alone to size a production fleet.

The prebuilt game ran without the compiler cache. Building Rust from source still needs the private managed toolchain.

### Interpreting the 128 Hz result

The original Mac run showed 41 over-budget WASM steps out of 5,760 and 9.74 ms p95 input acknowledgement. Background load dropped between runs. In two shorter interleaved runs on the quieter Mac, the original JIT also did much better, with one miss across 2,048 steps and 9.08–9.12 ms p95 acknowledgement. The lightweight worker alone still showed about 1.75 ms p95 lateness before the tick began. Changing the wake timer reduced this to about 0.064 ms in the final 128 Hz trials. Both workers benefit from the shared pacing fix.

The memory reduction costs CPU compared with the old JIT. In the interleaved checks, its worker used 33–35 microseconds per tick and the interpreter used 84–87 microseconds. An over-budget count of zero in the final 128 Hz trials does not guarantee zero stalls. A separate 1,024-tick timer probe had one 10 ms receive stall. The final 60 Hz WASM trials included a 24.5 ms input-receipt outlier with a 39.2 ms maximum acknowledgement time. The measured exchange with the worker stayed under 4 ms in that trial. The input phase includes the test harness's blocking local socket reads and any time the OS deschedules the thread. Live rooms poll nonblocking sockets.

## Local publishing rehearsal

Both paths passed with disposable Supabase Auth, Postgres, a local SMTP inbox and the private preview server bound to loopback. No developer invitations were sent.

| CLI | Game | Login, approval and upload | Two concurrent joins after sleep |
|---|---|---|---:|
| Published npm 0.1.8 | Standard Python FPS, 12 seats at 30 Hz | Passed | 687 ms |
| Local prototype | Pulserail, 12 seats at 60 Hz, Rust/WASM | Passed | 482 ms |

These cold-join times are single local observations. The test used a seven-second idle timeout and verified that both players entered one new room. It exercised a desktop browser and an emulated touch device, the reusable link, both QR codes, combat, scoring, respawns, reconnect, metering, link rotation and manual stop.

For Pulserail, the developer started from the Fluxyard template, changed the match goal to 35 eliminations in the Rust rules and the browser HUD, then rebuilt and ran the game locally. The CLI rejected stale code until the rebuild. The signed upload contains the module as a non-executable data file. Earlier prototype projects that carry an executable bit are normalized in the staging copy before signing. The isolated worker launched from the received bundle. The temporary services and test links are gone.

To repeat the local gameplay test after extracting the bundle, run `./robio play pulserail`. Run `./robio preflight pulserail` for a disposable signed local rehearsal. See the [new game guide](new-game.md) for browser approval and publishing.

## Linux ARM64 validation

A clean Linux ARM64 build of the prototype produced the same Fluxyard module bytes as the Mac. The CLI was the only command on PATH for starter creation. On a disposable Graviton2 host, the 12-seat wire tests and replays passed with Bubblewrap isolation at all three rates. Signed preflight also passed with isolation at 60 Hz.

The timed replays ran separately in a restricted container without the extra Bubblewrap layer. They used the same inputs and timing method as the Mac comparison. Every trajectory matched and all 235,440 inputs were acknowledged. CPU is a percentage of one core. RSS is the worker's sampled peak. Values are medians of three 15-second trials, except for the summed counts of over-budget steps.

| Hz | Worker | CPU | RSS MiB | Step p95 ms | Local ACK p95 ms | Steps over budget |
|---:|:--|--:|--:|--:|--:|--:|
| 30 | Python | 1.00% | 14.18 | 0.603 | 32.47 | 0 / 1,350 |
| 30 | Rust/WASM | 0.33% | 6.75 | 0.361 | 32.28 | 0 / 1,350 |
| 60 | Python | 1.87% | 14.18 | 0.598 | 16.46 | 0 / 2,700 |
| 60 | Rust/WASM | 0.60% | 6.75 | 0.364 | 16.25 | 0 / 2,700 |
| 128 | Python | 3.80% | 14.18 | 0.587 | 7.77 | 1 / 5,760 |
| 128 | Rust/WASM | 1.27% | 6.75 | 0.361 | 7.74 | 0 / 5,760 |

In a separate test, 12 simulated clients on one Mac used the browser transport and input pacer over secure WebSockets to Oregon. Each WASM room ran for a 30-second measurement window after warm-up. All 87,690 inputs across the three runs, including warm-up, were acknowledged after draining the queues, with no disconnects or skipped snapshots.

| Hz | Delivered Hz | Median ping ms | Input ACK p50 / p95 / p99 ms | Room outbound Mbps |
|---:|---:|---:|---:|---:|
| 30 | 29.99 | 36.67 | 62.74 / 75.86 / 100.79 | 0.471 |
| 60 | 59.97 | 35.71 | 48.51 / 59.92 / 68.11 | 0.883 |
| 128 | 127.86 | 29.75 | 40.02 / 52.13 / 63.83 | 1.906 |

Input ACK measures the time from sending an input until decoding a snapshot that acknowledges it. Rendering was disabled. Ping varied between windows, so these results combine tick-rate effects and network conditions. The short single-room trials do not establish sustained capacity or latency on other networks.
