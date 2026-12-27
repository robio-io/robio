# Local multiplayer runtime architecture

[Implementation plan](v1.md) · [Wire protocol](protocol.md)

## Current local system

A Rust room serves up to 128 seats over binary WebSockets. A separate game process owns rules and returns a private view for each seat. A turn-based game can wait for input. A continuous game runs a fixed clock at up to 128 Hz. Optional [field layouts](layout.md) validate payloads, control idle traffic and let the worker stop at the final result. The [agent guide](integration.md) covers adapting a game, [preflight](validation.md#check-a-release-in-one-command) checks an exported build and the [self-hosting guide](self-host.md) covers operating it.

The scripted fixture uses integer motion, a separate game process, two scripted clients, seeded network delay, local prediction and reconciliation, remote interpolation, ordered binary deltas and a scored round with bounded server rewind. The [wire specification](protocol.md) describes the running code. The [live server](live.md) accepts independent game processes with opaque, seat-specific views. Both live v2 and the simulator support fault injection. Simulator traces reproduce delivery timing. Opt-in live journals recover a deterministic game from committed commands. General component schemas remain design targets.

**One match has one authoritative timeline.** Robio advances the clock, orders player inputs, commits state and distributes each player's view. A game process supplies the simulation rules. Clients predict what they can and reconcile with the server. The coding agent helps integrate and test the game before play. It has no role in deciding what happens during a tick.

## Live rooms

One process owns the room's clock, seat generations and connection state. A bounded set of threads handles TLS and admission. The room thread checks each accepted credential again before assigning a seat. Only that thread applies operator requests, including taking a group of seats in one operation. A host-local dispatcher can try an ordered list of room sockets. It stops on an uncertain result. The operator interface never uses the player listener. A durable pool records each decision in one authenticated journal entry, using a 128-bit mask for the selected seats. The dispatcher binds retries to the ordered room identities. A [drop-in host](live.md#drop-in-play) also accepts single-seat requests through a dedicated bounded TLS admission queue. It verifies the group credential and contract before enqueueing. Up to eight requests share a journal sync and access checkpoint. The runtime keeps the permissions locked until the batch is durable. Only then can each requester receive its private seat key. Restoring a pool rebuilds both access permissions and its bounded request history, including refusals that allowed another room to accept the party.

A [shared invitation](live.md#drop-in-play) opens through the pinned local relay when the server generates a certificate. With a browser-trusted certificate it opens directly over HTTPS. Both paths persist a guest secret before the first allocation, recover the same seat on retry and switch to the ordinary per-seat protocol for play. A direct browser client holds one lock per group and profile and saves the encrypted ticket before confirming admission. All group requests use the same bounded queue.

For an externally supplied identity, [TLS renewal](self-host.md#renew-a-tls-certificate) prepares a fresh server configuration on the local operator thread using the original paths, advertised name and roster verifier. The room thread commits a changed leaf fingerprint to the access journal before switching configurations. A connection takes one shared reference when accepted. Rotation adds no lock to gameplay frames. The original identity file continues to bind the journal, game checkpoints and guest secrets.

A [rematch](self-host.md#play-another-match-in-the-same-room) stages a fresh worker and checks its initial private views. The room commits an authenticated transition and preserves seat credentials. Each compatible connection must echo its own challenge before the server accepts new input. This separates two sequences sharing the same ordered stream, without per-frame match identifiers. A full replay verifies each worker baseline and every subsequent step. Recovery matches checkpoints to journal byte positions so a local tick is never ambiguous.

A [forwarded room](self-host.md#host-behind-a-tcp-forward) separates the local listener from its advertised endpoint. Certificates, HTTP authority, browser origin and recovery records use the advertised identity. Only the embedded host player dials the private listener directly. Guest relays require an exact operator-confirmed address for external connections.

Each step consumes at most one action per seat. A game can opt into an online-seat bitmask. The runtime checks declared layouts, exchanges one private batch with the authoritative process, stages the resulting views and optionally syncs the journal. A failed step cannot publish a partially read batch. A successful step advances each participating seat's acknowledgement. The delivery path then selects a frame against that recipient's last baseline. A dropped connection cannot roll back a committed action.

When enabled, a [worker monitor](self-host.md#supervise-a-room-under-load) samples the game process group independently of the tick loop. It can interrupt a blocked group. The room thread owns cleanup, joins the monitor before reaping the game and applies the same budgets during recovery.

A room holds a fixed window of 1,024 commit durations. Reading status calculates percentiles on demand. Short scheduling stalls can trigger up to three immediately due steps. Longer stalls discard excess wall time while keeping revision numbers contiguous. Review [operating limits](validation.md) and [the live protocol](live.md) before choosing a game tick rate.

The same [game contract](layout.md#game-compatibility) identifies compatible clients, pooled rooms and new journals. Admission checks run before seat mutation. The authoritative game still validates every action. A release ID pins the specific signed files independently.

## One computer, four processes

```mermaid
flowchart TB
    A["Client A"] <-->|"Loopback WebSocket"| R
    B["Client B"] <-->|"Loopback WebSocket"| R
    subgraph Server["Authoritative server"]
        R["Robio CLI and runtime"] <-->|"Private local socket, one batch per tick"| G["Headless game process"]
        R <--> H[("Current and previous state")]
    end
    R --> T["JSON test report"]
```

The CLI runs the runtime in the same process. In simulation mode it launches two independent scripted clients and supervises the whole run. Development mode runs an independent game on a separate versioned binary protocol. Bind to loopback by default. The game code is trusted. Client commands require game-side validation. The [TLS host](self-host.md) provides direct network access with per-seat invitations. For closed matches the operator can pin a local client certificate to each seat. TLS authenticates key possession and the gateway enforces seat ownership before admission. A journal binds the ordered certificate IDs with a digest so a restore cannot silently change assignments.

| Part | Owns |
| --- | --- |
| Robio runtime | Event-driven or fixed tick clock, 1–128 live seats, connection epochs, input queues, state commits, replication, history, diagnostics and lifecycle |
| Game process | Map collision, movement, action eligibility, interaction tests, health, scoring, ties and respawn rules |
| Game client | Input sampling, local prediction, pending input replay, remote interpolation, rendering and UI |
| Simulator | Scenarios, scripted clients, injected network faults, assertions, trace comparison and teardown |

The host snapshots the browser page and its [declared resources](live.md#serve-browser-assets) once before game launch. HTTP requests can access only exact entries. The relay downloads the same set in one bounded transfer. Both use the same request handler and download limits.

Each live command runs in its own [process group](self-host.md#worker-limits-and-cleanup) so a failed worker and its helpers can be stopped together before replacement. The game process is trusted server-side code. Optional [worker isolation](self-host.md#isolate-the-game-worker) applies OS restrictions on every launch, including checkpoint loads and supervised replacement. Only the host needs network access and durable room storage. It returns the next state to Robio. Clients submit intent and can never patch the authoritative world. No provider API, database, account service or engine-specific module is required.

## Model the world

A world contains the current tick, map identity, match state and entities. Entities have stable IDs and a generation that changes when an ID is reused. Components are typed groups of game-defined properties. Systems inside the game process apply inputs and rules. Events describe committed changes. Snapshots let clients recover the current state without replaying every event.

Load the static arena once per process and check its content digest at startup. Keep collision geometry with the game. Only replicate changing entities. A moving platform or pickup can be an entity even when the terrain is fixed. A respawn starts a new generation so a delayed interaction cannot affect the new character.

### Replication policy

The game selects the bytes in each private view. Component-level manifest policies remain a design option. A client can use its own internal object model. The following are proposed policies for the duel.

| Component | Visibility | Delivery | Client treatment | Historical data |
| --- | --- | --- | --- | --- |
| Transform and velocity | Both seats | Periodic snapshots | Predict self, interpolate opponent | Position, orientation and movement |
| Stance and collision pose | Both seats | Snapshots and changes | Follow confirmed state | Relevant pose and shape identifiers |
| Health and life state | Both seats | On change and in baselines | Confirm from server | Life and generation boundaries |
| Private inventory | Owner only | On change and in baselines | Display authorized values | Only if rules require it |
| Round score and timer | Both seats | Score changes and clock reference | Derive countdown locally | Round boundaries |
| Presentation effects | Local | None | Derive from state or events | None |

The duel uses two fixed player slots and 16 contiguous integer fields. A linear scan builds a 16-bit change mask, avoiding maps, sorting and per-entity allocation. A full baseline is followed by absolute replacements for changed fields. Encode once for the two identical public views. The encoder falls back to a full frame when it is no larger than a delta. The test suite covers all 65,536 possible masks.

When private state arrives, filter fields and events per seat **before** computing deltas and advancing each baseline. This also applies during reconnect. Ownership identifies a controller. Authority to commit state stays with the server.

## Simulate a tick

The fixture uses 60 ticks per second and 20 snapshots per second. Use integer ticks and a monotonic clock for live play. Tests can advance the same loop using a virtual clock. Rendering and network delivery run independently in live play.

The simulator collects each three-tick script batch over loopback before stepping its virtual clock. Each seat has separate uplink and downlink queues. The [scheduler](../src/latency.rs) samples jitter from the seed, send tick and path. Default scheduling preserves order. In fault mode the sequenced input buffer holds late commands, while the client discards obsolete snapshots and resumes deltas from a full repair frame. Wall-clock I/O timeouts detect dead workers.

Each tick consumes at most one due input per player. An empty queue supplies neutral input, allowing physics to continue without acknowledging a missing command. Input bursts remain queued, so a gap can leave that seat behind until the final drain. Server steps continue to the next snapshot boundary after both seats finish. This tests reliable delivery under latency. The following broader simulation loop includes planned live-play features.

1. **Collect inputs.** Bind each connection to a seat. Reject invalid messages, stale epochs and duplicate actions. Preserve per-seat sequence order within a bounded window. Expire stale continuous input to neutral.
2. **Build the step.** Freeze the tick's input set at a defined cutoff. The game already has its prior state and seed. The runtime attaches a server-derived view tick for each time-sensitive action. Late movement is handled on a future step. Never modify a committed tick in place.
3. **Run the game.** The game advances movement and collision, evaluates eligible interactions, resolves same-tick conflicts, then updates health, score and respawns. It returns the complete proposed state, action decisions and events in one batch.
4. **Commit once.** Check the tick, schema, entity references and output limits. Advance accepted input acknowledgements, world state, history and event IDs together. A missing or invalid response fails the run with the last good tick intact.
5. **Replicate.** Send confirmed events and scheduled snapshots. A new connection gets a full visible baseline. Publish the final state and result even if the round ends between snapshot ticks.

Use one persistent private socket between Robio and the game. The game keeps its prior state. The runtime sends a seven-byte input batch and receives a 37-byte commit per tick, plus action data when needed. Measure serialization and round-trip time inside the tick budget. Optimize the payload if it becomes a bottleneck. Do not make a socket call per entity.

## What each player sees

The reference client keeps three separate views in memory.

1. **Confirmed world.** Decode the next ordered delta against the last confirmed snapshot. Only this representation contributes to the shared view digest.
2. **Local player.** Apply each command immediately using the same fixed-step movement as the authoritative game. Store pending input bytes in a FIFO deque. On delivery, discard the acknowledged prefix, restore the authoritative pose and velocity, then replay only pending commands. Measure the difference between the predicted pose before reconciliation and the corrected pose at the same local time. The optional wall offset makes a controlled mismatch without changing the game process.
3. **Remote player.** Buffer confirmed opponent samples by server tick. Sample a delayed target every virtual tick, dropping obsolete samples while retaining the left bracket. Interpolate positions and velocities linearly and yaw along the shortest arc. Hold the newest pose if the right bracket is missing. Startup uses the initial pose until playback begins.

The [client](../src/client.rs) releases incoming snapshots only on their scheduled tick. The [prediction and interpolation code](../src/sync.rs) works independently of the client's socket. Queues grow with the configured delay and the finite fixture bounds their size. After the final server step the client drains outstanding deliveries and advances remote playback through the last sample. Any pending command, wrong pose or mismatched confirmed history fails the run.

## Resolve a disputed interaction

The [duel rules](../src/combat.rs) use a point on an XY plane and a circular player area. Each client selects a point from the opponent's delayed presentation. The server computes the overlap in world coordinates. This fixture isolates time and position errors without requiring a renderer.

1. At batch submission the runtime derives the viewed tick from the configured interpolation delay and the latest snapshot actually due on that seat's downlink. The client submits coordinates and life generations. It cannot supply a time. Live v2 uses validated references to delivered snapshots as described below.
2. At execution the game checks the action ID, round, current life states and generations. It caps the **total** age at the configured limit. The default of 250 ms covers the reference 100 ms RTT and 20 ms jitter run, where the first action needs 14 ticks (about 233 ms) including the playback buffer. This is a fixture choice, not a production fairness guarantee.
3. The game retains 31 committed samples in a ring for the 500 ms maximum at 60 Hz. Sample zero age from the current pre-damage pose. For fractional ages blend adjacent positions using integer micrometres. Reject samples that cross a death or generation change. The squared distance test includes the exact 300 mm boundary. Historical state is read-only.
4. Evaluate both seats before applying either effect. A 256-bit set per seat tracks processed IDs, including out-of-order IDs. Each hit removes 50 HP. Eliminating an opponent grants one point. Two lethal interactions in a tick can trade. If both reach two points together the result is a draw.
5. After 12 ticks a nonterminal elimination restores the spawn pose, increments generation and restores 100 HP. Prediction resets at life boundaries and remote playback never blends across them. Once either score reaches two, freeze the world and drain any pending inputs and deliveries. Otherwise the round ends when the 180-command scripts finish draining.

The [runtime audit](../src/audit.rs) verifies HP and score transitions independently and reports the requested tick, evaluated tick, clamp status, signed edge margins, eliminations and respawns. The two clients validate action receipts and hash snapshots including life state. A failed assertion ends the simulation with an error.

## Playable FPS

The [live timeline](../src/timeline.rs) schedules commands and private views at the project tick rate. Each connection starts with a full baseline and a fresh set of valid snapshot references. The [browser](../examples/duel/sync.js) predicts local pose, reconciles by sequence and renders the opponent between delivered samples. Movement is shared by specification between the editable client and the [game process](../examples/duel/game.py). The runtime remains independent of units, hit shapes and movement rules.

A shot reports the two adjacent snapshots and interpolation weight last rendered. The runtime verifies the references, computes bounded ages at processing time and supplies those ages to the game. The arena queries the opponent in its historical ring and tests a planar ray from the current authoritative shooter. The server also computes a current-position margin for comparison. The [live protocol](live.md) covers versioning, queue bounds and payloads.

### Twelve players

The [team game](../examples/teams/game.py) keeps 12 dense seat records and one bounded history of positions and life IDs. Shots test the six opposing seats for the closest circle intersecting the ray. This bounds a tick at 72 candidate tests in the open arena. All rays use the same pre-damage world. Apply damage in seat order, credit a lethal hit once and then update the objectives. Only positions rewind. Flags, cart progress and scores use the current world.

The [team benchmark](../src/live/scrimmage.rs) drives the same admission, command queues, game process, timeline and snapshot encoder in virtual time. A barrier separates command submission, server work and independent client decoding. Keep one second of commits to check each delivered view and cumulative acknowledgement against its original tick. The [measurement definitions](live.md#measuring-6v6) describe the differences from a paced room.

### One hundred players

The [Battle Royale game](../examples/royale/game.py) owns interest management. It bins living players by integer cell coordinates, tests each candidate pair once against an inclusive radius and builds symmetric neighbor lists in ascending seat order. For N actors and C candidate pairs, building the lists takes O(N + C) expected time with a hash grid. The worst case is quadratic when players cluster. No cap silently drops nearby opponents. A dense view holds all 99 remote actors. Only the game can access the unfiltered positions in live play.

A v2 layout may opt into [lower-frequency idle snapshots](layout.md#idle-snapshots). The runtime resolves up to eight scalar comparisons to byte offsets at project load. After validating a private view, it checks the old and new values for that seat. Stable inactive states can skip new deliveries. This keeps the network scheduler independent of the game clock. It never suppresses a new acknowledgement, delays a transition until the next idle interval or advances a baseline for an omitted frame.

With [finishWhen](layout.md#finish-a-match), the room also tests one compiled predicate on every seat. It rejects disagreement before committing. A terminal commit releases the worker, discards pending input and drains the protected snapshot on the network clock. The room retains each final view and acknowledgement for resumption. Replaying the same request and verifying the views recovers the decision. No further game record is valid before a rematch. Access records remain independent.

The server stages private views before encoding. Each seat's timeline retains only its own views. Clients reconcile local motion and discard old interpolation history on a visibility exit. The [benchmark verifier](../src/live/royale.rs) independently reconstructs the world from the local record for each seat and compares expected membership with actual IDs using 100 bits of a u128. Its exhaustive scan and the rolling verification buffers belong to the harness. See the [matched broadcast comparison](live.md#workload-and-metrics).

## Reproduction and recovery

Store the live world in memory. An optional simulator trace records the protocol version, seed, initial state, ordered input batches, delivery times, decisions, per-tick states and final trajectory digest. Exclude connection secrets. Traces may contain private game state and stay on the developer's machine.

Replay the reference simulation from its initial state using recorded batches and a virtual clock. Report the first divergent tick and component using recorded reference states. Repeatability is an explicit requirement for the fixture. Third-party engines may need to supply additional state or use tolerant comparisons.

A [pinned relay](live.md#recover-a-player-after-closing-the-browser-or-relay) can outlive the browser's ticket history. For a confirmed join it persists one exact upstream request with a zeroed invitation field. The record uses AES-256-GCM with a random nonce and a key derived by BLAKE3 from the invitation key, protocol, seat, pinned certificate digest, player identity and endpoint. A directory lock serializes writers. Each replacement syncs a private temporary file, renames it and syncs the containing directory before forwarding Welcome. The relay caches the previous request in memory for a browser retry. A read-only recovery probe runs the same admission checks as a real connection and exits before the room rotates any ticket. Host revocation and confirmed ticket rotation still take precedence over a restored record.

A reconnect restores the seat with a new epoch and full baseline. An in-memory room ends on server exit. A [durable host](live.md#durable-host-seats) restores ticket generations and seat grants from the same ordered journal as the game. The host keeps its private keys and access checkpoint separate. With a plain journal, restart with `--resume-from` to verify and recover committed views before admitting players with fresh credentials. Worker restarts can also reuse the journal while keeping sockets connected. With opt-in [game checkpoints](live.md#game-checkpoints) a durable room authenticates an exact prefix, reconstructs all access controls and acknowledgements from the log, then resimulates only the suffix. Offline replay checks every step independently. See [live recovery](live.md) for limits. Peer hosting, distributed simulation and managed infrastructure remain separate concerns.
