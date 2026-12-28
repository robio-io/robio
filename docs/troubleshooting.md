# Troubleshooting and support

Use `robio doctor` in the game directory first. It checks local prerequisites and project configuration without launching the configured game. Keep its full output private.

## The robio command is missing

Check `node --version` and `npm prefix -g`. Put the prefix's bin directory on your shell's PATH and reopen the terminal. Use a user-owned Node installation if npm reports EACCES. Avoid installing the game with administrator privileges. The [standalone download](https://www.robio.io/#downloads) also works without npm.

## Missing native binary or wrong platform

Run `node -p "process.platform + ' ' + process.arch"`. Check that the Node process uses the intended architecture. Install optional dependencies on the machine where you will play.

```sh
npm install -g --include=optional @robioio/robio
robio --version
```

On Windows use WSL, including its own Linux Node installation. On Linux check `getconf GNU_LIBC_VERSION`. Use glibc 2.35 or newer. On macOS, use the source build if a direct download is blocked.

## A starter fails to launch

For the default FPS, run `robio check` and rebuild with `robio wasm-build` after changing game.rs. The first rebuild needs HTTPS access to static.rust-lang.org. For Python projects, check `python3 --version` for Python 3.9 or newer. Check your installation separately with `robio simulate --example duel --seed 42 --json`. If the target directory exists, use a new name or run `robio check` on the existing project. Preserve your changes.

## The second device cannot join

A loopback address only works on the computer that printed it. Use the [two-computer guide](first-match.md#play-across-two-computers) on trusted Wi-Fi. Guest networks can isolate clients. Check local network permissions, the firewall and available seats. Try a new port with `--port 0` on a new room. For an expired invite ask the host for a new one. Keep the original profile to reclaim a seat. When using HTTPS, confirm the hostname and certificate with the host.

## Contract mismatch or wrong player state

Check `robio codec robio-game --json`. Make sure the server and client agree on protocol, seats, timing and ruleset. Export a fresh transport into a new file and update the code your browser actually loads. Do not disable contract checks to silence an error. Refresh both clients after the build is in sync.

## Local tests pass but preflight fails

Read `failedStage` and `message` locally. A staged release can lack an imported module or data file. Include every required file explicitly with repeated `--include` arguments. If your worker does not implement save and load, remove the starter checkpoint configuration and test full journal replay. Do not ship test secrets or player data with the build.

## Ask for help

- [Report a bug](https://github.com/robio-io/robio/issues/new?template=bug.yml) with the smallest reproduction, expected result and observed result.
- [Give feedback](https://github.com/robio-io/robio/issues/new?template=feedback.yml) about the first match or your integration.
- [Report a vulnerability privately](https://github.com/robio-io/robio/security/advisories/new).

On 0.1.2 or newer, run `robio doctor --report` to generate a short local summary. Review it before posting. No report is sent automatically. On older versions share just the Robio version, operating system, architecture and browser. Never post raw logs, invites, links to rooms, keys, tickets, profile directories, player data or private game source.
