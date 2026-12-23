# DeskMesh 架构设计文档

本文档定义 DeskMesh 的整体架构、模块职责、安全模型以及跨平台桌面工程策略。

## 1. 核心设计原则

### 1.1 GPUI 桌面端与无头核心彻底解耦
虽然 DeskMesh 使用 **Rust + GPUI 0.3.0** 构建原生跨平台桌面界面，但**守护进程（Node Daemon / Controller）、网络传输层、执行引擎以及 MCP Server 均不依赖 GPUI**。原因如下：

1. **无头 Linux 测试机 / 无 GPU 驱动的虚拟机**可以直接运行 `deskmesh node`，无需 X11/Wayland/Vulkan。
2. **Windows Session 0 隔离与 UAC 安全桌面**：后台高权限服务无法直接访问交互桌面，必须拆分为无头 Service 与用户态 Desktop Worker。
3. **MCP `stdio` 子进程生命周期**：Claude Code / Cursor 等客户端通过 `stdio` 拉起 MCP 进程时，不应每次连接都弹出新的 GUI 窗口；轻量的 `mcp-server` 通过本地 IPC（Unix Domain Socket / Windows Named Pipe）连接到常驻本机 Controller，与 GPUI 共享同一份设备连接池。

### 1.2 单一聚合 MCP 入口
主控机只向 AI Agent 暴露 **1 个 MCP Server**（支持 `stdio` 与 `streamable-http`），内部通过 `NodeRegistry` 聚合局域网内所有已配对节点。新增测试机配对完成后，Agent 通过 `list_nodes` 自动感知，无需修改 Agent 的 MCP 配置。

### 1.3 控制面与数据面分离
- **控制面**：低延迟、结构化 RPC（心跳、命令执行、截屏元数据、UI 树查询、键鼠操作）。
- **数据面**：专用 QUIC Stream 分块流式传输大文件（安装包、构建产物、日志压缩包），带 SHA-256 校验，**大文件字节流绝不经过 LLM 上下文**。

---

## 2. Workspace 模块依赖图

```text
apps/desktop (deskmesh-desktop) ──┬──▶ deskmesh-controller ──┐
                                  ├──▶ deskmesh-node       ──┼──▶ deskmesh-mcp
                                  └──▶ deskmesh-protocol   ◀─┘
apps/cli (deskmesh)             ──┬──▶ deskmesh-controller
                                  ├──▶ deskmesh-node
                                  └──▶ deskmesh-mcp

deskmesh-controller ──▶ deskmesh-discovery, deskmesh-transport, deskmesh-crypto, deskmesh-protocol
deskmesh-node       ──▶ deskmesh-discovery, deskmesh-transport, deskmesh-crypto, deskmesh-exec, deskmesh-gui, deskmesh-protocol
deskmesh-mcp        ──▶ deskmesh-protocol
deskmesh-transport  ──▶ deskmesh-crypto, deskmesh-protocol
deskmesh-discovery  ──▶ deskmesh-protocol
deskmesh-exec       ──▶ deskmesh-protocol
deskmesh-gui        ──▶ deskmesh-protocol
deskmesh-crypto     ──▶ deskmesh-protocol
```

