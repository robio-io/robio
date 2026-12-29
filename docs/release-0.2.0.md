# Robio 0.2.0

## Start or upgrade

Check `robio --version` and `robio doctor --json`. Read `robio docs new-game` for the installed instructions. A fresh FPS starts offline with 12 editable seats, bots and a bundled 60 Hz WASM module. The first rebuild after changing game.rs downloads a verified compiler. Existing Python workers still require Python 3.9+.

- **LAN behavior changed.** In 0.2.0, `robio play --lan` serves an unencrypted link and QR to browsers on trusted private Wi-Fi. Keep the link private. To retain the encrypted 0.1.9 workflow, use `robio play --lan --pinned` on the host and `robio join --open` on guests.
- **Custom games.** Compare a fresh starter in a separate directory with your existing project. Preserve local edits. Review [layouts and bindings](layout.md), the contract ID, gameplay checks, touch controls and client transport. Use the loadout template for a custom WASM example. Rebuild changed rules and regenerate codecs when layouts change.
- **Native clients.** Run `robio generate --out ../arena-sdk` for Rust and TypeScript codecs and the Rust reference client. Read [native crossplay](native.md) for recovery and app integration. Test each platform and renderer separately.
- **Publishing.** Run `robio test --wire`, `robio preflight`, `robio validate --json` and `robio deploy --check` locally. Browser checks need Chrome or Chromium. Require successful validation with `verified: true` under `robio-e2e-v2`. Supply missing [gameplay evidence](validation.md) before publishing. Browser releases require desktop, touch and mixed browser/native checks. Native-only releases require two native clients. Cloud independently verifies uploads and must support this policy. Check the suggested project name before approving an update. Only run an upload with the developer’s permission.

Local and LAN play need no account. Cloud publishing remains invitation-only.
