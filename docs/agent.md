# Add multiplayer with a coding agent

Starting from an idea? Read `robio docs new-game` or the [new game guide](new-game.md).

Open your game's working tree in your coding assistant. Start on a branch with a clean diff or work in a copy. Install Robio first. Run `robio docs agent` to read this recipe offline. Older versions have `robio docs integration`.

## Copy this prompt

```text
Add one playable two-player mode to this existing game using the installed Robio CLI. Preserve offline play, the existing renderer and unrelated edits. Work locally without publishing, opening public ports or using production credentials.

Read robio docs integration and robio docs protocol --json. Run robio doctor --json and robio inspect . --json. Identify the real input, simulation, rendering and identity boundaries in my code. Explain which parts need to change. If replacing an existing authority or identity system would be necessary, stop and ask first.

Use robio integrate . --json for a new sidecar. Preserve any existing configuration. Connect the actual rules to the worker. Use protocol 1 at 0 Hz for discrete decisions or protocol 2 at a fixed rate matching the simulation. Validate every action on the server, derive the actor from the assigned seat and return only that player's authorized view. Map the views into the existing UI. Refresh the client contract and remove starter-only settings.

Replace the sample scenario. Assert a legal action, an illegal or duplicate action, private views for both seats, simultaneous input and a result. Run robio check, robio test, robio test --wire and robio preflight against the project. Include all worker dependencies. Compare view hashes and check replay. Launch two independent clients, perform real moves, disconnect one, reclaim that seat and finish the match.

Show me the diff, commands, test evidence and remaining limitations. Never paste room links, tickets, signing keys, private views or raw logs into your answer. Label any test-only UI, fixture identities or missing hardware tests explicitly. A running starter alone is not a successful integration.
```

## Find the boundary

Start with a playable slice. For a shooter, run the original movement, collision and hit logic on the server. Send movement intent and fire commands. For cards, validate the deal, turn number and hand ownership before applying a choice. Derive each player's view separately.

Keep the worker deterministic. Move wall-clock reads, random seeds and external services out of the simulation loop. Fixed test seeds are useful in fixtures. Do not use predictable deals in a live hidden-information game. A Robio seat identifies a connection within a room. Your application still authenticates accounts and authorizes access.

## Verify the sidecar

```sh
robio check robio-game --json
robio test robio-game --json
robio test robio-game --wire --json
robio preflight robio-game --json
```

Compare the two `viewHash` values and check `scenario.seatsWithExpectations`, `host.ticketRotated` and `host.replayVerified`. For additional files, repeat `--include` using paths relative to the game directory. Test reconnects in the actual client. Keep the original project's tests passing too.

When a game uses a different language, implement the [worker protocol](live.md) over the full-duplex socket on descriptor 0. The generated Python loop is an example. A JavaScript or Swift worker can use the same socket. Read exact frame lengths and handle short writes. Use a new path for `robio transport robio-game --out transport-new.js`. Replace the transport actually loaded by the page. Editing a standalone copy leaves any inline version unchanged.

## Further reading

[Integration guide](integration.md) · [Payload layouts](layout.md) · [Troubleshooting](troubleshooting.md)
