# DeskMesh

> **LAN-native cross-platform desktop mesh & unified MCP control plane for AI agents (Rust + GPUI).**
> 面向 AI Agent 的跨平台局域网桌面网格与统一 MCP 控制平面（Rust + GPUI）。

DeskMesh lets an AI coding agent on your primary machine (e.g., macOS) discover, pair with, transfer installers to, execute commands on, and visually test GUI apps across your Windows and Linux machines — all through a single native binary and a single aggregated MCP server.

---

## Key Design Principles

- **One binary, two roles**: Run as a **Controller** (on your primary workstation) or a **Node** (on each test machine).
- **Decoupled headless core**: The daemon, transport, execution engine, and MCP server never depend on GPUI, so headless Linux servers, Windows Session 0 services, and `stdio` MCP subprocesses run without a GPU context.
- **Zero-config discovery, strong security**: mDNS (`_deskmesh._tcp.local.`) discovers LAN peers automatically; first-time trust uses a 6-digit SPAKE2 pairing code that exchanges long-term Ed25519 / mTLS certificates.
- **Control/data separation**: Large installers and logs stream directly over dedicated QUIC streams with SHA-256 verification — never routed through LLM context windows.
- **Human-in-the-loop safety**: Every Node exposes permission tiers (`ReadOnly`, `TestMode`, `FullControl`), an audit timeline, and a hardware/UI emergency Kill Switch.

---

## Architecture Overview

```text
                ┌────────────────────────────────────────────────────┐
                │                 Controller (macOS)                 │
                │                                                    │
                │  [AI Agent] ──(MCP stdio / HTTP)──▶ [mcp-server]   │
                │                                          │         │
                │  [GPUI Desktop App] ◀───(Local IPC)──────┤         │
                │                                          ▼         │
                │                                  [controller-core] │
                └──────────────────────────────────────────┬─────────┘
                                                           │
                    mDNS discovery + 6-digit SPAKE2 + QUIC/mTLS direct link
                                     ┌─────────────────────┴─────────────────────┐
                                     ▼                                           ▼
                    ┌─────────────────────────────────┐         ┌─────────────────────────────────┐
                    │         Windows Node            │         │          Linux Node             │
                    │  [GPUI Tray/Panel] ◀─(Pipe)─┐   │         │  [GPUI Tray/Panel] ◀─(UDS)─┐    │
                    │  [Desktop Worker (UIA/DXGI)]    │         │  [Desktop Worker (X11/    │    │
                    │           ▲ (Named Pipe)        │         │    AT-SPI / Portal)]      │    │
                    │  [Node Daemon (QUIC/File/Shell)]│         │  [Node Daemon (QUIC/File/ │    │
                    └─────────────────────────────────┘         │    Shell)] (headless ok)  │    │
                                                                └─────────────────────────────────┘
```

---

## Workspace Layout

```text
deskmesh/
├── Cargo.toml                  # Workspace root & shared dependency pins
├── docs/
│   ├── ARCHITECTURE.md         # System architecture & platform strategies
│   ├── PROTOCOL.md             # mDNS, SPAKE2/mTLS, QUIC framing & MCP tool schemas
│   └── ROADMAP.md              # Milestones M0–M4 and acceptance criteria
├── crates/
│   ├── core-protocol/          # Shared types, RPC frames, file transfer & MCP specs
│   ├── core-crypto/            # Identity fingerprints, SPAKE2 pairing & mTLS trust store
│   ├── core-discovery/         # mDNS discovery trait & service constants
│   ├── core-transport/         # QUIC multiplex stream kinds & transfer progress
│   ├── exec-engine/            # Cross-platform Shell / PTY & process manager traits
│   ├── gui-engine/             # Cross-platform screen observation & UI action traits
│   ├── node-daemon/            # Node runtime config & atomic KillSwitch
│   ├── controller/             # Controller config & paired/discovered NodeRegistry
│   └── mcp-server/             # Aggregated MCP server spec & transport config
└── apps/
    ├── cli/                    # Unified headless binary (`deskmesh`)
    └── desktop/                # Native Rust GPUI app (`deskmesh-desktop`, `gpui-kit` + `gpui-component`)
```

