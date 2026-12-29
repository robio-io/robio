# Native and browser crossplay

Use one protocol 2 project, one authoritative worker and one seat pool. A native client runs the network and rendering code. It needs no copy of the server, WASM compiler or hosting credentials. These commands require Robio 0.2.0. Hosted verification also requires the matching Cloud verifier.

## Play a match

Run `robio play` from an FPS project. In another terminal in the same project, run `robio native` and paste the full local player URL at the hidden prompt. A browser and a native player each need an available seat. For a LAN game, give the native player the same private Wi-Fi link as browser guests. The first seat belongs to the host. LAN invitations are unencrypted and intended for a trusted network.

The terminal reference player displays a top-down map. Use WASD to move, J and L to turn, Space to fire, R to reconnect and Q to quit. For a scripted admission, use `robio native --smoke --json` and supply the link on stdin. It sends a binding, reconnects and requires new acknowledged input. This also works for custom games with bindings. The smoke check alone cannot authorize publication.

To recover across process restarts, supply the same `--session NAME` on each launch. The CLI writes rotating credentials to a private file in ROBIO_HOME. Use a different name for each player and new match. Keep invitations, recovery files and private views out of command arguments, logs, analytics and version control.

## Embed the Rust client

Run `robio generate --out ../arena-sdk` in the game directory. This writes a standalone Cargo library alongside robio.rs, robio.ts and vectors.json. Add the library as a path dependency to your native application.

```toml
[dependencies]
robio-client = { path = "../arena-sdk" }
anyhow = "1"
```

Use a network thread. The following short example keeps recovery in memory. It sends one FPS input using the initial life ID. A game loop should read the current life ID from the player's view after respawning.

```rust
use robio_client::{CLOUD, Game, Recovery, robio::Input};

fn step(link: &str, recovery: &mut Recovery) -> anyhow::Result<()> {
    let mut game = Game::connect(link, CLOUD, recovery, |_| Ok(()))?;
    let fire = Input::decode(&[16, 1, 0]).unwrap();
    let sequence = game.send(&fire)?;
    while !game.finished() && game.ack() < sequence {
        let view = game.receive()?;
        // Send the confirmed view to the renderer.
    }
    Ok(())
}
```

- Build inputs from the generated types for custom layouts. Regenerate both languages and compare the supplied vectors when changing a contract. The reference client supports checked protocol 2, full, mask and sparse snapshots, cumulative acknowledgements, rematches and terminal notices.
- For suspend and resume, serialize Recovery in the save callback. Atomically replace the previous value in app-private storage and return any write error. Robio saves the reservation proof and join attempt before use and the rotated ticket before confirmation. Reconnect with the same invitation and saved state. Discard speculative input and start from the new full view and acknowledged sequence. Never silently claim a new seat when recovery fails.
- Match the exact trusted control origin in the app configuration. Pass the full HTTPS game link or match link from your platform's URL callback. The SDK resolves it with a bounded HTTPS request, then connects directly to the room over WSS with system certificate verification. A wrong contract fails before reservation. The CLI accepts `--endpoint` for a separately configured test service.
- For native-only games, the HTTPS landing page offers **Open in app**. Register the `robio` URL scheme with host `play` in the application bundle and pass the complete URL, including its fragment, to Game::connect. The handoff contains a match invitation. The reusable project secret stays on the control origin. Prefer verified HTTPS app links when shipping to stores. Handle both cold launch and foreground delivery, and keep paste as a fallback. Robio does not install a global URL handler. Each platform needs its own signing, link registration and device tests.

### Register the app handoff

For an Apple app, merge a URL type like this into its Info.plist. Use your own bundle identifier as the URL name.

```xml
<key>CFBundleURLTypes</key>
<array>
  <dict>
    <key>CFBundleURLName</key><string>com.example.arena</string>
    <key>CFBundleURLSchemes</key><array><string>robio</string></array>
  </dict>
</array>
```

For Android, place the following intent filter on the game activity that handles incoming links.

```xml
<intent-filter>
  <action android:name="android.intent.action.VIEW" />
  <category android:name="android.intent.category.DEFAULT" />
  <category android:name="android.intent.category.BROWSABLE" />
  <data android:scheme="robio" android:host="play" />
</intent-filter>
```

Forward the untouched URL string to the network thread. Keep the trusted endpoint in the application. Never take it from an incoming URL. Multiple installed games may register the same custom scheme. Use the HTTPS link or paste fallback if the wrong game opens. Test opening a link with the app stopped, reopening it with a saved seat and rejecting a stale invitation after the room ends.

## Validate and publish

| Audience | Local release gate | Managed publication |
| --- | --- | --- |
| Browser and native | `robio deploy --check` | `robio deploy` |
| Native only | `robio deploy --native --check` | `robio deploy --native` |

Both modes require the normal one-time browser approval for upload. Share the private game link. Native-only mode uploads the signed server without browser files. Distribute the app separately. Repeat the same mode when updating. For a portable self-hosted server use `robio deploy --server-only --out ../release` and validate its signed server with `robio validate ../release/server --native`.

Read [validation](validation.md) for the exact assertions. The Rust verifier exercises the shipped transport and the actual packaged browser. Native-only checks exercise two SDK clients. Neither certifies an independently implemented native app, its rendering, platform entitlements or store compliance. Run your application against the same game on each supported device.
