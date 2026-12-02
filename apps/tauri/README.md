# OpenMirasim Desktop Thin Shell (Tauri v2)

Cross-platform desktop client (**Linux / macOS / Windows**) wrapping the shared `apps/web` workbench with native desktop capabilities:

- **System Tray (`tray-icon`)**: quick show/hide toggle, pending approval tooltip badge, and background resident mode.
- **OS Keychain Token Storage (`keyring`)**: stores device tokens (`omt_...`) securely in macOS Keychain / Windows Credential Manager / Linux Secret Service (never writes tokens in plaintext to disk).
- **Multi-Server Profiles**: switch between dev/staging/production `om-server` hosts cleanly.
- **Local server**: "使用本机服务端" starts the bundled `om-server` as a supervised child process (`127.0.0.1`, a free port, data under the app data dir), moves its first Owner token straight into the OS keychain, and stops it when the shell quits. See `docs/rfc-client-connectivity.md`.
- **Native OS Notifications (`tauri-plugin-notification`)**: surfaces pending agent tool approvals directly to the OS notification center.

## Prerequisites

- Linux: run `./scripts/setup-env.sh --desktop` (installs `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`).
- macOS / Windows: standard Rust + Node.js 22 + pnpm toolchain, plus `cargo install tauri-cli --version "^2"`.

## Development & Packaging

```bash
# Start the Tauri desktop shell and its shared Web dev server
pnpm --filter @openmirasim/tauri dev

# Production desktop installer (.AppImage / .deb / .dmg / .msi)
pnpm --filter @openmirasim/tauri build

# Same, with om-server bundled for the local-server mode
pnpm --filter @openmirasim/tauri build:bundled

# Dev shell that can start a locally built om-server
pnpm --filter @openmirasim/tauri dev:local
```
