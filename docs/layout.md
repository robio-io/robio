# Binary payload layouts

For a [resizable FPS](new-game.md#keep-a-custom-game-resizable), add `perSeat` to each array that scales with room capacity. The resolved field count must equal the room capacity times this positive integer. The resolved count determines the wire contract. Global counters and other fixed fields omit `perSeat`.


Use a layout when a game has a stable input or view format. The seven main starters declare both in `robio.json`. A custom project can omit either one, or omit `layout` entirely for opaque bytes. Inspect the generated layout before writing an engine adapter.

```sh
robio init squad --example heroes
robio codec squad --json
robio codec squad --kind view --json
robio codec squad --pack '{"buttons":128,"life":2,"role":2,"vote":0,"ready":0}' --json
robio codec squad --unpack 800200020000 --json
```

The last two commands produce the same six bytes and field values. The codec reads the manifest without launching the game or requiring its executable. Use `--pack -` or `--unpack -` to read up to 1 MiB from stdin. Avoid private data in shell history. Test adapters against these byte vectors, including minimum and maximum values and invalid lengths. The returned `offset`, `fixedBytes` and `rowBytes` are derived information. Leave them out of the manifest.

## Generate Rust and TypeScript codecs

With Robio 0.2.0, declare both records in `robio.json`. Run `robio generate --out sdk` from the game directory. Choose a new output directory each time. The generator reads the manifest without loading game code. You can use it with protocol 1 or 2 and with any worker language.

- `sdk/robio.rs` provides `Input`, `View`, optional row structs, `encode()` and `decode(bytes)`. Both methods return `None` on invalid data. Field names carry the prefix `f_` to support Rust keywords. The field `life` becomes `f_life`. A repeated tail is a vector named `rows`.
- `sdk/robio.ts` exports the corresponding types with the original JSON field names, plus `encodeInput`, `decodeInput`, `encodeView` and `decodeView`. These functions use `Uint8Array` and throw on invalid data. Compile the module for ES2022 before using it in a browser. Include the resulting JavaScript in your browser build. The default browser transport still owns framing, sequence numbers and acknowledgements.
- `sdk/vectors.json` contains version 1 test cases for both directions. The generator calculates byte values separately from the engine codec, checks both encoding and decoding, and stops on disagreement. Test minimum, maximum and mixed values on each platform.

These three files include the contract ID. The same directory has Cargo.toml, lib.rs and native.rs for a [standalone Rust client](native.md). Its checked network transport requires protocol 2. The codecs work independently. Regenerate after changing capacity, clock, ruleset or payloads. Check the ID before connecting. A game cannot supply these vectors as evidence to the verification service.

## Custom WASM games

Use `robio validate --json` to check a packaged browser game. See [full browser validation](validation.md#full-browser-validation) for the required scenario, opponent-visible effect and private fields. Loadout has built-in assertions.

The original FPS uses ABI 1, a three-byte command and one shared view. Older manifests default to this interface. For private views or variable-length WASM commands start with the small Loadout example in a current source build. It requires the managed compiler on first creation. Browser verification requires Chrome or Chromium.

```sh
robio new range --template loadout
cd range
robio play
# Stop play before rebuilding or resizing.
robio generate --out sdk
robio test --wire
robio resize --players 8
robio test --wire
robio resize --players 12
robio preflight
robio deploy --check
```

In Loadout, Q and E select a weapon, F spends ammunition and Space jumps. One input byte contains buttons. An optional second byte selects a weapon. Only the owner sees their selected weapon and ammunition. All players see jumps and seat occupancy. The [game rules](../examples/loadout/game.rs) and [manifest](../examples/loadout/robio.json) illustrate the interface. Loadout is a controls and privacy example, with no combat or win condition.

### Write a worker

Keep protocol 2, `wasmAbi: 2`, `presence: true`, `requireContract: true`, a named ruleset and both layouts. Use the `robio:wasm` command with optional `--fill` followed by `--players N`. Set `workerFiles` and `checkpoint.files` to `["game.wasm"]`. The wire protocol and worker ABI have separate versions. Changing the ABI changes the contract ID even with identical layouts. A legacy worker cannot switch interfaces by changing its manifest alone.

Declare `mod robio;` in game.rs. Run `robio wasm-build` after editing trusted source, changing the contract or toggling fill. The compiler generates the module from the manifest in a private directory and supplies the WASM exports. The generated client files remain separate. Use the following functions in game.rs.

- `fn step(tick: u32, seats: &[robio::Seat]) -> Vec<robio::View>` receives one entry per seat in authoritative order. A seat contains `controller`, `timing` (three timing bytes) and `input: Option<Input>`. A connected player may have no input. Return exactly one complete view per seat, including vacant seats. Robio checks the entire batch before sending any view. Restrict private fields in the game and test an opponent's exact bytes independently.
- With `--fill`, supply `fn bot(tick: u32, seat: usize) -> Option<robio::Input>`. Robio selects eligible seats. The game chooses strategy and difficulty. Return `None` for no action. Keep strategy separate from simulation updates. Both bot and human inputs pass through the same layout checks before `step`. The adapter calls strategy only after more than three seconds without a human. A connected player, even silent, or a queued human command takes priority. Rejoining immediately ends bot control.
- Keep persistent game state in WASM linear memory. Checkpoints bind the module, contract, fill mode and tick. They include the last human tick per seat. Use the same worker to resume. Build changes require a new match.

Use `perSeat` on capacity-dependent fields. For trusted ABI 2 sources, `robio resize` rebuilds the module in staging before replacing the browser contract, scenario and manifest. Custom layouts or assertions require `--scenario FILE` for the new size. Update separately exported client modules after resizing. Preserve the old project if changing the schema and rules together.

The adapter accepts 2–128 seats at 30–128 Hz locally. The existing 512-byte input and 8,192-byte per-seat view limits still apply. Simulation and all bot strategies share one tick fuel budget. Test representative workloads for your chosen capacity. See [conformance](conformance.md) for verification and its limits.

## Game compatibility

Set `ruleset` to a stable identifier such as `squad-v2` in robio.json. Use up to 64 ASCII letters, digits, dots, underscores or hyphens. Starters use their example name. Change the identifier whenever rules, meanings of fields, timing semantics or opaque encodings become incompatible. Two games with identical layouts can have different rules. Robio cannot infer those changes from code.

Build the engine client with the `contractId` from `robio codec PROJECT --json`. This 32-character lowercase hex value covers the ABI domain, protocol, seats, tick rate, presence, ruleset and the compiled layout with defaults resolved. It excludes command, assets and enforcement policy. Use the CLI output directly. The ID detects accidental differences. Anyone can copy it. Use signed release verification for file integrity and separate credentials for access.

1. Update server rules, scenario vectors and client code together. Check the input and view layouts with the codec.
2. Once the implementation agrees, update the literal on each generated `// robio:contract` line in the HTML and any standalone transport copies. The unbound source in examples/client.js also accepts `globalThis.ROBIO_CONTRACT_ID` set before loading. Never fetch an ID from a remote host and echo it blindly.
3. Run `robio check PROJECT --json` and `robio test PROJECT --wire --json`. Check detects stale generated markers in served HTML and declared JS modules. The wire test uses its own client. Exercise the actual game client too.
4. Use [Checked join](live.md#binary-websocket) on join and resume. For [recoverable handshakes](live.md#recover-a-lost-welcome), negotiate confirmation in addition to the game contract. Once all clients support Checked join, set `"requireContract": true` with a nonempty ruleset to refuse legacy joins. Checked joins always require a match even with the default false setting.

## Contract

The layout describes the game payload inside a WebSocket intent or a fully reconstructed snapshot. It excludes the Robio headers, timing bytes and delta encoding. The byte order is little-endian with no padding. The following example describes a two-axis input and a variable number of visible entities.

```json
{
  "protocol": 2,
  "seats": 8,
  "tickHz": 30,
  "command": ["python3", "game.py"],
  "layout": {
    "input": {
      "fields": [
        {"name":"axis","type":"i8","count":2,"min":-100,"max":100},
        {"name":"buttons","type":"u8","max":31}
      ]
    },
    "view": {
      "fields": [{"name":"hp","type":"u8","max":100}],
      "repeat": [
        {"name":"id","type":"u8","max":7},
        {"name":"position","type":"i16","count":2}
      ],
      "maxRows": 7
    }
  }
}
```

- Use fixed integer types `u8`, `i8`, `u16`, `i16`, `u32` and `i32`. Pick a scale and units in your game protocol for fractional values.
- Each message has at least one fixed field. Names start with an ASCII letter and may contain letters, digits and underscores up to 48 characters. They must be unique within the record. The names `rows`, `constructor` and `prototype` are reserved.
- Count defaults to one scalar. Larger counts indicate an array of exactly that length. Bounds are inclusive and default to the type's full range. Stored bytes for signed numbers use two's complement.
- For a variable tail specify both `repeat` and `maxRows`. The remaining length determines the row count. No extra count byte is inserted. A JSON codec value for the view above is `{"hp":60,"rows":[{"id":2,"position":[-4,7]}]}`. Its bytes are `3c02fcff0700`. Empty tails use `"rows":[]`.
- The declared maximum, including the tail, must fit 512 input bytes or 8,192 view bytes. A missing input is a simulation no-op and bypasses field checks. Zero-byte WebSocket intents are invalid.

The runtime checks manifest constraints at load. It rejects a malformed network command before game execution and disconnects its sender. Other seats can continue. A structurally valid command can still be illegal in the current game. Check player ownership, current phase, action permissions, cooldowns, inventory and life generation in trusted rules. The game must filter each recipient's private fields before serialization.

All game responses are staged and checked before publication. A bad response fails the step for the entire room. A journal can retry through worker recovery. Replay also validates the current layout. An incompatible layout needs a compatible game and client rollout. A matching byte length does not guarantee matching semantics. Keep the manifest, client, game and regression scenarios together in a versioned release.

## Idle snapshots

Protocol 2 games can reduce outbound traffic for players whose private view only needs an occasional refresh. Use this for an eliminated player, a participant waiting for a new round or a spectator following a scoreboard. By default Robio schedules a snapshot each tick. The following optional `layout.idleSnapshots` object comes from the 30 Hz Royale starter.

```json
{
  "everyTicks": 30,
  "whenAny": [
    {"field": "hp", "equals": 0},
    {"field": "result", "notEquals": 0}
  ]
}
```

The server evaluates each rule against that recipient's validated `view.fields`. Use one to eight distinct fixed scalars, each with exactly one of `equals` or `notEquals` and an integer within its declared range. Repeated rows and arrays cannot be conditions. `everyTicks` is an integer from 2 through `tickHz`. The layout compiler resolves offsets and types once. Changing this policy changes the contract ID. Projects that omit it retain their previous ID.

* Any match selects the slower schedule. Each seat refreshes when tick and seat ID have the same remainder modulo `everyTicks`. This spreads the work across the interval.
* A change into or out of a matching value, a changed watched field or view length while idle, or a new command acknowledgement while idle schedules an update immediately. A new result reaches an eliminated player even while HP stays zero. Idle refreshes and those transitions use protected delivery under simulated loss. Latency, queueing and coalescing still apply. Pending deliveries drain every tick. Deltas always use the last view sent on that socket.
* Keep time-sensitive information out of unwatched fields during inactivity. Intermediate values can be superseded. A snapshot policy does not filter secrets or validate player actions. Keep private data out of unauthorized views, reject irrelevant commands in the game and stop sending gameplay input from inactive clients. A client that continues submitting inputs will still receive acknowledgements.
* A new connection or rematch gets a full baseline. This policy only reduces network updates. The authoritative worker, clock, view validation and durable journal continue running. For a permanent end to the match, use the rule below.

Inspect `idleSnapshots` in `robio check --json` or the ready event. During a hosted match, check `seats[].idleSnapshotsSkipped` in room status. This counts omitted scheduling attempts for the current timeline and resets on reconnection or rematch. It excludes simulated losses and superseded deliveries. Use `robio load` with realistic idle periods to measure your own game.

## Finish a match

Once a round has a permanent result, a live protocol 2 room can stop its game clock and worker while players stay connected. Add this rule inside `layout` alongside a view that declares the fixed scalar `result`.

```json
{"finishWhen": {"field": "result", "notEquals": 0}}
```

The comparison follows the same type and range checks as an idle snapshot condition. It runs on every validated view, including empty seats and tick zero. All seats must agree on whether the match has ended. Each can hold a different result, such as 1 for a win and 2 for a loss. Mixed completion fails the step before publication. Never base this on one player's elimination, a temporary pause or a score that can change in overtime.

* The last committed tick and per-seat acknowledgements freeze. The network drains the final snapshots under the configured delay and loss model. Pending commands beyond that step are discarded. The server never acknowledges them.
* A reconnect receives a Full of its own final state. Admission, expiry, Ping/Pong and administrative controls remain active. Access changes can still add journal records. Presence changes no longer tick the game. A restart replays the same result.
* Check `matchFinished` with `robio room status ROOM --json`. Start the next match using [rematch](self-host.md#play-another-match-in-the-same-room) in a durable room. Restart a disposable game with a new room. Keep this option off for games that run their own lobby or cycle rounds internally.
* Changing the rule changes the contract. Regenerate the browser transport with `robio transport PROJECT --out transport.js` and replace the old transport in the page. For native clients implement the [finished message](live.md#receive-a-final-result). Use a new room for the new contract.
* `test`, `load` and accelerated simulations run the requested scenario and acknowledgement drain to check the rules and compare workloads. Use `dev` or `host` to test the live stop, late inputs, reconnection and rematch.
