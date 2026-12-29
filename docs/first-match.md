# Play your first match

Start a local game, make a move and invite another player. Robio runs on your machine. You do not need a Robio account or cloud credentials.

## Check your setup

Use macOS or Linux on Apple silicon, ARM64 or x64. Linux needs glibc 2.35 or newer. On Windows, install and run the Linux tools inside WSL. Use Node.js 20+ for npm. The default FPS runs offline with Robio. Python templates require Python 3.9+. Work in a new directory so you know which project will run.

```sh
node --version
npm install -g @robioio/robio
robio --version
robio doctor
```

No Node.js? [Download the standalone CLI](https://www.robio.io/#downloads), check its checksum, extract it and run `./robio` in place of `robio`. The macOS build is not notarized. Use the source build instructions on the download page if macOS blocks it.

## Start a new game

Give a coding agent your game idea and the [new-game guide](new-game.md). For a browser shooter you can also run

```sh
robio new arena --template fps --players 12
cd arena
robio play
```

Play solo with bots or bring friends. The number is a capacity. Stop the server with Ctrl-C before changing it with `robio resize --players 8`. Run `robio test --wire` and `robio preflight`. Before publishing, run `robio validate --json` with Chrome or Chromium installed. Require a successful exit and `verified: true`, then run `robio deploy --check` offline.

## Play in two tabs

```sh
robio start first-match --example cards
```

Keep the terminal running. Open the printed local link in two new tabs in the same browser. Each gets a different hand. Pick a card in the first tab. The other player should see no bid until they play. Refresh the first tab while waiting and check that your card stays locked. Finish three rounds and compare the scores. Stop the server with Ctrl-C.

For a real-time game, choose a different project name.

```sh
robio start first-shooter --example heroes
```

Use a mouse and keyboard. Pick roles in two tabs and look for a shared match. Running a project starts its configured game process with your permissions. Only run projects you trust.

## Play on the same Wi-Fi

With Robio 0.2.0, connect both devices to trusted private Wi-Fi. Only the host needs Robio. In the game directory run

```sh
robio play --lan
```

Open **Invite friends** in the host's game and let a friend scan the QR code. You can also send the **Friends** link printed in the terminal. Add `--copy` to copy it automatically. Guests open the complete link in their browser. No install, account, internet access or certificate setup is needed. Keep the host running. Reload the same tab to resume. Press Ctrl-C on the host to end the match.

The browser link uses unencrypted HTTP and WebSocket. Anyone who can observe or change local traffic could read the game or take a seat. For encrypted offline play, run `robio play --lan --pinned --copy` and have guests run `robio join --open` with Robio installed. The older 0.1.9 CLI uses this code-based flow with `--lan` alone. See [LAN details](live.md#browser-only-lan-play).

### Save a room for later with Robio installed on both computers

On the host, choose fresh names for the game and room state. In a new working directory run

```sh
robio host table --example cards --play --drop-in --lan --state table-room --port 0
```

Open the host's local link. Leave that terminal running. From another terminal in the same directory, run

```sh
robio invite table-room --drop-in
```

Give the guest only the group code through a private channel. Anyone with the code can request a seat. The host link is private to the host. On the guest computer run

```sh
robio join
```

Paste the code at the hidden prompt and open the new link printed on that computer. Each computer uses its own local link. Check the private hands, play a round and refresh one tab. If the relay stopped, run the same join command again with the same local profile. See [recovery](live.md#drop-in-play).

## Play over the internet

On the same trusted Wi-Fi, a phone can open the **Friends** link above. Keep the host's localhost link private. For guests on another network, use an HTTPS invitation from a reachable host with a trusted TLS certificate. Never accept a certificate warning or forward the LAN port. See [self-hosting](self-host.md) for a public endpoint. Robio's managed pilot is invitation-only.

## What to try next

- [Connect an existing game with an agent](agent.md).
- [Fix a setup problem](troubleshooting.md).
- [Tell us about your first match](https://github.com/robio-io/robio/issues/new?template=feedback.yml). Include how long it took and the first confusing step. Leave out room links, private files and player information.
