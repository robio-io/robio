# Local duel protocol v3

[Architecture](architecture.md) · [Implementation plan](v1.md) · [Codec](../src/wire.rs)

This is the binary contract used by `robio simulate --example duel`. It is a closed local fixture. The CLI supplies the ephemeral port to its children. Use the separate [live protocol](live.md) for your own games.

## Reproduce a network failure

The scripted duel launches a Rust game process and two scripted WebSocket clients. It runs on a 60 Hz virtual clock with faults applied to messages above the WebSocket transport. The same seed and options reproduce the virtual deliveries. For interactive testing, use the [playable Duel starter](live.md#try-the-network-controls-in-duel).

```sh
robio simulate --example duel --seed 42 --rtt-ms 100 --jitter-ms 20 --loss-pct 10 --reorder-pct 25 --disconnect-tick 87 --record duel.trace --json
robio replay duel.trace --json
```

Choose a new trace filename for each recording. Replay verifies the recorded input batches, delivery schedule, decisions and authoritative states without sockets. It reports the first divergent tick and field. See [Trace v1](#trace-v1) for the format and limits.

| Simulator option | Effect |
| --- | --- |
| `--rtt-ms` | Add 0–1,000 ms round-trip delay, split evenly by default. |
| `--uplink-pct` | Assign 0–100% of RTT to commands. Each path caps at 60 ticks. |
| `--jitter-ms` | Vary each direction independently by up to ±500 ms. |
| `--loss-pct` | Drop 0–100% of first attempts. Inputs and protected updates retry. |
| `--reorder-pct` | Hold a sampled 0–100% of messages for six extra ticks. |
| `--disconnect-tick` | Replace seat B's socket at the first snapshot boundary on or after tick 1–180. |
| `--interpolation-ms` | Override remote playback delay with 0–2,000 ms. Automatic delay covers maximum one-way latency plus one snapshot interval. |
| `--max-rewind-ms` | Limit historical checks to 0–500 ms, including interpolation. Defaults to 250. Zero checks the current pose. |
| `--wall-error-mm` | Offset client A's predicted wall by 0–1,000 mm until confirmed contact. |

### Compare prediction and rewind

```sh
robio simulate --example duel --seed 42 --rtt-ms 100 --jitter-ms 20 --wall-error-mm 100 --json
robio simulate --example duel --seed 42 --rtt-ms 100 --jitter-ms 20 --interpolation-ms 0 --json
```

The wall offset should produce one 100 mm correction for client A while both players acknowledge all 180 inputs. Removing the offset leaves the authoritative history unchanged. Setting interpolation delay to zero starves the buffer. The clients hold the last known remote pose and converge after delivery.

With the same seed, RTT and jitter, the first two actions test a moving target's 300 mm radius on the XY plane. One is 1 mm inside the edge and the other is 1 mm outside. With the default rewind limit, the first action checks tick 22 from server tick 36 and hits. With `--max-rewind-ms 0` it misses by 699 mm. Try limits of 232, 233 and 234 ms to compare a 3 mm miss, an exact-edge hit and a 1 mm hit. The two players occupy separate Z lanes. The fixture tests collision timing in world coordinates.

### Read the report

- `round` contains scores, health, winner, respawns, life generations, events and action decisions. Positive `marginMm` is inside the target, zero counts as a hit, and a negative value misses. `currentMarginMm` evaluates the pose at the processing tick.
- `inputTicks` counts 180 inputs per player. `ticks` includes steps to drain delayed inputs. `bothClientsSettled` requires empty prediction queues and agreement with the final authoritative poses.
- `clients` reports pending inputs, local recomputation, corrections, acknowledgement age, interpolation and delivery statistics. `bufferUnderruns` counts samples held while the next snapshot was unavailable.
- `stateHash` covers all authoritative ticks, including tick zero. `viewHash` covers delivered visible snapshots before prediction and interpolation. Under loss, each client's history must match its own expected delivery and converge on the final state.
- `traffic` counts application payloads across both seats. With seed 42 and no delay, state payloads use 1,246 bytes compared with 4,514 for full snapshots. Timing metadata adds 240 bytes, action receipts 21 and input batches 1,009. This excludes retry overhead, WebSocket framing, control messages, probes and worker IPC.
- With `--json`, stdout contains one result and diagnostics go to stderr. Exit codes are 0 for success, 1 for simulation errors and 2 for invalid arguments. Omit `--json` for a short summary.

## Client transport

Connect to `ws://127.0.0.1:<port>/v1/play` over [WebSocket](https://www.rfc-editor.org/rfc/rfc6455.html). Use one binary message per frame described below. All integers are little-endian. The first byte is the message type. Fields follow in the order shown with no padding. The simulator sets a 256-byte message and frame limit, five-second I/O timeouts and TCP_NODELAY. This profile assumes trusted loopback traffic.

| Type | Direction | Fields after type | Total bytes |
| --- | --- | --- | --- |
| 1 Hello | Client → server | version u8 = 3 | 2 |
| 2 Welcome | Server → client | version u8, seat u8, simulation Hz u8 = 60, batch size u8 = 3 | 5 |
| 3 Full | Server → client | tick u32, 16 state words i16 | 37 |
| 4 Delta | Server → client | tick u32, change mask u16, one i16 per set bit | 7 + 2 per change |
| 5 Input | Client → server | batch start tick u32, three command bytes, optional action | 8 or 15 |
| 6 Finished | Client → server | last server tick u32, 32-byte BLAKE3 digest, eight u32 metrics | 69 |
| 7 Full room | Server → client | No body. Connection refused. | 1 |
| 8 Read only | Server → client | No body. Client attempted a state write. | 1 |
| 9 End | Server → client | No body. No more snapshots will follow. | 1 |
| 10 Receipt | Server → actor | action ID u8, verdict u8, then the ordinary timed snapshot in the same message | 3 extra |

### Fault injection and recovery

Type 11 is a clock advance with no snapshot. Type 12 issues a 16-byte ticket to B before its initial Full when a disconnect is scheduled. On type 13 B closes the current socket and joins a new one with type 14, version, seat and ticket. The server replaces its peer, rotates the ticket and sends a Full with the current input acknowledgement. This is a connection switch at a snapshot boundary. The live server separately supports remaining disconnected while the other seat plays.

The clean schedule preserves ordering. Fault mode samples each direction separately using BLAKE3 over the seed, tick, path and a domain byte. First-attempt input losses model one reliable retry six ticks later. The ordered command queue waits for missing sequences. Unprotected snapshot losses omit the update entirely. Receipts, reconnect and the final snapshot fence delivery and retry when lost. Reorder injection holds sampled packets by six ticks. Total delay is capped at 60 ticks. Arrival ties use send order. Reported reorders count actual overtakes, which can differ from the configured hold percentage.

This deterministic test harness knows the delivery schedule and forces a Full when the previous snapshot will be missing or late. Clients sort by due tick, ignore superseded snapshots and require the immediate predecessor for every Delta. This schedule knowledge is specific to a simulator. A production datagram protocol would need acknowledged bases and recovery feedback.

**Snapshot timing.** The sizes above describe canonical frames. On the WebSocket only, append two unsigned bytes to every server snapshot after the tick-zero baseline. For a snapshot at server tick T the first byte is the virtual downlink delay in ticks. The second is the number of ticks by which the input acknowledgement trails T. The client queues the payload until T plus delay. At that time it reconciles through input sequence T minus lag. Strip the suffix before decoding or hashing. The two seats can have different suffixes on the same delta.

Start with Hello. The first two seats get Welcome followed by a tick-zero Full once the room is ready. A third connection probes the full room. Seat 0 deliberately sends a prohibited position write and expects Read only before the first input. These are simulator assertions.

### Input and timing

One command byte describes one tick. Bits 0, 1 and 2 mean move along positive X, turn by two degrees and request a jump, respectively. All remaining bits must be zero. A zero byte means idle. The server derives the seat from the socket.

The first input has sequence 1. Batch start T identifies commands T+1, T+2 and T+3 independently of which snapshots have arrived. The two scripts submit 60 batches each. Duplicate or skipped batch starts fail the run.

Each batch is scheduled at virtual tick T. After the sampled uplink delay D, the earliest its commands can execute is T+D+1 through T+D+3. At most one executes per seat per tick. The cumulative input acknowledgement advances only when a queued command executes. A neutral step during a delay does not consume an input sequence.

Every three ticks the server writes a snapshot or clock advance to each socket. That write advances the test harness clock even when application delivery is scheduled for later. The client predicts its own input each tick, releases all due updates in order, then samples the opponent at the configured playback delay. After 180 inputs, allow additional server steps to drain both queues. End signals the last snapshot has been sent.

Example in hex, seat 0 starting at tick 0 and holding move for three ticks:

```text
05 00 00 00 00 01 01 01
```

### Discrete actions

A 15-byte Input appends one seven-byte action to the ordinary eight-byte batch. Attach it only to the first command. Its fields are a nonzero ID u8, actor generation u8, target generation u8, X i16 and Y i16 in millimetres. The runtime infers the actor from the socket and selects the other seat as target. The input cannot set damage, score or rewind time. IDs are unique per seat for this short round. Reserve the high bit of every motion byte for the private socket.

A decision prefixes the actor's next snapshot with a Receipt. The client releases it at the same virtual time as that snapshot. At most one action per seat can execute within three ticks. Match its ID to the oldest action covered by the cumulative acknowledgement. A duplicate submission still receives a decision. Reject missing, mismatched or unsolicited receipts.

| Code | Verdict | Effect |
| --- | --- | --- |
| 1 | Hit | Apply damage once |
| 2 | Miss | No overlap at the evaluated time |
| 3 | Duplicate | A previously processed seat and ID cannot score again |
| 4 | Inactive | Actor or target has been eliminated |
| 5 | StaleLife | Wrong generation or an invalid historical lifetime |
| 6 | RoundOver | Terminal round is frozen |

The server tracks the latest snapshot scheduled for delivery by batch start T. Use the earlier of that tick and the interpolation target at T, bounded below by zero. The game clamps the lookback at execution time. See [the historical query](architecture.md#resolve-a-disputed-interaction).

### State layout and deltas

Each seat contributes six signed 16-bit motion values in order. Seat 0 occupies indices 0–5 and seat 1 occupies 6–11.

| Offset | Field | Unit |
| --- | --- | --- |
| 0, 1, 2 | X, Y, Z | Millimetres, Y points up |
| 3 | Yaw | Degrees in [0, 360) |
| 4, 5 | X and Y velocity | Millimetres per tick |

The arena constrains all values to this range. Z is fixed per spawn. No field names, repeated IDs or floating-point values are sent. Version 3 adds two packed words per seat. Seat 0 uses indices 12 and 13, seat 1 uses 14 and 15. The first word contains HP and generation as consecutive u8 values. The second contains score and scheduled respawn tick as consecutive u8 values. A zero respawn tick means none is scheduled. All four bytes are public. The one-byte tick is specific to this bounded fixture.

For a Delta, copy the previous confirmed state and replace words for set bits in ascending index order. Bit 0 denotes the first word. Values are absolute replacements. Require an exact payload length and a valid baseline. With 15 or more changes the sender chooses Full. A zero mask still advances the clock.

Example in hex, tick 3 with words 0 and 4 replaced by 150 and 50. The final two bytes schedule delivery at tick 5 and acknowledge input 2:

```text
04 03 00 00 00 11 00 96 00 32 00 02 01
```

The implicit delta base is exactly three ticks earlier. Reject missing bases. Decode solely against the confirmed state, never the predicted or interpolated pose.

### Finish and integrity checks

Re-encode each decoded snapshot as Full, including the type and tick. Feed those bytes in order to one unkeyed BLAKE3 hasher for each accepted snapshot through the last one. Exclude timing metadata and receipt prefixes. The server separately hashes canonical Full frames for every authoritative tick. The CLI prints both hashes in hexadecimal.

After End, run the client clock until both delayed delivery and remote playback finish. Verify the pending input queue is empty, every input is acknowledged and both presented poses equal their authoritative final states. Send Finished with the raw snapshot digest and these u32 counters, in order:

1. Last acknowledged input sequence.
2. Peak number of pending inputs.
3. Total input applications during replay.
4. Reconciliations that changed local player state, including velocity-only corrections.
5. Largest positional correction in whole millimetres.
6. Maximum delay in ticks from prediction of a command to acknowledgement.
7. Remote samples interpolated strictly between two known snapshots.
8. Remote samples held because no later snapshot was available.

Each client digest must match the server's expected visible history for that seat. This checks synchronization and provides no authentication. Clients must advertise version 3. The WebSocket route remains /v1/play.

## Private runtime-to-game socket

The authoritative game inherits a connected Unix-domain stream socket as file descriptor 0. It has no listening port. Read exactly the bytes specified for each request. The opcodes below are local to this channel. Allow only one outstanding request.

| Request | Bytes | Game response |
| --- | --- | --- |
| Init | 1 u8, version u8, seed u64, rewind limit u16 in ms | Full at tick 0 |
| Step | 2 u8, next tick u32, seat 0 command u8, seat 1 command u8, optional actions | Full for that tick plus decisions |
| Stop | 3 u8 | Clean exit |

The game owns its working state. The parent validates the returned frame and tick before using it. The ordinary Step and response total 44 bytes. Set motion bit 7 on the private channel to append that seat's action followed by the runtime-derived view tick u32. Actions follow both motion bytes in seat order. For each action the game returns an 11-byte decision after the full state, also in seat order. Fields are verdict u8, evaluated age in thousandths of a tick u16, historical distance u32 and present distance u32 in micrometres. Rejected actions omit geometric evaluation and carry zeroes for those values. A failed child, missing response or divergent acknowledgement fails the run. The CLI terminates and reaps remaining workers on error.

## Trace v1

`--record` creates a new JSON file containing the seed, profile, initial state and batches. Each batch includes submitted commands and actions, per-path loss and due ticks, reconnect markers, consumed inputs, committed states and binary decision fields. The final digest covers the canonical authoritative history. Tickets and ephemeral ports are excluded. Replay bounds traces to 1 MiB, checks schedule and command consumption, runs fresh rules, and reports the first divergence. Treat traces as private debugging data. They are unsigned and cannot authenticate a match. On a controlled failure after initialization the recorder preserves completed steps with a blank digest. Replay reports incomplete_trace and the number of committed ticks.
