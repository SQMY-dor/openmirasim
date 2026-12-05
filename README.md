# OpenMirasim

English | [简体中文](README.zh-CN.md)

[![CI](https://github.com/SQMY-dor/openmirasim/actions/workflows/ci.yml/badge.svg)](https://github.com/SQMY-dor/openmirasim/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/SQMY-dor/openmirasim)](https://github.com/SQMY-dor/openmirasim/releases)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)

**OpenMirasim** is an open-source, self-hosted, client-server AI agent workbench built around a single central server (`om-server`), designed for solo engineers and small teams (up to ~30 members) and inspired by [Mirasim](https://mirasim.ai/).

It centralizes concurrent AI coding agents, structured ACP / NDJSON streams, native PTY terminals, Git worktree isolation, Linux `bubblewrap` sandboxing, tool approval workflows, model credential proxying, and real-time team collaboration onto a single Rust binary—giving Web, mobile PWA, Tauri desktop, Android, CLI, and TUI clients a seamless, zero-context-loss experience across disconnects and server restarts.

---

## Key Features

### Single-Server Core & Seamless Recovery
- **Single-Binary Rust Server (`om-server`)**: Hosts all spaces, workspaces, Git worktrees, agent processes, event streams, schedules, and audit logs with SQLite (WAL mode + dedicated single-writer thread) and zero external database dependencies.
- **Zero-Context-Loss Reconnect**: Every session event carries a monotonic `seq` number; clients submit `last_seq` on reconnect to replay missed events before resuming live streaming—surviving page refreshes, network drops, and server restarts.

### Structured-First Multi-Agent Orchestration
- **Built-in CLI Agent Harnesses**:
  - **`opencode`** — native ACP (`opencode acp`)
  - **`dsh`** (DeepSeek Harness) — native ACP (`dsh acp`)
  - **`cc`** (Claude Code) — structured NDJSON (`claude -p --output-format stream-json`)
  - **`codexcli`** (OpenAI Codex CLI) — structured NDJSON (`codex exec --json`)
  - **`mock`** — deterministic in-process harness for demos, CI, and E2E tests
- **External ACP v1 Integration & Outbound Sharing**: Register any host ACP program via `OM_EXTERNAL_AGENTS_FILE`, or expose configured Space Assistants to external ACP clients over `om-cli acp` using revocable, scoped share tokens (`OM_AGENT_SHARE_TOKEN`).
- **Native PTY Terminal & Session Recording**: Dedicated binary WebSocket stream (`/ws/pty/:session_id`) backed by `portable-pty`, an in-memory ring buffer, embedded `xterm.js`, and **asciicast v2 (`.cast`)** recording & replay.
- **Isolated GUI Agent Bridge (`om-gui-bridge`)**: Optional external process for GUI agents (e.g., Antigravity GUI) running under Linux `Xvfb` with per-member `0700` profile isolation, concurrency quotas, idle reclamation, and noVNC handoff for human takeover.

### Isolation, Approvals & Credential Security
- **Git Worktree Isolation & Review**: Parallel sessions run in dedicated Git worktrees with an in-app file tree, code preview, live Git diff, and side-by-side multi-session Git review.
- **Linux Execution Sandbox**: `bubblewrap` (`bwrap`) bind-mount isolation scoped to each session's worktree, plus optional `systemd-run` / cgroups v2 CPU, memory, and PID limits (with an explicit loopback/local-mode direct fallback where `bwrap` is unavailable).
- **Atomic Tool Approval Gates**: High-risk actions pause execution and surface `ApprovalRequest` cards across Web, PWA Web Push, desktop notifications, CLI, and TUI—with atomic resolution (preventing duplicate approvals) and per-session remembered rules.
- **Host Auth Proxy, Subscription Pools & Shared Model Credits**:
  - Upstream provider keys (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `DEEPSEEK_API_KEY`, `OPENROUTER_API_KEY`, or OpenAI/Anthropic-compatible relays) never enter agent sandboxes; agents receive only short-lived `ost_...` session tokens.
  - **Subscription Pool Failover**: Pool multiple accounts/keys with error-aware classification, cooldown timers, automatic pre-stream failover, and prompt-cache-preserving session affinity (`auto`, `session`, `turn`, `off`, `strict`).
  - **Shared Model Credits**: Optional self-hosted credit ledger (`OM_MODEL_CREDIT_RATES_FILE`) with expiring batches, atomic reservation/settlement, per-member caps, and usage dashboards.

### Team Collaboration & Automation
- **Spaces, Invites & RBAC**: Manage teams of up to ~30 members with `Owner`, `Admin`, `Member`, and `Viewer` roles, invite links (instant join or admin-approved), revocable device tokens (`omt_...`), and audit logs.
- **Real-Time Multi-Member Workspace**: Shared sessions with configurable access control, **Queue & Steer** (queue, jump-ahead, steer with automatic fallback), up to 4-pane split view, and a unified **Attention Inbox**.
- **Channels, Threads, DMs & `@Mira Bot`**: Collaborate in team channels/threads or direct messages and delegate multi-step tasks to configured Space Assistants via `@Mira Bot` with automatic background sessions and status tracking.
- **Issues, Artifacts & Conversation Branching**: Track team issues with assignees and acceptance workflows, publish versioned workspace artifacts (up to 1 MiB/version), and **fork or rerun** any completed turn into a fresh isolated worktree (optionally switching agent or model).
- **Schedules, Goals, Dispatch & MCP/Skills Hub**: Run one-shot, interval, or weekday schedules; goal-driven agent loops; session-to-session dispatches; and a two-tier (Space + Workspace) **MCP Hub & Skills** registry.

### Cross-Platform Clients & Zero-Port Private Gateway
- **Web Workbench & Mobile PWA**: Single React 19 + TypeScript + Vite app supporting desktop browsers, installable mobile PWA, Service Worker **Web Push** approval alerts, light/dark themes, and a zero-backend Local Mock demo mode.
- **Tauri v2 Desktop App**: Cross-platform thin shell (Windows / Linux / macOS) with system tray, native OS notifications, OS Keychain token storage, multi-server profiles, and one-click bundled local-server mode.
- **Android Client**: Signed ARM64 APK for mobile monitoring and approvals.
- **CLI & Ratatui TUI (`om-cli`)**: Scriptable pure-JSON control plane (`ctl`), interactive terminal dashboard with live PTY attach (`tui`), ACP bridge (`acp`), and private gateway tunnel client (`tunnel`).
- **Private Encrypted Relay Gateway (`om-gateway` + `om-tunnel`)**: Reach an `om-server` behind NAT with **zero open inbound ports**. Every client stream runs end-to-end **Noise `NK`** (`Noise_NK_25519_ChaChaPoly_BLAKE2s`) pinned to the server's public key in its connection code (`omc1.…`)—the gateway forwards ciphertext only.

---

## Architecture

```mermaid
flowchart TB
    subgraph Clients["Cross-Platform Clients"]
        Web["Web Workbench & Mobile PWA (React 19 + Vite)"]
        Desktop["Desktop App (Tauri v2 · Win / Linux / macOS)"]
        Mobile["Android App (ARM64 APK)"]
        CLI["om-cli (JSON ctl / Ratatui TUI / ACP / Tunnel)"]
    end

    Gateway["om-gateway (Optional Private E2E Relay · Noise NK)"]

    subgraph Server["Central Server (om-server · Rust / Axum / Tokio)"]
        API["REST API · /ws/events (JSON) · /ws/pty (Binary)"]
        Auth["Auth, RBAC, Invites & Audit"]
        Orchestrator["Session Orchestrator · Queue & Steer · Approvals · Scheduler"]
        Workspace["Workspace & Git Worktrees"]
        KeyProxy["Host Key Proxy · Subscription Pools · Shared Credits"]
        Sandbox["Linux Sandbox (bubblewrap + systemd-run / cgroups v2)"]
    end

    subgraph Agents["Isolated Agents"]
        CLI_Agents["CLI & ACP Agents (opencode / dsh / cc / codexcli / external ACP)"]
        GUIBridge["om-gui-bridge (Optional Xvfb + per-user Profile + noVNC)"]
    end

    subgraph Storage["Local Persistence"]
        SQLite[("SQLite WAL (rusqlite)")]
        Cast[("Asciicast v2 (.cast) & Artifacts")]
        Worktrees[("Git Worktrees")]
    end

    Web <-->|"HTTPS / WSS"| API
    Desktop <-->|"HTTPS / WSS / Local Sidecar"| API
    Mobile <-->|"HTTPS / WSS"| API
    CLI <-->|"HTTP / WS"| API

    Desktop -.->|"omc1.… Tunnel"| Gateway
    CLI -.->|"om-cli tunnel"| Gateway
    Gateway -.->|"Outbound WSS"| Server

    API --> Auth
    API --> Orchestrator
    API --> Workspace
    Orchestrator --> Sandbox
    Orchestrator -.-> GUIBridge
    Sandbox --> CLI_Agents
    CLI_Agents -.->|"Short-lived ost_... token"| KeyProxy

    Auth --> SQLite
    Orchestrator --> SQLite
    Orchestrator --> Cast
    Workspace --> Worktrees
```

---

## Quick Start

### 1. Prebuilt Releases

Download binaries and installers from the [GitHub Releases](https://github.com/SQMY-dor/openmirasim/releases) page (all assets include `SHA256SUMS.txt`):

| Platform | Asset | Contents |
| --- | --- | --- |
| **Linux (x86_64)** | `openmirasim-vX.Y.Z-linux-x86_64.tar.gz` | `om-server`, `om-cli`, `om-gateway`, `om-gui-bridge`, prebuilt Web UI (`web/`), and `install-systemd.sh` |
| **Windows (x64 Installer)** | `OpenMirasim-vX.Y.Z-windows-x64-setup.exe` | Tauri v2 desktop NSIS installer with bundled `om-server.exe` and Web UI (supports one-click local/LAN server mode) |
| **Windows (x64 Portable)** | `OpenMirasim-vX.Y.Z-windows-x64-portable.zip` | Extract-and-run portable desktop bundle with bundled `om-server.exe` and Web UI |
| **Android (ARM64)** | `OpenMirasim-vX.Y.Z-android-arm64.apk` | Signed ARM64 Android client APK |

### 2. Deploy on Linux with systemd (Recommended for Servers)

[`scripts/install-systemd.sh`](scripts/install-systemd.sh) supports installing from a downloaded release tarball, fetching the latest GitHub Release online (with SHA-256 verification), or installing from a local source build:

```bash
# Option A: Install from an extracted Linux release tarball
tar -xzf openmirasim-vX.Y.Z-linux-x86_64.tar.gz
cd openmirasim-vX.Y.Z-linux-x86_64
sudo ./install-systemd.sh --bind 0.0.0.0:4939

# Option B: One-command online install from the latest GitHub Release
curl -fsSL https://raw.githubusercontent.com/SQMY-dor/openmirasim/main/scripts/install-systemd.sh \
  | sudo bash -s -- --bind 0.0.0.0:4939

# Option C: Install from a local source build (target/release + apps/web/dist)
sudo bash scripts/install-systemd.sh --from-source --bind 0.0.0.0:4939
```

Common operations:

```bash
# Read the initial Owner device token (written automatically on first boot, mode 0600)
sudo cat /var/lib/openmirasim/bootstrap-owner.token

# Check service status & health, edit environment config, or follow logs
sudo bash scripts/install-systemd.sh --status
sudo $EDITOR /etc/openmirasim/server.env && sudo systemctl restart openmirasim-server
sudo journalctl -u openmirasim-server -f

# Optionally also install the encrypted relay gateway (om-gateway) or GUI bridge (om-gui-bridge)
sudo bash scripts/install-systemd.sh --with-gateway --with-gui-bridge

# On containers/VPS environments without bubblewrap user namespaces:
sudo bash scripts/install-systemd.sh --allow-direct-sandbox

# Preview generated units without changing the system / uninstall (add --purge to remove config & data)
bash scripts/install-systemd.sh --dry-run
sudo bash scripts/install-systemd.sh --uninstall
```

### 3. Run from Source (Local Development)

**Prerequisites**: Rust **1.89+** (full workspace / `om-server`; `rust-toolchain.toml` tracks `stable`), **Node.js 22+**, and the **`pnpm`** version pinned in [`package.json`](package.json).

On Ubuntu 24.04, install native build and sandbox dependencies (`clang`, `lld`, `sqlite3`, `bubblewrap`, etc.) with:

```bash
bash scripts/setup-env.sh

# Optional extras for Tauri desktop or Android builds:
# bash scripts/setup-env.sh --desktop
# bash scripts/setup-env.sh --android
```

Build the Web UI and start `om-server`:

```bash
pnpm install --frozen-lockfile
pnpm build
export OM_DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/openmirasim"
OM_BOOTSTRAP_TOKEN_FILE="$OM_DATA_DIR/bootstrap-owner.token" cargo run --locked --bin om-server
```

Open [http://127.0.0.1:4939](http://127.0.0.1:4939) in your browser and paste the initial Owner token from `$OM_DATA_DIR/bootstrap-owner.token`. Reusing the same `OM_DATA_DIR` preserves sessions and history across restarts.

> **UI-only Demo Mode**: To preview the workbench UI without starting a server, run `pnpm dev:web`, open the local URL printed by Vite, and click **Local Mock Demo Mode** (`进入本地 Mock 演示模式`).

---

## Connecting Behind NAT (`om-gateway`)

When `om-server` runs behind NAT (an office workstation or home server), you can connect it outbound to a self-hosted `om-gateway` on a public host—requiring **zero inbound ports** on the agent server:

1. Generate a registration secret and digest on the gateway host with `om-gateway new-secret`, and run `om-gateway` behind TLS (Caddy / nginx on port 443).
2. Start `om-server` with `OM_GATEWAY_URL=wss://gw.example.com` and `OM_GATEWAY_SECRET_FILE=...`; it prints a connection code (`omc1.…`) containing the gateway URL, host ID, and server public key.
3. Paste the `omc1.…` connection code (or a one-step invite connection code) into the desktop app, or run `om-cli tunnel omc1.…` to expose a local encrypted tunnel at `http://127.0.0.1:4941` for `om-cli ctl`, `om-cli tui`, or your local browser.

See [`docs/gateway.md`](docs/gateway.md) for full configuration and hardening options.

---

## CLI & TUI (`om-cli`)

| Command | Description |
| --- | --- |
| `om-cli ctl` | Scriptable pure-JSON control plane for spaces, members, tokens, workspaces, sessions, prompts, queues, approvals, schedules, goals, dispatches, MCP/skills hubs, subscription pools, and audit logs |
| `om-cli tui` | Interactive Ratatui multi-session terminal dashboard with live `/ws/events` approvals and direct `/ws/pty` attach (`Ctrl+]` to detach) |
| `om-cli acp` | ACP v1 stdio bridge exposing a shared OpenMirasim assistant to external ACP clients (`OM_AGENT_SHARE_TOKEN`) |
| `om-cli tunnel <omc1.…>` | Opens a local end-to-end encrypted loopback tunnel to a server behind `om-gateway` |

---

## Tech Stack & Repository Layout

| Layer | Technology |
| --- | --- |
| Central Server & Runtime | **Rust** (Axum 0.8 + Tokio) |
| Protocol & Type Contracts | **REST + WebSocket** (`/ws/events` JSON + `/ws/pty` Binary) + **`ts-rs`** (Rust-to-TypeScript codegen) |
| Persistence | **`rusqlite`** (SQLite WAL + dedicated single-writer thread) + **asciicast v2** (`.cast`) |
| Execution Sandbox | **`bubblewrap` (`bwrap`)** + **`systemd-run` / cgroups v2** |
| Encrypted Relay Tunnel | **Noise `NK`** (`snow`, `ChaChaPoly_BLAKE2s`) over WebSockets (`om-tunnel` + `om-gateway`) |
| Web & Mobile PWA | **React 19 + TypeScript 5 + Vite + pnpm + xterm.js** |
| Desktop, Mobile & CLI | **Tauri v2** (Desktop & Android) + **Clap / Ratatui** (`om-cli`) |

```text
openmirasim/
├── crates/
│   ├── om-core/          # Domain models, event protocol (ts-rs), Harness & Sandbox traits
│   ├── om-server/        # Central server (API, SQLite WAL, ACP, orchestrator, sandbox, proxy, scheduler, PTY)
│   ├── om-cli/           # JSON control plane (ctl), Ratatui dashboard (tui), ACP bridge, tunnel client
│   ├── om-gateway/       # Zero-knowledge encrypted relay gateway for NAT traversal
│   ├── om-tunnel/        # Noise NK end-to-end encrypted tunnel library shared by server, gateway & clients
│   └── om-gui-bridge/    # Optional isolated Xvfb / noVNC external bridge for GUI agents
├── apps/
│   ├── web/              # Shared React 19 + TypeScript + Vite workbench & mobile PWA
│   └── tauri/            # Tauri v2 desktop thin shell & Android project scripts
├── scripts/              # Environment setup (setup-env.sh), systemd installer, sidecar bundler
├── tests/e2e/            # Playwright full-stack & PWA recovery E2E tests
└── docs/                 # Architecture, gateway, team workspace, pools, credits & design docs
```

---

## Documentation

Most in-depth design and operational guides in `docs/` are currently written in Chinese:

- [`docs/architecture.md`](docs/architecture.md) — System architecture, domain model, Harness trait, and Linux sandbox design *(Chinese)*
- [`docs/tech-stack.md`](docs/tech-stack.md) — Technology choices, toolchain requirements, and environment setup *(Chinese)*
- [`docs/team-workspace.md`](docs/team-workspace.md) — Team spaces, invites, `@Mira Bot`, issues, artifacts, split-pane, automation, and conversation branching *(Chinese)*
- [`docs/gateway.md`](docs/gateway.md) — Private encrypted relay gateway (`om-gateway`) deployment & pairing *(Chinese)*
- [`docs/external-agent-sharing.md`](docs/external-agent-sharing.md) — Registering external ACP v1 agents and sharing assistants via `om-cli acp` *(Chinese)*
- [`docs/shared-model-credits.md`](docs/shared-model-credits.md) — Self-hosted shared model credit ledger and member caps *(Chinese)*
- [`docs/subscription-pool-failover.md`](docs/subscription-pool-failover.md) — Multi-account subscription pooling, error classification, cooldowns, and session affinity *(Chinese)*
- [`docs/roadmap.md`](docs/roadmap.md) — Phased milestones and verification checklists *(Chinese)*
- [`apps/tauri/README.md`](apps/tauri/README.md) — Tauri v2 desktop thin shell development & packaging *(English)*

---

## Development & Testing

```bash
# Rust formatting, linting, and unit/integration tests
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Web typechecking and unit tests
pnpm typecheck
pnpm test

# Full-stack Playwright E2E tests (requires built om-server and apps/web/dist)
pnpm test:e2e:fullstack
```

---

## License

Licensed under the [Apache License 2.0](LICENSE).
