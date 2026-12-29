# Protocol conformance v1

Robio defines the admission and delivery rules. A game defines an input grammar, a view grammar and the meaning of its actions. The version below describes the verification policy. The existing WebSocket versions remain 1 and 2.

## Validate a custom game

Run `robio conformance --json` on a trusted project. The CLI derives its tests from the actual worker, layout and client. A game cannot select a weaker profile, set a passing verdict or supply JavaScript for the verifier. `scenario.json` is separate and supplies game-specific expectations.

1. Declare the existing binary messages in `layout.input` and `layout.view`. Use a nonempty ruleset and `requireContract: true` for checked joins. Update the client contract after changing a wire field. Keep the original WASM FPS command at three bytes. For variable WASM commands and private views use [ABI 2](layout.md#custom-wasm-games).
2. For a checked keyboard game, describe each action in `robio.json`. Each array contains the complete bytes on the game socket after the Robio header. The following example remaps the five-byte Python Duel command to I and F. The accompanying client must use those keys and send the neutral payload on keyup. The original Duel sends only active commands.
3. Add a [gameplay specification](validation.md#custom-gameplay-specification). Run `robio validate --json` and `robio deploy --check`. Read the coverage fields below. Add assertions for actual rules, results, forbidden actions and visibility. Confirm the rendered effect on two independent clients.

```json
{
  "bindings": [
    {"code":"KeyI","press":[1,1,0,1,0],"release":[0,1,0,1,0]},
    {"code":"KeyF","press":[16,1,0,1,0],"release":[0,1,0,1,0]}
  ]
}
```

A binding can use KeyA through KeyZ, Space, Enter or an arrow key. Supply at most eight. Keys and press payloads must be unique. All releases must use the same neutral command. For the ABI 1 WASM FPS or a checked three-byte buttons/life layout, forward and fire are mandatory. Their initial commands are `[1,1,0]` and `[16,1,0]` with neutral `[0,1,0]`. W and Space are the defaults. A custom binding list can remap those keys and add actions. The list is included in the signed manifest. It does not change the wire ID.

For each press, the harness compares an actual worker with a second worker replaying the same prefix followed by neutral input. At least one seat's view must differ by the release tick. This catches an acknowledged action ignored by the worker, even if movement works. It does not determine whether an animation, damage, score or private field is correct. A delayed effect, lobby, touch-only game or one-shot command may need another profile. The current hosted browser verifier requires supported actions with observable effects and explicit release messages. It cannot infer the right expectations for an arbitrary game.

## Enforcement and evidence

| Field | What passed |
| --- | --- |
| `profile` | The legacy WASM worker uses `fps-v1`. A schema-bound ABI 2 module uses `wasm-v2`. Other workers use `worker-v1`. |
| `checks.wire` | Runtime contract rejection, duplicate and gap handling, acknowledgment, snapshot reconstruction and terminal input rejection. |
| `checks.input` | `layout` generates valid bounded inputs and checks the actor's slot. `transport-only` means an opaque input grammar. Only baseline and transport checks are available independently of the scenario. |
| `checks.replay`, `checks.checkpoint` | The independent reference stream agreed on every private view. A declared checkpoint gets a fresh worker for continuation after the first command tick when there is a subsequent tick. |
| `bindings`, `checks.effects` | Tested codes and the number of actions with independently observed effects. |
| `browser` | `bundled` matches the exact shipped bytes and standard contract. `controls-passed` records an observed browser run. `protocol-only` lacks verified actions. `server-only` has no tested browser. |
| `gameplay.reference` | `fluxyard` means the compiled starter trace passed. A null value leaves gameplay to the game's own assertions. `botHandoff` records whether the built-in presence test ran. |

The same checks run before signed export and on the final room-bound assets during deployment. A static check or dry run cannot authorize a hosted game. New Cloud uploads require a declared input layout and checked joins. The service runs its own engine against the received files. A hosted browser must pass the browser profile. Hosted games require a mixed match with the [native SDK](native.md). For server-only uploads the service exercises two native clients and makes no assertion about an external site or an app renderer. An edited browser requires installed Chrome on macOS or Chrome or Chromium under /usr/bin on Linux. Run only trusted projects locally.

## Checked seat model

The [Rust reference model](../formal/reference.rs) uses only the standard library. It cannot call the production engine or a game to decide what should happen. The [checker](../formal/check.rs) compares its output byte for byte with the [frozen v1 trace](../formal/seat-v1.txt). A separate [live test](../src/live/admission/model.rs) consumes those same vectors through loopback WebSockets, the checked gateway, admission, confirmation, timeline, a [Rust worker](../formal/worker.rs) and snapshots.

Run `cargo fetch --locked` once, then `cargo test --locked --offline --test protocol -- --mutations` for the full protocol gate. Both CI workflows require it. The [mutation runner](../formal/mutations.rs) requires a passing live baseline and changes one guard at a time in a disposable checkout. Each of the six variants must fail the expected assertion. A build error, timeout, missing test or unrelated worker failure fails the gate. Ordinary `cargo test --locked` runs the model and live replay without the six rebuilds.

A state contains ticket generation, outstanding attempt, connection status, invitation validity, match epoch, committed acknowledgment and finish status. A seat is online only after its receipt. A distinct successful request rotates the ticket. A matching unconfirmed retry reuses it. Invalid credentials leave the seat unchanged. Only a valid, complete commit of the next sequence advances its acknowledgment. A rematch can reset the acknowledgment in a new epoch.

The first column of each reference step identifies the event. Events 1 and 2 race to join. Events 3 and 4 race to resume with generation 1. Event 5 confirms the ticket, 6 recovers the last committed seat without its connection, 7 revokes, 8 attempts an incompatible join, 9 finishes, 10 starts the next epoch, and 11 through 13 submit sequences 1 through 3. The following columns are generation, pending attempt, online, epoch, acknowledgment and finish. Eight schedules cover both orders of the two races, lost replies, retries, stale tickets, revocation and terminal inputs. The final rows give little-endian sparse offset vectors.

| ID | Rule | Independent evidence |
| --- | --- | --- |
| P001 | One controller per seat | Both orders of each join and resume race in the model and on actual sockets |
| P002 | Reject incompatible contracts | Mismatches across all seat configurations, checked gateway trace and missing or wrong contract probes |
| P003 | Apply a sequence at most once per epoch | Duplicate, successor and gap cases, repeated input and journal recovery tests |
| P004 | Assign the actor on the server | All 128 × 128 owner and seat pairs, independently encoded worker frames and action comparisons |
| P005 | Acknowledgments never regress within an epoch | Monotonicity and counter exhaustion, snapshot, resume and rematch checks |
| P006 | Reject partial commits | Invalid batches leave the entire model state intact. Malformed worker and interrupted-step tests exercise the implementation. |
| P007 | Rotate credentials on resume | Stale tickets and pending retries, real ticket and lost Welcome tests |
| P008 | Reject revoked grants | Revoked attempts, in-flight admission and durable revocation tests |
| P009 | Preserve replay outcomes | Split replay at every cut of the schedules and graph witnesses, per-seat worker comparison and checkpoint tests |
| P010 | Reconstruct the delivered view | All 65,536 offsets, all byte pairs at matching and distinct positions, independent full, delta and sparse decoders |
| P011 | A silent connected human retains the seat | Connected and disconnected cases around the grace deadline, bundled worker takeover and rejoin |
| P012 | Freeze a finished match until rematch | Terminal commits leave the seat unchanged, late-command probes and durable terminal/rematch tests |

### What the checks establish

The checker explores the 13 events until it reaches a fixed point. It requires 148 reachable states and 1,924 transitions. Ticket generations distinguish vacant, initial and rotated seats. The epoch counter is checked on each edge and omitted from state identity because it never affects a decision. The graph uses command numbers 1 through 3. Separate checks cover all 120 combinations of generation, pending attempt and flags, including unreachable ones, plus representative sequence numbers and counter boundaries. This establishes finite coverage. It does not prove properties for arbitrary counters or histories.

The model assumes linearization on the room thread, distinct credentials, validated complete frames, deterministic worker transitions and complete checkpoint state. It abstracts clocks, disk failure, scheduling and cryptographic operations. Epoch and finish events are supplied to the differential test. A gap compares the input rejection before transport teardown. Crash, durable replay, expiry, simultaneous network clients and faulty workers are covered by integration tests. Arbitrary game logic, native renderers and malicious clients that recognize the test environment remain outside these guarantees.
