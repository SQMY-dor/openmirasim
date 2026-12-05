# OpenMirasim

[English](README.md) | 简体中文

OpenMirasim 是一个开源的、以**单台 Linux 裸金属中心服务器**为核心的**团队协作式 C/S 架构跨平台 AI Agent 工作台**（面向 **30 人以内团队**，架构与交互理念借鉴 [Mirasim](https://mirasim.ai/)）。

它将多 Agent 并发会话、ACP 结构化交互与终端 PTY、Git Worktree 隔离、Linux 沙箱执行、工具权限审批与团队实时协作收敛到单台自托管 Linux 服务器，并通过统一协议为 Web 工作台、移动端 PWA、Tauri 桌面薄壳与 CLI/TUI 提供零上下文丢失的多端体验。

## 核心特性规划

- **单台 Linux 裸金属中心化架构**：所有会话状态、工作区、Git Worktree、Agent 进程与事件流由 `om-server` 统一托管，支持按 `last_seq` 断线续传与重启恢复。
- **团队多人协作（<=30 人）**：围绕团队空间（Space）提供 RBAC 权限管理、多成员实时同步、Queue & Steer 与原子化审批流；默认采用 BYOK，并通过宿主机鉴权代理隔离上游密钥。
- **结构化优先的多 Agent 接入**：
  - 优先通过 **ACP（Agent Client Protocol）** / `stream-json` 接入 **`opencode`**、**`dsh`**（DeepSeek Harness）、**`cc`**（Claude Code）、**`codexcli`**（Codex CLI）；
  - PTY 作为原生终端视图与兜底（asciicast v2 `.cast` 录制）；
  - **Antigravity GUI** 通过独立外置桥接进程（`om-gui-bridge` + Linux `Xvfb` 每用户独立隔离 + 可选 noVNC）接入，不污染核心服务端。
- **渐进式跨平台形态**：Web 工作台优先 -> 移动端 **PWA + Web Push** 审批 -> **Tauri v2 桌面薄壳**与 **Ratatui TUI**。

## 技术栈概览

| 层级 | 技术选型 | 说明 |
| --- | --- | --- |
| 中心服务端（Linux） | **Rust**（Axum + Tokio） | 单二进制部署、低内存占用、高并发 Actor 会话调度 |
| 协议与类型契约 | **Axum REST + WebSocket** + **`ts-rs`** | Rust `om-core` 为单一事实源生成 TS 类型；`/ws/events` 与 `/ws/pty` 分离 |
| 数据存储 | **`rusqlite`（SQLite WAL + 单写线程）** + `.cast` | 元数据与结构化事件入 SQLite；PTY 原始帧写环形缓冲与 asciicast v2 文件 |
| Linux 执行沙箱 | **`bubblewrap`（`bwrap`）+ `systemd-run`/cgroups v2** | 裸金属原生隔离：Worktree 挂载边界与 CPU/内存/PIDs 限制 |
| Web 与移动端 | **React 19 + TypeScript + Vite + pnpm**（含 **PWA**） | 一套代码服务浏览器工作台、移动端推送审批与桌面渲染层 |
| 桌面壳与终端 | **Tauri v2**（薄壳）+ **Clap / Ratatui**（`om-cli`） | 托盘/通知/Keychain、脚本化 `ctl` 控制面与终端 TUI |

## 文档导航

- [系统架构设计](docs/architecture.md)：C/S 拓扑、核心领域模型、Harness 抽象、Linux 裸金属沙箱与 Monorepo 结构。
- [技术栈与构建环境说明](docs/tech-stack.md)：详细选型依据、工具链版本约束与一键初始化说明。
- [路线图与协作分工](docs/roadmap.md)：Phase 0–4 可复现 Demo 验收清单、hark（Opus 5.5）与 Antigravity 的模块分工及并行防冲突规范。
- [架构与技术栈评审决议](docs/design-review.md)：R1–R7 评审意见与最终采纳结论。

## 快速初始化（Ubuntu 24.04）

```bash
# 安装 Phase 0–2 最小系统构建依赖（含 clang / lld / sqlite3 / bubblewrap）
bash scripts/setup-env.sh

# 如需开发 Phase 3 Tauri 桌面壳或 Phase 4 Android 构建，可按需追加：
# bash scripts/setup-env.sh --desktop
# bash scripts/setup-env.sh --android
```

## 从源码在本机运行

从仓库根目录安装前端依赖并构建工作台。使用 `package.json` 指定的 pnpm 版本。

```bash
pnpm install --frozen-lockfile
pnpm build
export OM_DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/openmirasim"
OM_BOOTSTRAP_TOKEN_FILE="$OM_DATA_DIR/bootstrap-owner.token" cargo run --locked --bin om-server
```

浏览器打开 [http://127.0.0.1:4939](http://127.0.0.1:4939)。首次启动会将 Owner 设备令牌写入上面的 `bootstrap-owner.token`，在连接页填入该令牌即可登录。再次启动时使用同一个 `OM_DATA_DIR`，即可继续已有会话。

只体验界面时，安装前端依赖后运行 `pnpm dev:web`，打开终端显示的地址，选择「进入本地 Mock 演示模式」。

## Linux systemd 服务部署

提供了一键安装与管理脚本 [`scripts/install-systemd.sh`](scripts/install-systemd.sh)，支持从发布包离线安装、从 GitHub Releases 自动下载并校验 SHA-256 安装，或从本地源码构建安装：

```bash
# 方式 A：从 Linux Release 压缩包一键安装（自动识别同目录 ./bin 与 ./web）
tar -xzf openmirasim-vX.Y.Z-linux-x86_64.tar.gz
cd openmirasim-vX.Y.Z-linux-x86_64
sudo ./install-systemd.sh --bind 0.0.0.0:4939

# 方式 B：在线一键拉取最新 Release 并安装为 systemd 服务
curl -fsSL https://raw.githubusercontent.com/SQMY-dor/openmirasim/main/scripts/install-systemd.sh \
  | sudo bash -s -- --bind 0.0.0.0:4939

# 方式 C：从本地已编译的源码目录安装（target/release + apps/web/dist）
sudo bash scripts/install-systemd.sh --from-source --bind 0.0.0.0:4939
```

常用运维与可选参数：

```bash
# 查看初始 Owner 设备令牌（首次启动自动写入，权限 0600）
sudo cat /var/lib/openmirasim/bootstrap-owner.token

# 查看服务状态与健康检查 / 编辑配置后重启
sudo bash scripts/install-systemd.sh --status
sudo $EDITOR /etc/openmirasim/server.env && sudo systemctl restart openmirasim-server
sudo journalctl -u openmirasim-server -f

# 可选同时安装加密中继网关（om-gateway）或外部 GUI 桥接（om-gui-bridge）
sudo bash scripts/install-systemd.sh --with-gateway --with-gui-bridge

# 若运行在不支持 bubblewrap 用户命名空间的容器/VPS 中，可显式追加：
sudo bash scripts/install-systemd.sh --allow-direct-sandbox

# 预览将生成的 unit 与配置（不改动系统）/ 卸载（默认保留配置与数据，加 --purge 彻底清理）
bash scripts/install-systemd.sh --dry-run
sudo bash scripts/install-systemd.sh --uninstall
```

## 许可证

本项目采用 [Apache License 2.0](LICENSE) 开源许可。
