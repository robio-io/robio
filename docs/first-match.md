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

Play solo with bots or bring friends. The number is a capacity. Stop the server with Ctrl-C before changing it with `robio resize --players 8`. Verify your game with `robio preflight`.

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

## Play across two computers

Both players install Robio. Use the same trusted private network. For a temporary room, run `robio play --lan --copy` in your game directory. Privately send the clipboard code to a friend. They run `robio join --open` and paste the code. If clipboard tools are unavailable, run the printed invite command in another terminal. Stopping the host removes the temporary room.

### Save a room for later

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

## Play on a phone or over the internet

A phone cannot open another computer's localhost link. A browser-only guest needs a host with a trusted TLS certificate and a reachable address. Use the HTTPS guest invitation from that host. Never accept a certificate warning. The LAN code flow above requires a guest CLI. See [self-hosting](self-host.md) for a public endpoint. Robio's managed pilot is invitation-only.

## What to try next

- [Connect an existing game with an agent](agent.md).
- [Fix a setup problem](troubleshooting.md).
- [Tell us about your first match](https://github.com/robio-io/robio/issues/new?template=feedback.yml). Include how long it took and the first confusing step. Leave out room links, private files and player information.
