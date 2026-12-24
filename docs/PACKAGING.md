# DeskMesh Packaging, Hardening & Deployment Guide

本文档覆盖 DeskMesh 在 macOS、Windows 与 Linux 上的分发打包、代码签名、虚拟显示器配置、Windows 双进程拆分以及 VM 快照回滚配置。

---

## 1. 跨平台 Release 打包

推送形如 `v0.1.1` 的 Git Tag 后，`.github/workflows/release.yml` 会自动构建并发布原生安装包、OTA 压缩包、一键安装脚本与 `SHA256SUMS.txt`：
- **macOS (`aarch64-apple-darwin`)**：`DeskMesh-<tag>-aarch64-apple-darwin.dmg`（内含 `DeskMesh.app` 与内置 `deskmesh` CLI，配置 Secrets 后自动 Developer ID 签名 + Apple 公证 + Staple）、`deskmesh-<tag>-aarch64-apple-darwin.tar.gz`
- **Linux (`x86_64-unknown-linux-gnu` 在 `ubuntu:22.04` 容器中构建，`glibc >= 2.35`；另附全静态 `x86_64-unknown-linux-musl` CLI)**：
  - `deskmesh_<version>_amd64.deb`（含 `/usr/bin/*`、`.desktop` 菜单项、图标、`systemd --user` 服务模板与完整运行时依赖声明）
  - `deskmesh-<rpm_version>-1.x86_64.rpm`（Fedora / RHEL / Rocky / openSUSE，`Requires` 使用标准 ELF soname）
  - `DeskMesh-<tag>-x86_64.AppImage`（跨发行版便携桌面包，通过 `--cli` 调用内置 CLI）
  - `deskmesh-<tag>-x86_64-unknown-linux-gnu.tar.gz`（完整桌面 + CLI OTA 包）
  - `deskmesh-<tag>-x86_64-unknown-linux-musl.tar.gz`（全静态零 glibc 依赖 CLI 包；无头服务器 / Alpine / 老系统可用 `DESKMESH_CLI_ONLY=1` 或由 `install.sh` 自动回退）
- **Windows (`x86_64-pc-windows-msvc`)**：`DeskMesh-<tag>-x86_64-pc-windows-msvc.msi`（WiX 安装包，写入系统 `PATH` 并创建开始菜单快捷方式）、`deskmesh-<tag>-x86_64-pc-windows-msvc.zip`
- **一键脚本与校验**：`install.sh`、`install.ps1`、`SHA256SUMS.txt`

### 一键安装
```bash
# macOS / Linux
curl -fsSL https://github.com/Leonezz/deskmesh/releases/latest/download/install.sh | sh
```
```powershell
# Windows (PowerShell)
irm https://github.com/Leonezz/deskmesh/releases/latest/download/install.ps1 | iex
```

### GitHub Actions macOS 签名与公证 Secrets
在仓库 Secrets 中配置以下 5 项后，CI 会自动完成 Developer ID 签名、Apple 公证与 Staple：
- `APPLE_CERTIFICATE_P12_BASE64`
- `APPLE_CERTIFICATE_PASSWORD`
- `APPLE_API_KEY_ID`
- `APPLE_API_ISSUER_ID`
- `APPLE_API_KEY_P8_BASE64`

---

## 2. 代码签名与公证（分发必做）

由于 DeskMesh 具备网络监听、文件传输、命令执行与桌面自动化能力，未签名的二进制在 Windows Defender 与 macOS Gatekeeper 下会被拦截。

### macOS（Developer ID + Notarization）
```bash
codesign --force --options runtime --sign "Developer ID Application: <NAME>" deskmesh deskmesh-desktop
xcrun notarytool submit deskmesh.zip --apple-id <EMAIL> --team-id <TEAM_ID> --password <APP_PASSWORD> --wait
xcrun stapler staple DeskMesh.app
```

### Windows（Authenticode）
使用 EV/OV 代码签名证书通过 `signtool` 签名：
```powershell
signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 deskmesh.exe deskmesh-desktop.exe
```

---

## 3. Windows 双进程架构（解决 Session 0 与 UAC）

在 Windows 测试机上建议拆分为两个进程：
1. **特权服务（Session 0 / SYSTEM）**：运行 `deskmesh node --name win-test`，负责 QUIC 连接、文件流与静默安装。
2. **桌面 Worker（活跃用户桌面 Session）**：通过计划任务在用户登录时自动启动：
   ```powershell
   deskmesh worker --ipc \\.\pipe\deskmesh-worker
   ```
两者通过 ACL 受保护的 Named Pipe 通信，避免 Session 0 黑屏与 UAC 隔离。

---

## 4. 无头 / 虚拟显示器配置

- **Linux**：登录界面切换至 **X11 (Xorg)** 会话；无显示器时启动 `Xvfb :99 -screen 0 1920x1080x24` 并设置 `DISPLAY=:99`。若使用 Wayland，请持久化 `~/.deskmesh/wayland_portal_token`。
- **Windows**：插入 HDMI 显卡欺骗器（Dummy Plug）或安装开源 Virtual Display Driver，并关闭自动息屏与锁屏。

---

## 5. VM 快照回滚配置

DeskMesh 内置 `rollback_snapshot` MCP 工具，支持 3 种 Hypervisor CLI 适配器：

| Provider | 依赖命令 | 示例参数 |
| :--- | :--- | :--- |
| `parallels` | `prlctl` | `target="win11-arm"`, `snapshot="<snapshot-id>"` |
| `hyperv` | `powershell Restore-VMSnapshot` | `target="win-test"`, `snapshot="clean"` |
| `proxmox` | `qm` | `target="102"`, `snapshot="baseline"` |

> 约束：`ReadOnly` 权限档位或 `KillSwitch` 急停激活时，所有快照回滚请求会被 Node 侧强制拒绝。

---

## 6. 审计日志导出

Controller 默认将关键调用追加写入 `~/.deskmesh/controller/audit_log.jsonl`，随时导出 Markdown 回放报告：
```bash
deskmesh audit export --output report.md
```

---

## 7. OTA 自更新（GitHub Releases 与局域网推送）

`deskmesh` 内置 `update` 子命令，支持两种零停机原子替换更新方式：

1. **GitHub Releases 在线检查与更新**：
   ```bash
   deskmesh update --check
   deskmesh update --from-github --repo Leonezz/deskmesh --restart-service
   ```
2. **局域网 Controller 推送更新（无需目标机访问外网）**：
   先通过 MCP `push_file` 把新编译的二进制推到目标机，再执行 SHA-256 校验与原子替换：
   ```bash
   deskmesh update --from-file /tmp/deskmesh.new --sha256 <hex> --restart-service
   ```
   替换前会自动保留 `<binary>.bak` 备份；在 Linux 上加上 `--restart-service` 会自动执行 `systemctl --user restart deskmesh-node.service`。
