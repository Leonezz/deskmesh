<div align="center">

<img src="landing/media/deskmesh.png" width="76" height="76" alt="">

# DeskMesh

**Test desktop apps on real computers through one MCP server.**

[Website](https://deskmesh.zhuwenq.cc/) · [Download](https://github.com/Leonezz/deskmesh/releases/latest) · [Watch a cross-platform test](https://deskmesh.zhuwenq.cc/#cross-platform) · [Copy the agent setup](#set-up-with-an-agent) · [中文指南](https://deskmesh.zhuwenq.cc/zh/)

[![DeskMesh MCP server](https://glama.ai/mcp/servers/Leonezz/deskmesh/badges/score.svg)](https://glama.ai/mcp/servers/Leonezz/deskmesh)

</div>

DeskMesh connects your coding agent to paired **macOS, Windows and Linux** computers on your local network. Send a build to a test PC, launch it, inspect the screen and bring back the logs without leaving your workstation. The agent uses one [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) server for every paired device.

在一台主控电脑上，让 AI Agent 通过同一个 MCP 服务，把构建产物发到局域网里的测试机、检查真实界面并取回日志。[安装与配对](https://deskmesh.zhuwenq.cc/zh/#start) · [复制给 Agent](https://deskmesh.zhuwenq.cc/zh/#agent)

## One request, two test machines

Shared folders move builds. Remote desktop lets you run them. With DeskMesh, ask your coding agent on a Mac to test YAMS Analyzer on Windows 11 and Ubuntu, bring back screenshots and reports, then repeat the test with a different file.

[![Watch a Mac coordinate the same test on Windows 11 and Ubuntu 24.04 with DeskMesh](landing/media/cross-platform.jpg)](https://deskmesh.zhuwenq.cc/#cross-platform)

**[Watch the 60-second test with English subtitles](https://deskmesh.zhuwenq.cc/#cross-platform)** · [观看跨端实测](https://deskmesh.zhuwenq.cc/zh/#cross-platform) · [MP4](landing/media/cross-platform.mp4?raw=1)

## What can I do with DeskMesh?

| On your workstation | On a paired test machine |
| --- | --- |
| Send a build and retrieve the logs | Transfer files directly over QUIC with SHA-256 checks. File contents stay out of the model context during transfer. |
| Check how a build actually looks | Launch an app, request a screenshot or accessibility tree, and exercise the UI where supported. |
| Choose a machine before a test | Check reachability, latency, CPU, memory, uptime and transfer rates in **Topology**. |
| Review what ran | Inspect recent requests in **Activity**. Set permissions on the test machine and use **Emergency stop** to pause remote work. |

[![Short DeskMesh walkthrough showing device selection, MCP setup and network activity](landing/media/walkthrough.gif)](https://deskmesh.zhuwenq.cc/#demo)

[Watch the full walkthrough with captions](https://deskmesh.zhuwenq.cc/#demo) · [Download the MP4](https://deskmesh.zhuwenq.cc/media/deskmesh.mp4)

## Quick start

Use two computers on the same trusted network. Your **controller** runs the MCP client. A **node** is a computer you want to test on. Both roles come in the same installer.

1. **Install DeskMesh on both computers.** Run the quick-install script below, or download a package from the [latest release](https://github.com/Leonezz/deskmesh/releases/latest). Open DeskMesh on the controller and leave it running.

```sh
# macOS (Apple Silicon) or Linux (x86_64) — downloads, verifies SHA-256, and installs deskmesh + deskmesh-desktop
curl -fsSL https://github.com/Leonezz/deskmesh/releases/latest/download/install.sh | sh
```

```powershell
# Windows PowerShell
irm https://github.com/Leonezz/deskmesh/releases/latest/download/install.ps1 | iex
```

*If you download `install.sh` manually in a browser or with `curl -O`, run `sh install.sh` (or `chmod +x install.sh && ./install.sh`), since HTTP downloads do not preserve the Unix execute bit.*
2. **On the test machine**, open **Local node**. Choose **Read only** before pressing **Start node**. Keep the six-digit pairing code on that screen.
3. **On the controller**, open **Devices → Add device**, select the nearby machine and compare its fingerprint with the one on the node. Enter the code yourself within three minutes. Click **Pair device**, then **Check status**. If discovery is unavailable, use the node's LAN address from **Show IPs** and its port (default UDP 48120).
4. **Connect your MCP client.** Under **MCP setup**, copy the JSON entry generated for your installation. Merge the `deskmesh` entry into your client's server configuration and reload the client. Ask the agent to run the [first check](#first-check).

| Platform | Installer | Where to start |
| --- | --- | --- |
| macOS 13+ on Apple Silicon | DMG | Drag DeskMesh to Applications. The CLI is in `/Applications/DeskMesh.app/Contents/MacOS/deskmesh`. |
| Windows x64 | MSI | Open DeskMesh from Start. Open a new terminal for the updated PATH. |
| Debian / Ubuntu x86-64 (22.04+) | DEB | Install with `sudo apt install ./deskmesh_*_amd64.deb` from a directory containing one matching package. Runtime dependencies are declared in the package (`glibc >= 2.35`). |
| Fedora / RHEL / openSUSE x86-64 | RPM | Install with `sudo dnf install ./deskmesh-*.x86_64.rpm` (built against Ubuntu 22.04 / `glibc >= 2.35`). |
| Any desktop Linux x86-64 | AppImage | `chmod +x DeskMesh-*-x86_64.AppImage && ./DeskMesh-*-x86_64.AppImage` (pass `--cli` to run the bundled CLI). |
| Headless / Alpine / older Linux x86-64 | musl CLI tarball | Static `deskmesh-<tag>-x86_64-unknown-linux-musl.tar.gz` (no glibc dependency). `install.sh` picks it automatically on musl or glibc < 2.35, or when `DESKMESH_CLI_ONLY=1`. |
| Android / Android TV (ARM64, 13+) | APK | `DeskMesh-*-android-arm64-v8a.apk` — install via `adb install -r` or the in-app updater (v0.3.2+). |

**Permissions matter.** Read only still permits screen observation and file retrieval. Test mode also allows commands, uploads and UI input with some command filtering. Full control removes that filtering. Only pair computers you trust, and use an isolated test account or VM for changes. Check the OS permissions on the node before using screen or input tools.

<details>
<summary>View the native device and MCP setup screens</summary>

[![DeskMesh topology with four sample computers, per-device latency, CPU, memory and transfer rates](landing/media/topology.webp)](https://deskmesh.zhuwenq.cc/#product)

*The native DeskMesh app with sample devices. Topology measures each device's current connection to the controller. The graph excludes traffic from other apps.*

![DeskMesh showing a paired Windows test computer and its checked permissions](landing/media/devices.webp)

![DeskMesh MCP setup showing the stdio configuration and tool list](landing/media/mcp.webp)

</details>

## Set up with an agent

Copy this request into the coding assistant that can configure your local MCP client. The agent should stop for installation approval and let you handle pairing.

```text
Help me set up this computer as a DeskMesh controller.
Check for the desktop app and CLI first.
If either is missing, show me the matching installer from https://github.com/Leonezz/deskmesh/releases/latest and wait for my approval to install it.
Keep the controller running.
Add the absolute path of the deskmesh CLI with arguments ["mcp", "--transport", "stdio"] to this client's MCP configuration, preserving all other servers.
Let me start a Read only node on the test computer and enter the pairing code myself.
Never ask for the code.
After the client reloads, call only DeskMesh's list_nodes once.
Report the registered device names and IDs or explain what blocked setup.
Do not run remote commands, transfer files or capture screens.
```

### First check

```text
Call only DeskMesh's list_nodes once.
Show the name, ID and operating system of each paired computer.
If the list is empty, ask me to pair a device.
If the tool or controller is unavailable, explain what is missing.
Do not run remote commands, transfer files or capture screens.
```

`list_nodes` returns the controller's paired-device registry. For a live check, select **Check status** or open **Topology**. A missing metric appears as a dash. Update and restart both ends for CPU and memory readings. Sampling defaults to five seconds while Topology is open. Leaving the page clears its history.

### Try a Windows build

Use a trusted standalone app in an isolated Windows test account. Choose **Test mode** on that node for this step. A screenshot may include other windows and may reach your model provider. [Copy the test prompt on the website](https://deskmesh.zhuwenq.cc/#test).

```text
Help me check a standalone Windows app on a paired test PC.
Call only DeskMesh’s list_nodes first. Ask me to confirm the node ID, local .exe, a new destination path and the window I expect.
Show me the plan and wait for approval to upload, launch and take one screenshot.
After approval, use push_file with overwrite=false, process_start and screen_observe in image mode.
Report what you can verify and the process ID. Stop on any error or permission prompt. Do not click, change permissions or retry on another device.
```

<details>
<summary>Configure an MCP client manually</summary>

For clients that use `mcpServers`, this example assumes the CLI is on the client's PATH. Otherwise use its absolute path. The desktop app supplies it under **MCP setup** when installed alongside the CLI.

```json
{
  "mcpServers": {
    "deskmesh": {
      "command": "deskmesh",
      "args": [
        "mcp",
        "--transport",
        "stdio"
      ]
    }
  }
}
```

Keep the desktop controller or `deskmesh controller` running. The MCP subprocess connects to it over local IPC. For clients that need Streamable HTTP, run `deskmesh mcp --transport http --bind 127.0.0.1:48121` on the controller.

</details>

<details>
<summary>Use the CLI without the desktop app</summary>

The release scripts install both binaries. Review the [shell installer](packaging/install.sh) or [PowerShell installer](packaging/install.ps1) before running it.

```sh
# macOS or Linux
curl -fsSL https://github.com/Leonezz/deskmesh/releases/latest/download/install.sh | sh
```

```powershell
# Windows PowerShell
irm https://github.com/Leonezz/deskmesh/releases/latest/download/install.ps1 | iex
```

On each test machine, use a distinct node name and leave this process running.

```sh
deskmesh node --name win-qa --permission read-only
```

On the main workstation, run the controller in one terminal.

```sh
deskmesh controller
```

In another terminal on the controller, replace the example address and code with the values shown on the node.

```sh
deskmesh pair 192.0.2.11:48120 123456
deskmesh status
```

Use `deskmesh update --check` to look for updates. `deskmesh update --from-github` updates the CLI only. For the desktop app install the new release package. Offline CLI updates support `deskmesh update --from-file /path/to/deskmesh.new --sha256 <hex>`.

</details>

## How it works

The Rust controller discovers nearby devices with mDNS, pairs with a one-time code and communicates with trusted nodes over QUIC and mutual TLS. The GPUI desktop app and the MCP server share the same controller. The headless core runs without a GPU. Screen and UI automation require a suitable desktop session and platform permissions.

| MCP tools | Purpose |
| --- | --- |
| `list_nodes` | List paired devices |
| `push_file`, `pull_file` | Exchange builds and test artifacts |
| `exec_command`, `process_start`, `process_list`, `process_poll`, `process_kill` | Run a command or manage a process |
| `screen_observe`, `ui_action` | Inspect the screen or interact with an app |
| `android_device` | Inspect Android status/apps/diagnostics, launch/stop/restart any package, or install an APK |
| `rollback_snapshot` | Restore a previously configured test VM snapshot |

See [MCP tool definitions](crates/mcp-server/src/lib.rs), [architecture](docs/ARCHITECTURE.md), [protocol](docs/PROTOCOL.md), [packaging and VM setup](docs/PACKAGING.md) and the [roadmap](docs/ROADMAP.md).

## Build from source

The workspace contains the [CLI](apps/cli), [desktop app](apps/desktop) and [shared crates](crates). Install the project's [Rust toolchain](rust-toolchain.toml). Building the desktop app on Debian or Ubuntu also requires the following packages.

```sh
sudo apt-get install -y \
  libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libx11-dev \
  libwayland-dev libvulkan-dev libfontconfig1-dev libasound2-dev pkg-config
```

```sh
cargo build --locked -p deskmesh -p deskmesh-desktop
cargo test --locked --workspace
cargo run -p deskmesh-desktop
```

For a headless build run `cargo build --locked -p deskmesh` and `cargo test --locked --workspace --exclude deskmesh-desktop`.

### Android global dev/test node

Build the [Android node](apps/android) and controller from the same checkout. The APK targets ARM64 devices with Android 13 or later (whole-display capture works on Android 13+). Use JDK 17, Gradle 8.14.3 and the Android SDK command-line tools with `ANDROID_HOME` set.

```sh
rustup target add aarch64-linux-android
sdkmanager 'platforms;android-36' 'build-tools;36.0.0' 'ndk;28.2.13676358'
gradle -p apps/android assembleDebug testDebugUnitTest lintDebug
cargo build --locked -p deskmesh
adb install -r apps/android/build/outputs/apk/debug/DeskMesh-debug.apk
```

1. Open DeskMesh on the Android device, enable its accessibility service and return to the app. Choose **Mode · Global control** (or **View only**).
2. Choose **Start session**. Run `target/debug/deskmesh controller` on the computer. In a second terminal, use `target/debug/deskmesh pair <address:port> <code>` with the values shown on the device. Subsequent sessions remember the computer. **Forget computers** removes trust while the session is stopped.
3. Connect the agent through `target/debug/deskmesh mcp`:
   - `android_device` supports `status` (returns `global_control`, `staging_dir`, `active_package`, `shizuku`), `list_apps`, `launch_app`, `stop_app`, `restart_app`, `install_apk`, and `diagnostics`.
   - `screen_observe` captures the whole display (`Display.DEFAULT_DISPLAY`) and multi-window UI tree across apps, Settings, Launchers, and system dialogs.
   - `ui_action` supports element clicks (with coordinate tap fallback), global coordinates/drags, `type_text`, and sequential global keys (`up`, `down`, `left`, `right`, `center`/`enter`/`ok`, `back`, `home`, `recents`, `notifications`, `quick_settings`, `power_dialog`, `lock_screen`, `all_apps`).
   - `push_file` and `pull_file` transfer APKs, builds, and logs (relative paths resolve under `staging_dir`).
   - `exec_command` runs shell commands via Shizuku ADB shell (`UID 2000`) when connected, or falls back to the app shell (`/system/bin/sh`).
4. Choose **Stop session** to disconnect. Enable **Keep running** to stay online across standby, reboots, and updates.

View only mode allows screen observation, `list_apps`, `diagnostics`, and `pull_file`, while blocking input, `push_file`, `exec_command`, app lifecycle actions, and APK installs. Optional [Shizuku](https://shizuku.rikka.app/guide/setup/) in ADB mode enables silent APK installs (`pm install -r -t -d -S`), `stop_app`/`restart_app`, audio diagnostics, and ADB shell privileges for `exec_command`. Start Shizuku and authorize DeskMesh locally before starting the session.

## License

[MIT](LICENSE)
