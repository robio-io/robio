# Robio architecture study guide

**A player bids a six, loses the connection, and returns after the host restarts. Who knows about the bid? Can the player bid again?** Answer those questions and you can explain most of Robio.

One room owns the order of play. A separate game process decides what each action means and what each seat can see. The runtime commits a complete set of views, then delivers them independently. This separation lets the same server run a private card table and a 100-player arena.

| Study path | What to practice |
| --- | --- |
| [Room and tick](#1-who-owns-what) · [Cards](#2-follow-one-private-bid) | Draw the process boundaries and trace one command through a crash. |
| [Replication](#3-how-a-private-view-becomes-a-frame) · [Latency](#4-which-moment-did-the-shooter-see) | Choose a delta base, reconcile movement and calculate a rewind. |
| [Admission](#5-who-can-come-back) · [Recovery](#6-what-survives-a-crash) | Explain each retry using the information available to the caller. |
| [Scale](#7-what-limits-a-room) · [Release](#8-how-a-game-reaches-players) | Read a benchmark, budget a room and plan a rollout. |
| [Labs](#9-reproduce-the-evidence) · [Staff and principal questions](#10-design-review) | Test predictions, then defend a design under changing constraints. |

This guide covers the local and self-hosted runtime. The [implementation plan](v1.md) records the development sequence. The trade-offs below explain the consequences of the current code. Future designs appear as questions. Use a Mermaid-capable Markdown viewer for the diagrams.

## 1. Who owns what?

A **room** keeps seat assignments and can host successive **matches**. A **seat** is a numbered player slot with its own private view and input history. A **connection** can disappear while the seat remains claimed. A **tick** or **revision** identifies a step within one match.

```mermaid
flowchart TB
    C["Browser or native client"] -->|"Join over TLS"| G["Gateway and admission workers"]
    O["Local operator"] -->|"Private Unix socket"| K["Room control"]
    subgraph H["One Robio host process"]
        G -->|"Checked connection"| R["Room thread"]
        K -->|"Operator requests"| R
        R -->|"Committed views"| T["Per-seat delivery"]
    end
    C -->|"Ordered gameplay intents"| R
    T -->|"Full or patch over WebSocket"| C
    R -->|"One batch per step"| W["Game worker process"]
    W -->|"One view per seat"| R
    R -->|"Optional commit and access records"| J[("Private room storage")]
```

The gameplay arrows use the socket handed off by admission. When the host generates its own certificate, players can use a local [guest relay](../src/live/guest.rs) that checks the certificate pin. Local `dev` uses loopback. The CLI and live room run in the same Rust process.

| Owner | Decision | Why the boundary matters |
| --- | --- | --- |
| [Gateway](../src/live/gateway.rs) and [admission](../src/live/admission.rs) | Check the endpoint, credentials and protocol. Queue a candidate for the room. | Bounded workers handle slow handshakes. The room rechecks the grant because revocation may have raced with admission. |
| [Room loop](../src/live.rs) | Order inputs, own connections, advance time and publish commits. | A single writer gives concurrent joins, operator changes and gameplay a serial order. A slow step delays the room. |
| [Game worker](../examples/loop.py) | Maintain the world, validate actions, resolve ties and serialize each view. | A language-neutral socket keeps game rules portable. The cost is serialization and a synchronous round trip per step. |
| [Client](../examples/client.js) | Sample controls, decode its view and render a prediction. | Immediate local feedback is possible even when confirmation is slow. The client must correct mistakes. |
| [Local control](../src/live/control.rs) | Request invitations, revocation, placement, TLS reload and rematches. | Player connections never receive operator privileges. The room thread applies the changes. |

### Follow the live clock

- **Live v1** supports `tickHz: 0` for action-driven games like Cards. A fixed rate is also possible. **Live v2** requires a fixed rate of 1–128 Hz and adds timed intents, delivery scheduling and rewind. Both support 1–128 seats.
- **Tick zero** initializes all seats with empty commands. Fixed steps normally run while a seat is online. Optional `presence` samples a bit per seat just before a step. A change can wake a quiet table or trigger a final step after the last disconnect. A silent connected player and an absent player can both have empty commands.
- **Time under load** uses monotonic deadlines. The [scheduler](../src/live/metrics.rs) allows up to three immediately due steps after a stall. It discards excess wall time while keeping revisions contiguous. A long pause slows game time. Unlimited catch-up could keep an overloaded room behind indefinitely.

**Watch the version numbers.** [Scripted Duel v3](protocol.md) is a separate Rust fixture with a 60 Hz virtual clock, 20 Hz snapshots and a replayable delivery trace. [Playable Duel](../examples/duel/game.py) uses the live v2 worker interface. The fixture's packet sizes, history and respawn timings belong to that fixture. The live protocol is documented in [live.md](live.md).

## 2. Follow one private bid

Start with [the Cards rules](../examples/cards/game.py) and cover up [the expected views](../examples/cards/scenario.json). Seat 0 holds 1, 4, 6. Seat 1 holds 2, 3, 5. Seat 0 sends `[1, 6]` for round 1. Predict which bytes change on **each** connection.

```mermaid
sequenceDiagram
    participant A as Seat 0
    participant R as Room
    participant W as Cards worker
    participant J as Journal
    participant B as Seat 1
    A->>R: Intent seq 1, round 1, card 6
    R->>W: Tick 1, bid from seat 0, empty seat 1 input
    W-->>R: Two private views
    R->>R: Validate the complete batch
    opt Journaling enabled
        R->>J: Append request and chained digests
        J-->>R: Sync completes
    end
    R-->>A: Full, tick 1, ack 1, bid 6
    Note over R,B: Unchanged view and ack, v1 sends nothing
    B->>R: Intent seq 1, round 1, card 3
    R->>W: Tick 2, empty seat 0 input, bid from seat 1
    W-->>R: Both views reveal the resolved bids
    R->>R: Validate and commit tick 2
    R-->>A: Round 2, score 1 to 0, ack 1
    R-->>B: Round 2, score 1 to 0, ack 1
```

The [layout](../examples/cards/layout.json) is `round | scores | revealed cards | own bid | remaining hand`. Separators below are for reading only.

| Tick | Seat 0 view | Seat 1 view | Acks for seats 0, 1 |
| --- | --- | --- | --- |
| 0 | `1 · 0 0 · 0 0 · 0 · 1 4 6` | `1 · 0 0 · 0 0 · 0 · 2 3 5` | 0, 0 |
| 1 | `1 · 0 0 · 0 0 · 6 · 1 4` | `1 · 0 0 · 0 0 · 0 · 2 3 5` | 1, 0 |
| 2 | `2 · 1 0 · 6 3 · 0 · 1 4` | `2 · 1 0 · 6 3 · 0 · 2 5` | 1, 1 |

**Tick, sequence and acknowledgement answer different questions.** The tick orders room steps. A sequence orders one seat's commands. The cumulative acknowledgement (ack) tells that seat how far the game has processed its stream. Tick 2 can carry ack 1 for both players. The worker still decides whether an action succeeds.

Try submitting `[1, 4]` from seat 0 on a fresh sequence before the opponent bids. It fits the layout. The worker sees an existing bid and ignores the request. The ack advances and the original six remains locked. Repeating the old transport sequence would be filtered earlier. These two protections cover different mistakes.

### Where does the step become visible?

Read [`serve`, `Seat` and `Game`](../src/live.rs) alongside [`Session::commit` and `Session::publish`](../src/live/journal.rs). The live path goes through `Session` even when storage is disabled.

1. **Collect.** The connection identifies the actor. Check framing and optional layout bounds. A sequence gap or invalid message closes that client. A v2 socket can supply a burst of up to four reads per loop. The room consumes at most one due intent per seat per step, in sequence order.
2. **Freeze the input set.** Encode tick, seat count, optional presence mask and commands in seat order. A missing command has length zero. In v2 each command slot also has three timing bytes. A slow player need not hold up everyone else.
3. **Run the worker once.** A persistent, full-duplex Unix stream on descriptor 0 carries the batch. Each input has at most 512 game bytes. The worker returns a length and 0–8,192 bytes for every seat, including absent ones. This keeps a reconnecting player's view current.
4. **Stage and validate.** Read all views into separate buffers. Check lengths, declared fields and agreement on any terminal condition. A partial reply cannot update one player. The worker may already have changed its internal state, so recovery must reconstruct the last committed world before retrying.
5. **Commit and deliver.** With journaling, append and sync before publication. Then advance acks for consumed commands, schedule private views and swap buffers. A failed socket write disconnects that player. A committed bid survives a lost reply.

The room commits a batch together. **Players can observe that commit at different times.** An external effect such as granting a permanent item needs its own retry and persistence design.

## 3. How a private view becomes a frame

The worker decides what a recipient may know **before** the encoder sees the view. Hiding a field in the renderer would still deliver the secret. A layout validates structure and ranges. It cannot tell whether an opponent should know a card.

```mermaid
flowchart LR
    W["Private world"] --> V["Filter for seat i"]
    V --> S{"Schedule?"}
    S -->|"Skip"| K["Keep sent baseline"]
    S -->|"Queue"| Q["Choose newest due view"]
    Q --> E["Compare bytes"]
    B["Last sent view for i"] --> E
    E --> F["Full, Delta or Sparse"]
    F -->|"Advance this stream"| B
```

In [v2 delivery](../src/timeline.rs), suppose tick 40 was sent, 41 is delayed, and 42 becomes due first. Encode 42 against 40. Discard 41 when it arrives late. A patch from 41 to 42 could omit a byte changed only at 41, silently corrupting the client. Skipping a new sample still lets previously queued samples drain.

**Why does the last sent view suffice?** WebSocket preserves message order on a surviving connection. Later patches can depend on earlier frames without a separate snapshot acknowledgement. The cost is head-of-line blocking. A lost TCP segment can delay fresher updates behind it. When a send fails, Robio closes that stream and starts the next one with Full.

Robio's [fault scheduler](../src/latency.rs) operates before those writes. It samples by seed, path and send tick. Under simulated loss, transient snapshots can disappear. Inputs and protected updates get a delayed retry. A delayed input blocks later commands from that seat, while a newer due snapshot can supersede an older one. This is why the same simulated impairment affects controls and visible motion differently.

[`frame`](../src/live.rs) adds a common nine-byte header for opcode, tick and ack. For an equal-length view of `N` bytes with `K` changed bytes, compare these body sizes.

| Encoding | Body size | Example with 80 bytes and 2 changes |
| --- | ---: | ---: |
| Full | `N` | 80 |
| Delta, one mask bit per byte plus absolute replacements | `ceil(N / 8) + K` | 12 |
| Sparse, negotiated offset and value triples | `3K` | 6 |

That sparse frame costs **15 bytes** with the header. At five changes, Delta and Sparse tie at 15 body bytes and Delta wins. At 70 changes the mask ties Full and Full wins. A changed length or fresh connection forces Full. This explains the bid at tick 1, where seat 0's hand shrinks.

**Three ways to lower outbound work have different consequences.**

- **Interest filtering** changes the content. [Royale](../examples/royale/game.py) includes visible opponents. A visibility exit must also remove stale client presentation data.
- **Delta encoding** changes representation. Decode into confirmed bytes and keep predictions separate. A new Full after resumption replaces the old base.
- **Idle snapshots** change cadence. A compiled predicate can stagger refreshes by seat. New acks, watched transitions and length changes still schedule updates. Skipped frames save traffic while the worker keeps stepping and the journal keeps growing. See [delivery policy](layout.md#idle-snapshots).

## 4. Which moment did the shooter see?

A real-time client maintains three representations. Each solves a different timing problem.

```mermaid
flowchart TB
    S["Confirmed snapshot, ack 18"] --> C["Confirmed bytes for next patch"]
    S --> L["Restore local pose"]
    P["Pending inputs 17, 18, 19, 20"] --> D["Remove 17 and 18"]
    D --> L
    L --> A["Replay 19 and 20 for local display"]
    S --> H["Buffer remote poses by revision"]
    H --> I["Interpolate a delayed remote pose"]
    I --> F["Attach displayed samples to a shot"]
```

[Prediction](../examples/duel/sync.js) applies movement as soon as the transport accepts it. Reconciliation starts from the server pose and replays the unacknowledged suffix. Reapplying all inputs would count 17 and 18 twice. On death or a new life the client clears obsolete motion. HP and score come from the server.

Remote playback spends a little latency to absorb uneven delivery. It interpolates between two confirmed poses, holds the newest on starvation and avoids blending across a death or respawn. Increasing the buffer smooths jitter but makes targets appear further in the past.

### Work a shot by hand

Suppose the last adjacent snapshots **sent to this seat** were 100 and 103. The player sees the midpoint. The shot reaches execution at tick 108 in a 30 Hz game.

1. The client sends left 100, span 3 and weight 128. Display time is `100 + 3 × 128/256 = 101.5` ticks.
2. [`Display::parse`](../src/timeline.rs) checks adjacency in the last 256 sent revisions for that connection. If 102 was also sent between them, this pair fails. A held pose uses zero span and weight.
3. The requested age is `108 − 101.5 = 6.5` ticks, about 217 ms. The default 250 ms cap permits it. With a 100 ms cap the oldest permitted time is tick 105. The runtime converts the bounded time to ages and a blend weight for the worker.
4. [Duel](../examples/duel/game.py) queries the target's history, checks life generations and tests a ray from the shooter's current authoritative pose. It evaluates shots before applying damage, allowing simultaneous hits. Scores, cooldowns and the world clock stay current.

The runtime can check that it sent those samples. It cannot prove what a player rendered. A larger rewind cap helps delayed shooters and can make a defender feel hit after reaching cover. Choose a policy using both players' experience.

## 5. Who can come back?

An invitation grants access to a seat. A resume ticket proves continuity after a claim. A short-lived attempt secret lets a client recover a reply during ticket rotation. The game contract checks compatibility. Keep these roles separate when diagnosing a failed join.

### Checked join with ticket confirmation

```mermaid
sequenceDiagram
    participant C as Client
    participant R as Room
    participant D as Durable storage
    C->>C: Save fresh attempt secret
    C->>R: Checked join, credentials, flags and contract
    R->>R: Recheck grant, choose seat, rotate ticket
    R->>D: Sync access changes and checkpoint
    R-->>C: Welcome with new ticket
    C->>C: Verify reply and save ticket
    C->>R: Confirm new ticket
    R->>D: Sync confirmation and checkpoint
    R-->>C: Full at latest revision and ack
    C->>R: First new intent at ack plus one
```

This is the [durable path](live.md#recover-a-lost-welcome). An in-memory host skips the disk operations. A pending confirmation counts as offline and receives no game view. The server can advance for other players in the meantime.

| Last thing the client knows | Next action | Reason |
| --- | --- | --- |
| Sent the join, missed Welcome | Retry the same pending request with the saved attempt secret within the original 30-second window. | The host can return the already issued ticket. Retries never extend the deadline. |
| Saved Welcome, lost Confirm or Full | Start a new resume with the saved ticket and a fresh attempt secret. | Confirmation may already have retired the previous attempt. |
| Sent an action, missed its ack | Resume, inspect the latest Full and ack, then decide whether any action remains necessary. | The command may have committed before the connection failed. |
| Contract rejected or access revoked | Stop retries. Resolve the version or ownership problem. | A fallback to a weaker handshake would defeat admission checks. |

A successful new resume replaces the old socket, rotates the ticket and clears queued v2 inputs, deliveries and sample references. The new Full establishes the only valid base for that stream. The [browser transport](../examples/client.js) watches for stalled confirmation or acknowledgement progress. An idle v1 table with no pending command can legitimately remain quiet.

### Seat allocation and connection options

- **Invited player.** Give each player their own invitation. A [fixed roster](self-host.md#require-a-player-key-for-each-seat) also binds that seat to a player certificate. Reissuing a claimed seat can expose its previous owner's private state.
- **Shared group.** The client persists a room-specific guest secret before requesting a reservation. A [bounded queue](../src/live/control/drop_in.rs) handles requests. Up to eight can share a durable sync. A retry with the same profile recovers its assignment. Gameplay still uses a private seat credential. New profiles can consume more seats.
- **Party.** A local dispatcher tries a fixed, ordered list of pools. A successful booking reserves the whole party in one room using a 128-bit seat mask. An uncertain response stops the search. Releasing unused links preserves claimed seats, including disconnected players.
- **Guest relay.** With a generated certificate, the relay checks the host pin and serves the browser locally. It can persist an encrypted recovery request and probe eligibility without rotating a ticket. A browser-trusted endpoint can serve direct HTTPS and secure WebSocket connections. See [guest recovery](live.md#recover-a-player-after-closing-the-browser-or-relay).

**Why remember a refusal?** Imagine pool A is full, B books the party, and B's reply is lost. A seat opens in A. Without A's recorded refusal, a retry could book both rooms. The [retry ledger](../src/live/control/retry.rs) binds the request to the ordered room identities and checks the party arguments. It retains up to 16,384 distinct decisions per room and refuses new IDs at capacity. Durable pools recover this history. The safety cost is finite placement capacity and a need to retain the original request parameters.

### End of match versus end of room

```mermaid
stateDiagram-v2
    [*] --> Waiting
    Waiting --> Playing: Confirmed players and work
    Playing --> Waiting: No players or pending work
    Playing --> Draining: All views satisfy finishWhen
    Draining --> Finished: Final snapshots delivered
    Finished --> Finished: Resume with final Full
    Finished --> Switching: Operator rematch
    Playing --> Switching: Operator ends current match
    Switching --> Playing: Ready seat gets fresh Full
    Switching --> Waiting: No ready seats
```

These are conceptual states. A terminal v2 commit requires agreement on **whether play ended**, even if winner and loser see different values. It freezes the tick and acks, stops the worker and discards outstanding commands. Network time continues so the protected final view can drain. Clients that negotiated `Finished` verify its tick and ack against the final view, discard predictions and treat repetitions as liveness.

A durable [rematch](self-host.md#play-another-match-in-the-same-room) stages a fresh worker, checks the original tick-zero views and records a transition. Claims and tickets survive. Commands and acks start over. On a compatible socket the server ignores old intents until the client echoes its match number and unique challenge. This uses WebSocket ordering to separate identical sequence numbers across matches. A slow seat can reconnect later without blocking others. Its first new Full can already have a positive tick.

## 6. What survives a crash?

| Mode | Worker dies while host survives | Entire host restarts |
| --- | --- | --- |
| In memory | Room stops on worker failure. | Start a fresh room. |
| `--journal` | Reconstruct and verify the committed baseline, then retry a failed exchange when eligible. | `--resume-from` recovers game history with fresh access credentials. Preserve seat assignments separately. |
| `host --state` | Same recovery, optionally accelerated by a game checkpoint. | Reopen the private directory with matching game and host settings. Recover claims, revocations, ticket generations and placement decisions as well as play. |

A supervised restart requires a journal. A second failure within 60 seconds of a successful restart stops the room. A worker exchange defaults to a five-second deadline. The optional step limit bounds the exchange after initialization and excludes journal sync and delivery. The [worker process group](../src/process/worker.rs) and [resource monitor](../src/process/budget.rs) support cleanup and interruption of blocked work.

**Replay depends on determinism.** Keep rules, assets and dependencies stable. Seed randomness and preserve its state. Use recorded inputs and ticks for decisions. Reading a wall clock or calling a mutable external service during a step can change the result on replay.

### One log, two kinds of checkpoint

[The journal](../src/live/journal.rs) stores the ordered worker request, including applicable presence and timing, and chained digests covering requests and private outputs. Inputs can be sensitive plaintext. Replaying a live journal requires the game and its dependencies. The log alone cannot reconstruct arbitrary hidden state without executing those rules.

```mermaid
flowchart TB
    J["Read journal in order"] --> A["Validate records and rebuild acks and access"]
    A --> Q{"Usable game checkpoint?"}
    Q -->|"No cache or full replay"| Z["Run worker from tick zero"]
    Q -->|"Verified build and exact prefix"| L["Load saved worker state"]
    Z --> V["Recompute private views for replayed steps"]
    L -->|"Replay suffix"| V
    V --> M{"Expected digests agree?"}
    M -->|"No"| X["Stop on divergence"]
    M -->|"Yes"| B["Recovered game baseline"]
```

- **Access checkpoint.** Durable admission records and the private [room identity and access state](../src/live/state.rs) protect continuity. The host refuses a journal missing a checkpointed access change. An offline journal-only replay checks game outputs and checksums. It lacks the private evidence to authenticate host access.
- **Game checkpoint.** A disposable [worker cache](../src/live/checkpoint.rs) accelerates reconstruction. At an interval of 900, Robio saves tick **899** before executing 900 and installs the image only after 900 commits. Recovery must verify at least one subsequent response. The cache binds to the build, byte position and exact journal prefix. Two different matches can both contain tick 899.
- **Full replay.** Offline replay reruns every game step. A matching output history proves agreement on observed bytes. A missing hidden field can escape detection until a later interaction uses it. Test restores before reveal, respawn, inventory transfer and other delayed consequences.

### Return to the lost six

| Failure point | What follows |
| --- | --- |
| Worker removes the six, writes only seat 0's view, then exits | No new batch is published. An eligible journaled restart restores the previous committed views and acks and retries the pending tick. |
| Host loses power during the journal write | The client has no confirmation. Inspect verified records. A torn final record can be copied out as a verified prefix with `--repair-to`. A corrupted complete record or divergent result stops verification. |
| Sync completes, host exits before sending seat 0's snapshot | The bid is in committed history. A durable resume returns ack 1 and the locked bid if the opponent has yet to act. Seat 1 still sees no bid. |
| Opponent bids during the disconnect | The latest Full can already show round 2. The old round is closed. Both players see the revealed pair. |

A [backup](self-host.md#back-up-and-restore-a-room) contains the host identity, access checkpoint and journal. Keep the game release, external dependencies, backup key and trusted latest receipt separately. Restore verifies history and leaves the room stopped. An authentic older copy can revive revoked access. Check freshness and prevent the old writer from serving before starting a restored copy.

## 7. What limits a room?

Start with three budgets. **Time** controls whether the room keeps pace. **Bytes** determine delivery cost and queue pressure. **Storage** limits how long a durable room can run. Optimizing one can leave the other two unchanged.

### What did filtering save?

[Royale's grid](../examples/royale/game.py) bins living players in cells one sight radius wide. Each player checks earlier players in its own cell and eight neighbors. Exact distance decides visibility at the inclusive 800-unit boundary. Each qualifying pair adds both directions. Stable seat order makes views predictable. In a dense final circle all 100 living players could see 99 others, yielding 4,950 candidate pairs and 9,900 directed opponent records per step.

The graph uses a local release build, 100 loopback clients, seed 42 and **90 input ticks** at 30 Hz. Each bar counts aggregate delivered snapshot bytes including initial baselines and drain. The broadcast control keeps the same delta encoder. Both runs under each profile matched on ordered inputs and world history.

```text
Delivered snapshot bytes                         One block ≈ 65 kB

Clean     broadcast  ████████████████████████████████████████  2,576,500
          grid       █████                                       321,900

Jitter    broadcast  ████████████████████████████████          2,077,441
          grid       ████                                        265,236

Impaired  broadcast  █████████████████████████                 1,606,947
          grid       ███                                         212,334
```

| [Profile](live.md#measuring-6v6) | Grid savings vs broadcast | Grid updates per client per second | Grid p95 ack, virtual ms |
| --- | ---: | ---: | ---: |
| Clean | 87.5% | 30.0 | 33.3 |
| Jitter | 87.2% | 23.3 | 166.7 |
| Impaired | 86.8% | 17.2 | 433.3 |

**Compare the bars within each profile.** In the clean opening, a living observer saw about 6.2 opponents on average. A crowded endgame changes that ratio. Across profiles, impairment reduced delivered updates and increased ack age. Fewer delivered bytes can mean a staler client. The faults run above TCP, and the counts exclude TLS, retransmissions and browser work. These measurements answer a narrow question about filtering in the opening three seconds of input.

The [independent verifier](../src/live/royale.rs) checks membership against exhaustive distances. `interest.bandwidthSavingsPct` compares filtering to broadcast. `traffic.snapshotSavingsPct` compares patches to Full for the same selected views. Adding the two percentages would mix denominators.

### Budget a 30 Hz room

- **Time.** One period is 33.33 ms. Budget input processing, worker exchange, validation, durable I/O, encoding and delivery, with headroom for admission and scheduling. [Room status](../src/live/control.rs) reports `recentStepUs` over up to 1,024 commits. This timer wraps `Session::commit`. Check `lateLoops` and `discardedWallUs` too, since they capture scheduling effects outside that timer. [Accelerated benchmarks](live.md#measuring-6v6) use a different timing boundary.
- **Bytes.** Suppose all 100 seats receive an 8,192-byte Full plus nine header bytes every tick. That is `100 × 30 × 8,201 = 24,603,000` bytes/s, about 197 Mb/s before framing. This is a hypothetical worst-case payload calculation. The actual game encodes much smaller views.
- **Storage.** The journal stops before exceeding 256 MiB or 1,000,000 simulation steps across matches. At 30 Hz the step limit alone gives about 9.26 hours of continuous play. A 100-seat v2 request with no presence mask or commands still needs `5 + 100 × 5` bytes plus 68 journal bytes. At 30 Hz that consumes roughly 17.2 kB/s, reaching the byte limit in about 4.34 hours even before active inputs and access records. Checkpoints accelerate recovery without shrinking the log.

## 8. How a game reaches players

1. **Integrate.** [Onboarding](../src/onboard.rs) inspects filenames and scaffolds a sidecar. [Project loading](../src/project.rs) validates `robio.json`. [Layout compilation](../src/layout.rs) resolves fixed offsets, ranges and optional repeated rows. Port the actual rules and renderer, then write opposing-seat expectations.
2. **Bind the right identities.** A `contractId` covers protocol, seats, tick rate, presence, ruleset and compiled layout. Change `ruleset` for incompatible semantics even when byte lengths stay identical. Checked joins compare the contract before claiming a seat. Enable `requireContract` after migrating legacy clients. A `developerId` identifies a signer. A `releaseId` pins the signed build. None of these assigns a player to a seat.
3. **Test a staged copy.** [Preflight](../src/preflight.rs) checks package integrity, direct and wire scenarios, applicable checkpoint and v2 load checks, a local TLS restart, resumed access and replay. It verifies files again after execution. Exercise the actual renderer and target network separately.
4. **Export and deploy.** [Publish](../src/release.rs) creates a signed local directory. Verify trusted signer and release pins on the target and supply the interpreter and dependencies. The [asset server](../src/assets.rs) snapshots explicitly public resources. Keep journals, keys and private game data outside that set.
5. **Operate.** Keep administrative access local. A TCP forward separates the listen address from the advertised endpoint used by TLS and browser checks. A [TLS reload](self-host.md#renew-a-tls-certificate) affects subsequent connections. Existing sockets retain their configuration. Monitor scheduling, worker limits, failed sends, reconnects and log headroom.

The operating assumption is a **trusted game on a trusted host**. A signature authenticates a build. Process separation, [optional isolation](../src/process/isolation.rs) and worker budgets limit some failures. Hostile multi-tenant execution, automatic regional failover and managed hosting remain separate design problems. See [operating boundaries](self-host.md#operating-boundaries).

## 9. Reproduce the evidence

Run from a trusted checkout with the [pinned Rust toolchain](../rust-toolchain.toml), Python 3.9+ and permission to open loopback sockets. Use the same shell for all three labs. The commands create a temporary working directory and use the local release build. Keep traces and private game data local.

### Lab A · Can a hidden bid survive a restart?

```sh
cargo build --release --locked
bin="$PWD/target/release/robio"
lab=$(mktemp -d)
"$bin" init "$lab/table" --example cards
"$bin" test "$lab/table" --json
"$bin" test "$lab/table" --wire --checkpoint-at 1 --json
"$bin" preflight "$lab/table" --json
```

Predict the final acks before running. The direct and wire runs should agree on `viewHash` and pass six checks. Look for `wire.acks` of `[1,1]` and `checkpoint.comparedViews` of 2. The second worker must resolve the hidden bid after loading tick 1. In preflight inspect `host.reopened`, `host.ticketRotated` and `host.replayVerified`. The [durable player tests](../tests/players.rs) go further by killing a host and checking that private hands survive.

### Lab B · Can an incorrect prediction leave server history intact?

```sh
"$bin" simulate --example duel --seed 42 --rtt-ms 100 --jitter-ms 20 --wall-error-mm 100 --record "$lab/duel.trace" --json
"$bin" replay "$lab/duel.trace" --json
```

In the recorded run seat 0 corrected once by 100 mm. Both seats acknowledged 180 inputs, and replay matched `stateHash`. Inspect the first shot at tick 36. The target was 1 mm inside the boundary at tick 22 and 699 mm outside at execution. Explain why the [trace replay](../src/replay.rs) needs a delivery schedule while a live journal records the validated timing supplied to the worker.

### Lab C · Does a smaller view change the game?

```sh
"$bin" benchmark --example royale --seed 42 --ticks 90 --json
```

For each entry in `runs` compare `traffic.snapshotBytes` with `broadcast.traffic.snapshotBytes`. Recalculate `100 × (1 − grid / broadcast)`. Under `assertions`, check `sameWorldAsBroadcast`, `interestVerified` and `allDeliveredViewsVerified` before interpreting savings. Repeat with a longer input horizon to see how density affects the result. [The benchmark tests](../tests/royale.rs) show which hashes should agree and how the continuous control differs.

## 10. Design review

Answer each prompt before opening the notes. At staff level, identify the invariant, walk a failure through the code and give a test that could disprove your answer. At principal level, also define the service promise, migration path, operating cost and rollback condition. The proposed extensions below are design exercises.

### Staff engineer

**S1. A worker returns a valid winning view for seat 0, then hangs halfway through seat 1. Where would you put a timeout? What can the next worker safely retry?**

<details>
<summary>Review notes</summary>

Bound the whole exchange, including request writes and all response reads. A per-read timeout could let a trickle of bytes extend a step indefinitely. Keep old views and acks until the complete batch validates. With a journal, restore the last verified state, compare every view and ack, and retry the pending batch once within the restart policy. Fault the worker after its first response and verify one committed outcome. See [interrupted steps](../tests/players.rs).

</details>

**S2. An optimization computes all patches against the last committed tick before deciding which frames to send. Can you break it by changing just two bytes?**

<details>
<summary>Review notes</summary>

Take an 80-byte view and watch its first two bytes. Send `[0,0]`, skip `[1,0]`, then deliver `[1,1]`. A patch against the skipped tick changes only the second byte. The client ends at `[0,1]`. Use the last sent view on that connection after selecting the newest due sample. Test skipped, reordered and resized views in [the timeline tests](../src/timeline.rs).

</details>

**S3. The runtime accepts a player's shot referencing ticks 100 and 103. A reviewer says that proves the player saw the target. What evidence is missing?**

<details>
<summary>Review notes</summary>

The server knows the pair was adjacent in that connection's sent history. It lacks proof of presentation or honest sampling. Require current eligibility, life continuity and bounded age. Test a target that respawns between those samples and compare outcomes at the cap boundary. Track both overturned current-position misses and defender complaints before changing the policy.

</details>

**S4. At 30 Hz, recent commit p99 is 4 ms, yet players report half-second pauses. Which measurements could distinguish three causes?**

<details>
<summary>Review notes</summary>

Compare `lateLoops` and `discardedWallUs` with commit samples to find time outside the timer. Check lifetime peaks and checkpoint timings for rare stalls a windowed p99 can hide. Compare ack age, delivered snapshot frequency, client frame times and transport stalls per seat. A stalled browser, an ordered uplink queue and a room-wide pause produce different correlations. Reproduce on a paced host with concurrent clients.

</details>

**S5. A dispatcher times out calling room A. Capacity is available in B. Why delay placement, and how would you test that choice across a restart?**

<details>
<summary>Review notes</summary>

A may have committed. Retain the request ID, room order, player count and contract, then retry against the same durable identities. Test both a lost acceptance and an earlier refusal followed by a lost acceptance elsewhere. Reopen A with free space. A retry must return the original decision or a stale result. Inspect [host tests](../tests/host.rs) and [durable pool tests](../tests/players.rs).

</details>

**S6. A rematch begins while three old moves remain in flight. Why can the client safely restart numbering at one? What breaks on unordered delivery?**

<details>
<summary>Review notes</summary>

The room clears queues and ignores intents until the matching challenge echo arrives on the same ordered stream. The client clears old state before echoing and waits for Full. With unordered packets an old intent could arrive after that barrier. An alternative transport needs an explicit match and connection generation or an equivalent isolation guarantee. Test delayed old moves, a copied echo and one silent seat.

</details>

### Principal engineer

**P1. A tournament requires zero loss of acknowledged bids after a machine failure and a 10-second regional failover. Would you commit to it with the current host?**

<details>
<summary>Review notes</summary>

Local sync and offline backups cannot establish those guarantees. Clarify which failures must be tolerated and whether play may pause during a partition. To preserve acknowledged bids across the required failure domain, replicate game and access decisions durably before acknowledging, enforce one writer with fencing, and bound restore and routing time. Price the added commit latency. Rehearse a partition during a ticket rotation, measure recovery to the first valid Full and reject promotion when freshness is uncertain.

</details>

**P2. Product wants 1,000 players in one shrinking arena. Which limit would you change first, and what would make you redesign the simulation?**

<details>
<summary>Review notes</summary>

Define density, permitted visibility, interaction range and tick target first. Audit one-byte seat fields, 128-bit masks, view limits, journals, verification and clients. Model the crowded endgame separately from average play. Compare independent rooms, a larger single writer and spatial partitioning against cross-boundary combat and privacy requirements. Prototype the worst density and measure tick tails, egress and recovery. Require a clear owner for each interaction before splitting authority.

</details>

**P3. A new client changes a field from distance in centimetres to millimetres without changing its type. How would you roll it out while old rooms can still recover?**

<details>
<summary>Review notes</summary>

Change the ruleset, generate a new contract, update fixtures and transport markers, and pin each release. Upgrade relays and hosts for negotiation first. Route new matches by contract while old rooms drain on their original builds. Keep old dependencies for replay. Verify stale joins cannot mutate claims. Roll back new placements independently of running rooms. A cross-version migration needs its own state conversion and equivalence tests.

</details>

**P4. A permanent inventory grant must happen once despite reconnects, worker replay and a timeout from the inventory service. Where should the guarantee live?**

<details>
<summary>Review notes</summary>

Keep replay deterministic and free of external writes. Design a durable record of a committed grant with a stable operation ID scoped to the player, match and award. Close the crash gap between committing the game and recording the grant, for example by deriving a replayable outbox from committed events. Make the inventory service deduplicate the ID atomically with the balance change. Test lost replies, redelivery and backup rollback. A per-seat sequence can restart in another match.

</details>

**P5. A managed service wants to run uploaded game workers on shared machines. What evidence would you require before the first tenant?**

<details>
<summary>Review notes</summary>

Document which components see player secrets and who controls dependencies, assets, worker code and operator access. Define isolation for compute, files, network, credentials and private storage. Bound whole-service resource use and test interference between rooms. Require independent containment review, a tenant shutdown path, restoration drills and a decision on which workloads must remain dedicated. A passing gameplay preflight leaves these questions open.

</details>

**P6. The impaired run delivers fewer bytes. A team proposes moving all traffic to datagrams. What experiment would justify the migration?**

<details>
<summary>Review notes</summary>

Start with a player-visible objective such as p99 input-to-confirmation time or remote pose age. Separate replaceable snapshots from ordered joins, commands, rematches and terminal results. Specify baseline acknowledgement, full repair, congestion handling and stale-generation rejection. Run matched workloads over real impaired paths and compare correctness, tail latency, total network bytes and operating cost. Keep the current transport available during a staged rollout and revert on divergence or worse tail behavior.

</details>

**Final whiteboard exercise.** Draw the private bid from memory. Mark the last point where the worker can fail without publishing a result, the first point where a lost reply can hide a durable outcome, and the exact state a returning player needs. Then repeat for a timed shot. The extra state you draw should explain why the live v2 timeline exists.