---

## Quickstart

### 0. Install Prebuilt Releases (macOS / Linux / Windows)
Download native installers directly from [GitHub Releases](https://github.com/Leonezz/deskmesh/releases/latest):
- **macOS (Apple Silicon)**: `DeskMesh-vX.Y.Z-aarch64-apple-darwin.dmg` (Developer ID signed & notarized)
- **Ubuntu / Debian (x86_64)**: `sudo apt install ./deskmesh_X.Y.Z_amd64.deb`
- **Windows (x86_64)**: `DeskMesh-vX.Y.Z-x86_64-pc-windows-msvc.msi`

Or use the one-line installer (CLI + Desktop):
```bash
# macOS / Linux
curl -fsSL https://github.com/Leonezz/deskmesh/releases/latest/download/install.sh | sh
```
```powershell
# Windows (PowerShell)
irm https://github.com/Leonezz/deskmesh/releases/latest/download/install.ps1 | iex
```

### 1. Run a Node on your target Windows / Linux machine
```bash
cargo run -p deskmesh -- node --name win-test --permission test-mode
# Prints a one-time 6-digit SPAKE2 pairing code and listen address (default 48120/udp)
```

### 2. Start the Controller (or GPUI Desktop App) on your Mac
```bash
# Headless controller daemon (IPC + live mDNS)
cargo run -p deskmesh -- controller

# Pair with the node using its address and 6-digit code
cargo run -p deskmesh -- pair 192.168.1.42:48120 482913

# Or launch the native GPUI desktop console (gpui-kit + gpui-component)
cargo run -p deskmesh-desktop
```

### 3. Connect Your AI Agent (Single Unified MCP Server)
Add DeskMesh to Claude Code, Cursor, Claude Desktop, or Antigravity:
```json
{
  "mcpServers": {
    "deskmesh": {
      "command": "deskmesh",
      "args": ["mcp", "--transport", "stdio"]
    }
  }
}
```
Or expose Streamable HTTP:
```bash
deskmesh mcp --transport http --bind 127.0.0.1:48121
```

### 4. Verify & Run Tests
```bash
cargo test --workspace
cargo run -p deskmesh -- --help
cargo run -p deskmesh -- status
```

### 5. OTA Self-Update
```bash
# Check latest GitHub release
deskmesh update --check

# Update from GitHub Releases and restart node service
deskmesh update --from-github --restart-service

# LAN/offline OTA update from a Controller-pushed binary with SHA-256 verification
deskmesh update --from-file /tmp/deskmesh.new --sha256 <hex> --restart-service
```

### Linux Build Prerequisites (for `deskmesh-desktop`)

On Ubuntu/Debian, install the system libraries required by GPUI before building `deskmesh-desktop`:

```bash
sudo apt-get install -y \
  libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libx11-dev \
  libwayland-dev libvulkan-dev libfontconfig1-dev libasound2-dev pkg-config
```

The headless workspace (`cargo test --workspace --exclude deskmesh-desktop` and `cargo build -p deskmesh`) requires no GUI system dependencies.

---

## Documentation & Roadmap

- [Architecture Design (`docs/ARCHITECTURE.md`)](docs/ARCHITECTURE.md)
- [Protocol & MCP Contracts (`docs/PROTOCOL.md`)](docs/PROTOCOL.md)
- [Packaging, Signing & VM Snapshots (`docs/PACKAGING.md`)](docs/PACKAGING.md)
- [Roadmap (`docs/ROADMAP.md`)](docs/ROADMAP.md)

All 10 unified MCP tools (`list_nodes`, `push_file`, `pull_file`, `exec_command`, `process_start`, `process_poll`, `process_kill`, `screen_observe`, `ui_action`, `rollback_snapshot`) and milestones **M0–M4** are implemented. See [GitHub Milestones](https://github.com/Leonezz/deskmesh/milestones).

## License

[MIT](LICENSE)