| Crate | Package Name | 职责 | 后续计划引入的关键依赖 |
| :--- | :--- | :--- | :--- |
| `crates/core-protocol` | `deskmesh-protocol` | 共享领域模型、`DeskMeshPaths`、原子写工具、RPC/IPC 协议帧（含 `NodeIpcRequest` / `PullStreamStart`）、`McpToolSpec` | `serde`, `thiserror`, `directories`, `tempfile` |
| `crates/core-crypto` | `deskmesh-crypto` | 节点身份、证书指纹、SPAKE2 6 位码配对状态机（`PairingFrame` + `subtle` 常量时间校验）、`&self` mTLS `TrustStore` | `spake2`, `rcgen`, `rustls-pki-types`, `subtle`, `parking_lot` |
| `crates/core-discovery` | `deskmesh-discovery` | mDNS / DNS-SD 服务广播与发现（`_deskmesh._tcp.local.`）+ 手动 IP / Tailscale 回落 | `mdns-sd`, `parking_lot` |
| `crates/core-transport` | `deskmesh-transport` | 纯传输层 QUIC + mTLS 复用 `QuicClient`、并发多路复用流（`Semaphore` 限流）、单遍流式哈希、泛型帧编解码与可取消本地 IPC（`0o600`） | `quinn`, `rustls`, `sha2`, `async-trait`, `tokio-util`, `tempfile` |
| `crates/exec-engine` | `deskmesh-exec` | 异步跨平台 Shell / PTY 执行（`tokio::process`）、UTF-8 归一化、头尾截断、有界环形日志缓冲与进程回收 | `portable-pty`, `async-trait`, `parking_lot`, `tokio` |
| `crates/gui-engine` | `deskmesh-gui` | 屏幕捕获（macOS/Win `xcap`，Linux 纯 Rust `ashpd` Wayland Portal / 可选 `linux-xcap`）、`enigo` 输入注入、`arboard` 剪贴板、Set-of-Mark 标注、macOS 真实权限自检 | `arboard`, `xcap`, `enigo`, `ashpd`, `image`, `url` |
| `crates/node-daemon` | `deskmesh-node` | 被控端运行时、统一 `NodePolicyState` 单一权限真相源、本地 `node.sock` IPC、`KillSwitch` 急停、安全 Hyper-V 快照适配 | `tokio`, `tokio-util`, `async-trait`, `parking_lot`, `tracing` |
| `crates/controller` | `deskmesh-controller` | 主控端运行时、`NodeRegistry`、复用 `QuicClient`、统一审计中间件（`audit_log.jsonl` + RFC 3339 回放报告）、本地 IPC 服务 | `tokio`, `tokio-util`, `time`, `parking_lot`, `tracing` |
| `crates/mcp-server` | `deskmesh-mcp` | 聚合 MCP 工具路由（基于 `rmcp` 宏 + `schemars` 自动生成 Schema）与 `stdio` / `streamable-http` 适配层 | `rmcp` (`macros`), `schemars`, `tokio-util` |
| `apps/cli` | `deskmesh` | 统一无头命令行入口（`node` / `controller` / `mcp` / `pair` / `status` / `worker` / `audit` / 纯 Rust `update`） | `clap`, `reqwest` (`rustls-tls`), `flate2`, `tar`, `zip`, `self-replace` |
| `apps/desktop` | `deskmesh-desktop` | 模块化 GPUI 薄客户端主控台与被控面板（IPC-first，未运行外部 Controller 时内嵌共享同一 IPC 端口） | `gpui-kit` 1.1.0, `gpui_platform` 0.3.0, `tokio-util` |

> **注（M0 原则）**：骨架阶段仅引入轻量基础依赖，避免在尚未接线的阶段引入重型原生编译依赖，确保 macOS / Linux / Windows 三端 CI 编译快且零警告。`mdns-sd`、`quinn`、`spake2`、`rcgen`、`portable-pty`、`rmcp` 等按里程碑 M1–M3 逐批接入。

---

## 3. 安全与可控性设计

1. **零信任局域网发现**：mDNS TXT 记录只广播 `id`、`name`、`os`、`arch`、`fp`（短指纹）、`ver`，不暴露用户名、路径或系统敏感信息。
2. **首次配对认证（SPAKE2）**：被控端生成 6 位一次性数字配对码（默认 3 分钟过期）。主控端输入配对码完成 SPAKE2 密钥交换后，双方交换并持久化对方长期 Ed25519 公钥 / mTLS 证书指纹到 `trusted_peers.json`。
3. **传输加密（mTLS over QUIC）**：配对完成后仅允许受信任证书建立 QUIC 连接；局域网内未配对设备无法完成 TLS 握手。
4. **三级权限档位（Node 侧本地强制执行）**：
   - 权限仅允许通过 Node 本地 IPC（`NodeIpcRequest::SetPermission`）或本地 UI 修改，**不向远端 QUIC RPC 暴露提权接口**，并由 `NodePolicyState` 作为单一真相源统一管控命令、GUI、快照与文件传输。
   - `ReadOnly`：仅允许 `list_nodes`、`screen_observe`、`pull_file`（白名单日志目录）。
   - `TestMode`：允许文件推送至工作目录、非破坏性命令、进程管理与 UI 操作（阻止危险系统路径与提权修改）。
   - `FullControl`：完整执行能力（用于专用隔离测试机）。
