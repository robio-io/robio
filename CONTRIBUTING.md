# Contributing to Robio

Use macOS or Linux with rustup, Python 3.9+, Node 22.4+ for client tests and a browser for manual play. Rust is pinned by rust-toolchain.toml. After installing the toolchain and running `cargo fetch --locked`, development can stay offline.

GitHub Actions runs the multiplayer checks. Run the build and tests locally before opening a pull request. Use [public issues](https://github.com/robio-io/robio/issues/new/choose) for bugs and [private reporting](https://github.com/robio-io/robio/security/advisories/new) for security concerns.

```sh
cargo fmt --check
cargo clippy --offline --locked --all-targets -- -D warnings
cargo test --offline --locked
cargo build --offline --locked --release
ROBIO=target/release/robio node --experimental-websocket --test tests/browser.mjs
python3 tests/lab_stress.py --rounds 1000
python3 -B tests/integration.py
python3 -B tests/world.py
python3 -B tests/room_health.py
node tests/playback.mjs
cargo test --offline --locked --test live browser_lan
node tests/group_browser.mjs --lan
node tests/group_browser.mjs --new-game
cargo test --offline --locked --release --test load -- --include-ignored
ROBIO_SOAK_ROOMS=6 ROBIO_SOAK_SECONDS=120 cargo test --offline --locked --release --test host concurrent_paced_tls_rooms -- --ignored --nocapture
cargo test --offline --locked --release --test live hundred_seat_ -- --ignored --nocapture
cargo run --offline --locked --release -- benchmark --seed 42 --ticks 600
cargo run --offline --locked --release -- benchmark --example royale --seed 42
node --experimental-websocket tests/lab_play.mjs --all
python3 tests/preflight.py --all
python3 tests/release_matrix.py --all
python3 tests/party_stress.py --rooms 4 --rounds 10 --seed 42
python3 tests/asset_limits.py
python3 tests/seat_codes.py --full-room
ROBIO_RELAY_PLAYERS=12 node --experimental-websocket tests/relay_stress.mjs
python3 scripts/package.py
python3 tests/archive.py
```

See [client recovery tests](docs/validation.md#restart-the-client-relays) for the 100-process run and [browser verification](docs/validation.md#play-with-two-headless-browsers) for the optional Chrome check.

Tests need loopback TCP and UDP. The Battle Royale harness opens both ends of 100 connections in one process. Allow at least 320 file descriptors per process for the 128-seat limit test. The optional paced load tests cover echo and Battle Royale. On an Apple M2, 100 loopback WebSocket clients completed 120 rounds of two-byte echo requests at 60 Hz in about 2.00 seconds after joining. Each seat received its own 64-byte view, with two changing bytes. This short test excludes join time and uses a trivial Python game. Measure your own game, sustained loads, packet sizes, deadline misses and tail latencies separately.

The optional TLS soak launches separate local hosts, alternating 100-seat Battle Royale and 12-seat Heroes. Set 1–8 rooms and 1–7,200 seconds. With six rooms the client process opens 336 connections, so allow 512 descriptors. Each room has seeded application-level latency, jitter, loss and reordering. A participant resumes midway and repeats the pending request after a deliberately lost Welcome. The harness checks acknowledgements, seat counts, per-client visibility, liveness and mode votes. Heroes clients request rematches. Battle Royale clients validate Finished against their last snapshot and stay connected for liveness and resume after their single round. These measurements exercise loopback scheduling, TLS and encoding, with no external network.

For an hour of continuous matches with durable state, run the following command. Each room synchronizes every commit, resumes a seat halfway through and replays the entire journal in a fresh process on shutdown. The harness compares the final tick, acknowledgement and log hash. Allow additional time for replay. The TTL is 900 seconds, so runs longer than 1,800 seconds exercise resume after initial invitation expiry.

```sh
ROBIO_SOAK_SECONDS=3600 ROBIO_SOAK_ROOMS=3 ROBIO_SOAK_HEROES=1 cargo test --offline --locked --release --test host concurrent_paced_tls_rooms -- --ignored --nocapture
```

The release matrix builds each starter in a temporary workspace with a separate local identity. It compares direct and socket view hashes, exports, verifies the signer and build ID, starts the pinned host, reads room status, verifies the TLS fingerprint and compares the served page with the export. A second pool host per game issues a private file for every seat, checks a duplicate request and releases the seats. Without --all it runs the seven main starters.

The party stress test runs twelve concurrent CLI workers with seeded party sizes, shuffled duplicate requests and releases. It verifies team assignments, non-overlapping seats, sticky refusals and invalidated reservations. Try --rooms 32 --rounds 1 to exercise the full dispatch list. Each room runs a local TLS host and Python worker. The number of accepted parties depends on scheduling.

## Protocol changes

Follow [protocol conformance](docs/conformance.md). The reference model, its assertions, the loopback fixture and the mutation runner use the pinned Rust toolchain. Fetch dependencies once with `cargo fetch --locked`. Run the required checks before packaging. Use Chrome for browser tests, Node 24 or newer for TypeScript and the managed WASM compiler for the Loadout test. The first build downloads the compiler.

```sh
cargo test --locked --offline --test protocol -- --mutations
cargo test --locked --offline --test contracts -- --include-ignored
cargo test --locked --offline --test validation -- --include-ignored --test-threads=1
cargo test --locked --offline --test fluxyard -- --include-ignored --skip cli_only_fluxyard
```

The serial validation command includes `crossplay_under_cpu_contention`. It runs both hosted modes offline while up to eight threads compete for CPU. The same verifier limits and evidence apply. Development builds optimize the WASM interpreter with debug checks enabled so the full simulation still runs within the completion deadline.

For an intentional protocol change, review the model, assumptions, state count, frozen vectors and implementation together. Keep the expected transitions independent of the live code. A game cannot replace these tests.

## Publication boundary

The public checkout contains the CLI, engine, examples, guides and client-side tests. The hosted service, its operational tests and its infrastructure are maintained separately. Keep credentials, state and operator configuration out of this repository. Run `python3 tests/hosting_assets.py` after building the release CLI to exercise offline packaging.

## Changes

- Keep gameplay independent of the live server. Preserve seat privacy before encoding. Test malformed inputs, disconnects and slow or missing game responses.
- Keep fixture timing virtual. For a bug report include the exact CLI version, flags, first divergent tick and a reviewed trace when safe. Remove room keys, resume tickets and private data. Never commit local traces.
- Protocols v1 and v2 for live games, fixture v3 and trace v1 are distinct. Bump the corresponding identifier on incompatible changes. Update the offline docs, examples, test vectors and replay tests together. Keep the same trajectory hash unless the game or canonical encoding changes intentionally.
- Runtime contributions are under MPL 2.0. Starter files in examples/ and generated starter code are MIT-0. Use only code you have permission to contribute. Keep credentials, live state and private operator files outside this repository.

## Release candidate

Use semantic versioning for the CLI. Review Cargo.lock changes and test the seven primary starters and run the full game catalog from a clean directory. Run the commands above, then repeat packaging and compare SHA-256 checksums on the same host. The archive smoke test checks the executable and source against the checkout, runs the packaged Heroes and native examples over WebSockets, then signs and verifies a native release using a temporary profile. The packaging script normalizes timestamps, permissions and paths in a local archive under target/. It includes the executable, corresponding source, lockfile, third-party inventory, available license notices and Rust library notices. The Apple-specific shared notice comes from [objc2](https://github.com/madsmtm/objc2/blob/d7d2fa23ceaa5e6096c923b081040e5d81b3b9df/LICENSE.md). Review notices, signing and platform requirements before public distribution. The script never uploads, signs or publishes artifacts.

## npm release

Install the public CLI with `npm install -g @robioio/robio`. The launcher requires Node.js 20+ and a matching optional payload for macOS or Linux on x64 or arm64. Linux requires glibc 2.35+. On Windows, use a supported Linux distribution inside WSL.

To package locally after running `scripts/package.py`, pass its `.tar.gz` to `python3 scripts/package_npm.py`. This step uses Python 3.12+ and npm and writes tarballs to `target/npm/`. Pass the launcher tarball and the matching platform tarball to `python3 tests/npm_package.py` to smoke-test a global install against a local registry.

When GitHub Actions is enabled for a release, the `Robio npm packages` workflow builds and smoke-tests x64 and arm64 packages on macOS and Linux. Each runner uploads the tested npm tarballs and the original Robio archive with its checksum.

For a rehearsal before tagging, manually run the workflow on the candidate branch with `publish` disabled. It exercises all four runners and checks launcher equality and archive checksums. Only a matching tag build is eligible for publishing.

Tag the release `v<version>` using the version in `Cargo.toml`. The tag build produces artifacts for review. Download all four artifact directories intact. Verify each archive and npm checksum, compare the launcher copies and inspect the corresponding source, notices and build signatures. From the download root, reproduce the review job with `LC_ALL=C sha256sum npm-*/npm/*.tgz | LC_ALL=C sort > npm-checksums.txt` and `sha256sum npm-checksums.txt`. After release approval, dispatch `npm-release.yml` from the same tag with `publish` enabled, the tag build run ID in `reviewed_run` and that final digest in `reviewed_sha256`. This consumes the reviewed artifacts directly. Expired or changed artifacts require another review. Configure the npm trusted publisher for `@robioio/robio` with the GitHub repository `robio-io/robio` and workflow filename `npm-release.yml`.

For the first release, an npm maintainer can create `@robioio/robio` by publishing the four platform tarballs from the tag build. Use `npm publish <platform-tarball> --access public --tag <platform>` and the tags `darwin-arm64`, `darwin-x64`, `linux-arm64`, and `linux-x64`. After all four are available, publish the launcher tarball with `npm publish <launcher-tarball> --access public --tag latest`, then configure trusted publishing. The launcher pins exact native versions under npm aliases. Publish the platform tarballs before the launcher every time.
