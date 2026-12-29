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

For [direct browser play](first-match.md#play-on-the-same-wi-fi), run `robio play --lan` on the host with Robio 0.2.0. Version 0.1.9 requires installed guests.

1. Share the full **Friends** link privately. The host player's loopback address works only on the host. A missing fragment opens a reminder to scan the QR again.
2. If the page cannot load, try the guest address with /healthz in place of the entire path and fragment. It should display ok without claiming a seat. Check both devices are on the same private network, grant local network access if prompted and allow inbound TCP on the printed port for that network only. Guest Wi-Fi or client isolation can block peer traffic even on the same SSID. Switch to a trusted network that permits peers. Do not disable the firewall or forward the port.
3. If several adapters are listed, select the host's Wi-Fi IPv4 address with `--bind`. Retry a busy port with `--port 0`. Use the new link after restarting.
4. If the page loads but admission fails, check room capacity, pause state, expiration, browser WebSocket permissions and whether the host is still running. Reload an existing game tab to reclaim its seat. If browser policy requires HTTPS, use the encrypted relay or a trusted HTTPS deployment. Never accept an untrusted certificate.

## Contract mismatch or wrong player state

Check `robio codec robio-game --json`. Make sure the server and client agree on protocol, seats, timing and ruleset. Export a fresh transport into a new file and update the code your browser actually loads. Do not disable contract checks to silence an error. Refresh both clients after the build is in sync.

## Local tests pass but preflight fails

Read `failedStage` and `message` locally. A staged release can lack an imported module or data file. Include every required file explicitly with repeated `--include` arguments. If your worker does not implement save and load, remove the starter checkpoint configuration and test full journal replay. Do not ship test secrets or player data with the build.

## Publishing to Robio Cloud

- **No email** — Only invited addresses receive codes during preview. Check your address and spam folder. Use the latest email code after a resend. If you need an invitation, choose **Request access** on the updated sign-in page. You can keep playing locally.
- **Approval** — Use the terminal code for the command you started. Check your signed-in account and destination. If the command expired, run `robio deploy` again. Check the dashboard first if the connection failed during upload.
- **Full account** — On the updated dashboard, manage limits below the approval and choose **Check again** if needed. Resume paused hosting. **Sleep** ends an empty match while keeping the reusable link. **Stop** on the current release revokes the link. Delete only a stopped release you no longer need. Keep a working release for rollback. Deletion cannot restore consumed room time or traffic.
- **Game update** — For new joins to use an earlier release, choose **Roll back** on that release. Keep the reusable link. If you use your own website, restore the matching external client too.
- **Failed checks** — Run `robio validate` on a current build with Chrome or Chromium installed. For a timeout, close other busy applications and try again. For a changed server, save your work, rebuild any changed WASM and start a new deployment. Check the failing assertion before retrying.

## Ask for help

- [Report a bug](https://github.com/robio-io/robio/issues/new?template=bug.yml) with the smallest reproduction, expected result and observed result.
- [Give feedback](https://github.com/robio-io/robio/issues/new?template=feedback.yml) about the first match or your integration.
- [Report a vulnerability privately](https://github.com/robio-io/robio/security/advisories/new).

On 0.1.2 or newer, run `robio doctor --report` to generate a short local summary. Review it before posting. No report is sent automatically. On older versions share just the Robio version, operating system, architecture and browser. Never post raw logs, invites, links to rooms, keys, tickets, profile directories, player data or private game source.
