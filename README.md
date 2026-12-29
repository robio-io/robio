<h1 align="center">
  <img src="assets/robio-logo.svg" alt="Robio" width="254">
</h1>

Robio is an **authoritative multiplayer game server and CLI** for real-time and turn-based games. The game defines the rules and what each player can see. Robio orders inputs, runs the match clock, sends player state over binary WebSockets, and manages rooms and connections.

![Three live Robio showcases. Prediction responds to a turn before the server replies at 400 ms round-trip latency. Server rewind confirms a shot after the target moves. A card player closes the tab and resumes the same seat with the original bid.](assets/network-showcase.gif)

[Create a game](docs/new-game.md) · [Changes in 0.2.0](docs/release-0.2.0.md) · [First match](https://www.robio.io/docs/#first-match) · [Agent recipe](https://www.robio.io/docs/#agent) · [Search documentation](https://www.robio.io/docs/) · [Get help](https://github.com/robio-io/robio/issues/new/choose)

## Start a game

Use macOS or Linux on ARM64 or x64. Linux requires glibc 2.35 or later. On Windows, run these commands inside a compatible WSL distribution. The default FPS runs offline with the CLI. Python-based examples still need Python 3.9+. Use the [standalone download](https://www.robio.io/#downloads) or, with Node.js 20+, install [@robioio/robio](https://www.npmjs.com/package/@robioio/robio) from npm.

```sh
npm install -g @robioio/robio
robio --version
robio doctor --json
robio new arena --template fps --players 12
cd arena
robio play
```

The default FPS runs at 60 Hz. Edit `game.rs` for gameplay and `client.html` for controls and rendering. After changing Rust, run `robio wasm-build`. The first rebuild downloads a verified compiler into a private cache. Run `robio test --wire`, `robio preflight`, `robio validate --json` and `robio deploy --check` before publishing. Browser validation needs Chrome or Chromium. Require a successful validation with `verified: true`. Use `--template fps-python` for the older Python starter.

The game starts as soon as you join. Bots fill empty slots. Stop with Ctrl-C and use `robio resize --players 8` to change capacity. With Robio 0.2.0, run `robio play --lan` and select **Invite friends**. Friends open the link or scan the QR code in their browser. Use trusted Wi-Fi only. [Direct LAN play](docs/live.md#browser-only-lan-play) works offline and is unencrypted. For the encrypted Robio relay use `--lan --pinned`. For a custom game, ask your coding agent to start at [the guide index](https://www.robio.io/llms.txt) or read `robio docs new-game`.

For offline help run `robio docs first-match`, `robio docs agent` or `robio docs troubleshooting`.

Open the local link printed by Robio. Start a second tab to join the same game. Press Ctrl-C in the terminal to stop hosting. Local play works offline without an account.

To test prediction and server rewind with 400 ms of simulated round-trip latency, run `robio start lag-demo --example duel --rtt-ms 400`. For a deterministic smoke test, run `robio simulate --example duel --seed 42 --json`.

### Standalone download

Choose the [release archive](https://www.robio.io/#downloads) for your CPU and operating system. Save its matching `.sha256` file beside it. Run `shasum -a 256 -c ARCHIVE.sha256`, replacing ARCHIVE with the full filename including `.tar.gz`. Extract the verified archive and run `./robio start --example heroes` from inside its folder. The standalone binary works without Node.js.

### Build from source

With the pinned Rust toolchain, run these commands from the repository root.

```sh
cargo build --release --locked
./target/release/robio simulate --example duel --seed 42 --json
./target/release/robio start --example heroes
```

## Why Robio

A multiplayer game needs a consistent answer to every action even when players have different network delays. A shooter needs responsive controls and a fair hit decision when the target has moved by the time a shot arrives. A card game needs to keep each hand private and preserve a locked bid when a player reconnects. A larger arena needs to send enough state to render a fight without sending every player every detail of the world.

Robio gives each match one authoritative timeline. The game process decides movement, damage, inventory, visibility, and win conditions. Robio delivers the resulting views and handles the connection and room lifecycle. The same rules drive local tests and hosted matches.

## Local builds and deployment

- **Build entirely locally.** Development, playtests, and release signing run on a local machine. `robio preflight` checks the staged build over WebSockets and exercises a local TLS restart and replay. `robio publish` exports a signed game directory.
- **Deploy to any compatible host.** The same release can run on a physical server, VM, or cloud provider with the Robio runtime and the game's dependencies. `robio verify` checks the files and signature, and `robio host` serves the match.
- **Robio Cloud private preview.** Your first sign-in with an invited email creates your account. On the updated dashboard you can [request access](https://cloud.robio.io/#access) first. Run `robio deploy --check` to check a game locally, then `robio deploy` to [approve publication in your browser](docs/new-game.md#robio-cloud-private-preview). Friends can join with a private link. Local play and self-hosting work without an account.

## Networking

- **State synchronization.** Inputs are ordered and acknowledged. Each player starts from a full view and receives binary deltas against that player's own baseline. Games can omit hidden or distant entities and configure slower updates for idle seats.
- **Prediction, reconciliation, and interpolation.** Reference clients apply local movement immediately, replay pending inputs after a server update, and interpolate remote players between buffered snapshots. At 400 ms simulated RTT, the first visible movement appeared at **23 ms with prediction** and **454 ms with prediction off** in the recorded run.
- **Lag compensation.** A timed shot references the opponent pose shown on screen. Robio validates the reference and provides bounded rewind timing. The game rules check the historical target position and commit the hit on the server.
- **Network fault testing.** Local WebSocket sessions can simulate latency, jitter, loss, and reordering. Project scenarios compare private views over direct and socket runs. The scripted Duel simulator records and replays seeded message schedules and authoritative state.
- **Private rooms and recovery.** TLS rooms support per-player invitations or a shared group code. Reconnecting clients can reclaim the same seat, and rematches can reuse existing connections. Durable rooms can recover from checkpoints or journal replay when the game supports the required state recovery.

## Game integration

A Robio project declares the worker command, seat count, and tick rate in `robio.json`. The worker supplies authoritative rules and encodes each player's view. A browser or native client sends binary inputs and renders the confirmed and predicted state.

`robio inspect` finds likely engine files without running project code. `robio integrate` adds editable rules, a reference client, and protocol docs alongside an existing project. `robio docs` serves the offline protocol reference. Structured `--json` output supports automation.

[Architecture study guide](docs/study-guide.md) · [Integration guide](docs/integration.md) · [Live protocol](docs/live.md) · [Native crossplay](docs/native.md) · [Release checks](docs/validation.md) · [Self-hosting](docs/self-host.md)

## Examples

| Heroes | Capture the Flag | Last Circle |
| :---: | :---: | :---: |
| <img src="assets/heroes.gif" width="248" alt="A Striker escorts the cart while fighting the Gold team"> | <img src="assets/capture-the-flag.gif" width="248" alt="Blue takes the Gold flag and scores by returning to base"> | <img src="assets/royale.gif" width="248" alt="Nearby opponents move around a player as the safe zone closes"> |
| 6v6 roles, abilities, and Payload | Shared objectives and team scoring | 100 seats, a shrinking circle, and nearby-player views |

| Blind Three | Airlock | Corridor (custom integration) |
| :---: | :---: | :---: |
| <img src="assets/cards.gif" width="248" alt="A card bid stays hidden until the round resolves"> | <img src="assets/airlock.gif" width="248" alt="Two operators cycle the inner and outer doors and reach shared victory"> | <img src="assets/corridor.gif" width="248" alt="A player breaks a gate and transfers the key to a nearby teammate"> |
| Private hands and simultaneous bids | Co-op with shared state and separate controls | A destructible gate, limited visibility, and item transfer |

[Starter catalog](docs/catalog.md) · [Custom game integration](docs/integration.md)

[Contributing and npm releases](CONTRIBUTING.md) · [Runtime and docs · MPL 2.0](LICENSE) · [Starter code · MIT-0](examples/LICENSE)