5. **物理急停（Kill Switch）**：Node 侧内置原子布尔开关 `KillSwitch`（由 `Arc<AtomicBool>` 实现），同时暴露给 GPUI UI、全局快捷键及真实物理鼠标移动检测。触发后立即中止新指令并挂起当前 UI 动作循环。
6. **审计日志**：所有 MCP 调用、命令文本、退出码、文件传输校验和及截屏引用均按时间线记录。

---

## 4. 平台专有工程策略

### 4.1 Windows：双进程分离架构（解决 Session 0 与 UAC）
- **问题**：Windows Service 运行在 Session 0，虽然拥有高权限可静默安装软件，但无法看到用户桌面或调用 UIA/DXGI；普通用户托盘进程可以看到桌面，但遇到 UAC Secure Desktop 提权弹窗会瞬间失明失控。
- **方案（M4 落地）**：
  - **Node Service (`SYSTEM`)**：负责自启、QUIC 服务、特权命令与按需拉起 Worker。
  - **Desktop Worker（活跃用户 Session）**：运行在 `explorer.exe` 所在会话，专门负责 DXGI Desktop Duplication 截屏、`IUIAutomation` 控件树读取与 `SendInput` 输入。
  - 两者通过带 ACL 校验的 **Named Pipe** 通信。

### 4.2 Linux：X11 优先 + Wayland Portal 持久化 + 虚拟屏
- **X11 会话**：作为一等公民支持（`XShm` 截屏 + `XTest` 输入 + `AT-SPI2` D-Bus 无障碍树）。
- **Wayland 会话**：通过 `xdg-desktop-portal`（ScreenCast + RemoteDesktop）接入，并持久化保存 `restore_token` 避免每次重启弹窗授权。
- **无头环境**：无物理显示器时支持配置虚拟显示器 / Xvfb 会话，防止显卡停帧导致截屏全黑。

### 4.3 高 DPI、多屏坐标与输入法陷阱
- **坐标归一化**：`gui-engine` 对外统一使用 `[0.0, 1.0]` 归一化坐标（`NormalizedRect`），由各平台后端在声明 `Per-Monitor V2 DPI Awareness` 后换算为真实物理/逻辑像素。
- **文本输入防乱码**：避免逐键模拟敲入字符串（易被中文输入法吞字进候选框），优先使用 UI 无障碍树 `ValuePattern`，其次采用 **备份剪贴板 → 写入 UTF-8 文本 → 触发 Paste 快捷键 → 恢复剪贴板**。
- **UI 树盲区降级**：当目标窗口为自绘界面（游戏、Flutter 等）导致可交互控件极少时，自动降级为压缩截图 + 坐标/视觉模式。

### 4.4 GPUI 桌面端与组件库
- `apps/desktop` 基于 **`gpui-kit = "1.1.0"`**（统一打包 `gpui = "0.3.0"`、`gpui-base = "1.1.0"`、`gpui-component = "1.1.0"` 与 `gpui-kit-assets = "1.1.0"` 内置图标与主题）构建。
- 通过 `gpui_kit::open_window` 自动挂载 `Root` 容器以支持弹出层、提示框和主题上下文传播，使用 `ActiveTheme` 令牌支持深/浅色实时切换。
- 平台特征按目标条件统一到 `gpui_platform = "0.3.0"`：macOS 启用 `font-kit` 与 `runtime_shaders`，Linux 启用 `x11` 与 `wayland`，Windows 使用默认 Win32 + DirectWrite 后端。
