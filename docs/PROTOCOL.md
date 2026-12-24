# DeskMesh 协议与 MCP 契约规范

本文档定义 DeskMesh 的发现、配对、传输帧、本地 IPC 以及统一 MCP 工具接口契约。

## 1. mDNS 局域网服务发现

- **Service Type**：`_deskmesh._tcp.local.`
- **默认端口**：待定（动态分配或默认 `48120/udp` QUIC）
- **TXT 记录字段**（精简且不泄露敏感信息）：

| Key | 示例值 | 说明 |
| :--- | :--- | :--- |
| `id` | `node-win-01` | 节点稳定 ID |
| `name` | `win-test` | 人类可读主机名 |
| `os` | `windows` / `linux` / `macos` / `android` | 操作系统类型 |
| `arch` | `x86_64` / `arm64` | CPU 架构 |
| `fp` | `a1b2c3d4e5f6` | Ed25519 公钥 SHA-256 短指纹（前 12 位 hex） |
| `ver` | `0.1.0` | 协议版本号 |

在公司 Wi-Fi 禁止 UDP 5353 组播（AP 隔离）时，允许通过 `IP:Port` 或 Tailscale 地址手动直连回落。

---

## 2. SPAKE2 6 位码配对与 mTLS 信任建立

```text
Controller                                      Node
    │                                            │
    │ 1. 用户触发配对 (输入屏幕上的 6 位数字码)       │  (生成 6 位 PairingCode, TTL=180s)
    │ ────────── PairInit (node_id, pub_A) ────▶ │
    │ ◀───────── PairChallenge (msg_B) ───────── │
    │ ────────── PairConfirm (mac_A, cert_A) ──▶ │  (验证 SPAKE2 共享密钥 + MAC)
    │ ◀───────── PairComplete (mac_B, cert_B) ── │
    │                                            │
    │  双方将对方长期指纹写入 trusted_peers.json    │
    ▼                                            ▼
    └─────── 后续直接建立 QUIC + mTLS 1.3 长连接 ───┘
```

- 配对码校验规则：必须为 6 位纯 ASCII 数字（`000000`–`999999`），错误尝试达到阈值（默认 5 次）立即作废当前配对码。
- `trusted_peers.json` 保存条目：
  - `node_id`: `String`
  - `display_name`: `String`
  - `fingerprint`: `String`（完整 SHA-256 hex）
  - `os`: `OsKind`
  - `arch`: `Arch`
  - `paired_at_unix_secs`: `u64`

---

## 3. QUIC 多路复用流规范

单条 QUIC 连接建立后，每条新打开的双向流以 **1 字节流类型前缀** 区分用途：

| 前缀字节 | 枚举值 | 用途 | 载荷格式 |
| :--- | :--- | :--- | :--- |
| `0x01` | `StreamKind::Control` | 心跳、RPC 指令、状态查询、UI 操作 | `u32_be length` + UTF-8 JSON（后续可切换 CBOR） |
| `0x02` | `StreamKind::FileTransfer` | 大文件/归档包推送与拉取 | `FileTransferHeader` 帧 + 原始字节分块 + SHA-256 尾部校验帧 |

### 3.1 `FileTransferHeader` JSON 示例
```json
{
  "transfer_id": "tx-0192f...",
  "direction": "push",
  "remote_path": "C:/Temp/app-installer.msi",
  "total_bytes": 124518400,
  "sha256_hex": "e3b0c442...",
  "overwrite": true
}
```
> 约束：二进制字节流直接由 Controller 与 Node 磁盘流式对接，**绝不序列化为 Base64 或文本塞进 LLM 上下文**。

---

## 4. 本地 IPC 协议

Controller / Node Daemon / Desktop Worker 与本机 GPUI 桌面端、CLI、MCP Server 之间通过本地 IPC 通信：
- **macOS**：`~/.deskmesh/{controller,node,worker}.sock`（Unix Socket 权限 `0o600`）
- **Linux**：优先 `$XDG_RUNTIME_DIR/deskmesh/{controller,node,worker}.sock`，回落 `~/.deskmesh/`（Unix Socket 权限 `0o600`）
- **Windows**：Named Pipe（`\\.\pipe\deskmesh-controller`、`\\.\pipe\deskmesh-node`、`\\.\pipe\deskmesh-worker`）
- 帧格式与控制面一致：`u32_be length` + UTF-8 JSON（复用 `deskmesh-transport::framing`）。
- 远程控制请求统一经由 `IpcRequest::ForwardControl { node, request }` 信封转发至 Node；权限变更仅开放于本地 `NodeIpcRequest::SetPermission`。
- 文件拉取（`Pull`）流响应以 `PullStreamStart::Ready(FileTransferHeader)` / `PullStreamStart::Error { message }` 开头，传输过程单遍流式计算 SHA-256 并在 `FileTransferTrailer` 中校验。

---

## 5. 统一 MCP 工具契约（12 个核心工具）

由 `crates/mcp-server` 基于官方 `rmcp` SDK 暴露，支持 `stdio` 与 `streamable-http` 两种传输模式。

| 工具名 | 作用 | 关键输入参数 | 主要返回内容 |
| :--- | :--- | :--- | :--- |
| `list_nodes` | 列出所有已配对/在线测试机 | 无 | `nodes[]`（`id`, `name`, `os`, `arch`, `status`, `permission`, `resolution`） |
| `push_file` | 从主控本地流式推送文件至目标机 | `node`, `local_path`, `remote_path`, `overwrite` | `bytes_transferred`, `sha256_hex`, `elapsed_ms` |
| `pull_file` | 从目标机流式拉取日志/产物至主控本地 | `node`, `remote_path`, `local_path`, `overwrite` | `bytes_transferred`, `sha256_hex`, `elapsed_ms` |
| `exec_command` | 同步执行命令（带超时与头尾截断） | `node`, `command`, `cwd?`, `timeout_secs?`, `env?`, `shell?` | `exit_code`, `stdout`, `stderr`, `truncated` |
| `process_start` | 后台启动长任务或 GUI 应用 | `node`, `command`, `cwd?`, `env?`, `shell?`, `detached?`, `args?` | `process_id`, `status`, `pid?`, `detached?` |
| `process_list` | 列出桌面节点托管的进程 | `node` | `processes[]` |
| `process_poll` | 增量读取后台进程输出与状态 | `node`, `process_id`, `since_offset?` | `status`, `output_chunk`, `next_offset`, `exit_code?` |
| `process_kill` | 终止后台进程 | `node`, `process_id`, `force?` | `terminated` |
| `screen_observe` | 截图并提取可交互 UI 树 | `node`, `mode` (`image` / `tree` / `tree_and_image`), `max_width?`, `image_content?` | `image_base64?`, `elements[]`（含 `id`, `role`, `label`, `rect` 和可选 `focused`, `selected`） |
| `android_device` | 查询电视会话、诊断设备、启动或重启获准的应用 | `node`, `action` (`status` / `diagnostics` / `launch_app` / `restart_app`), `package?` | `android_status`、`android_diagnostics` 或 `ack` |
| `ui_action` | 执行 UI 点击、安全文本输入、快捷键、拖拽 | `node`, `action`, `element_id?`, `x?`, `y?`, `text?`, `keys?` | `ok`, `fallback_used?`, `message?` |
| `rollback_snapshot` | 回滚测试虚拟机至干净快照 | `node`, `provider` (`parallels`/`hyperv`/`proxmox`), `target`, `snapshot` | `provider`, `target`, `snapshot`, `output` |

### Android TV 会话

电视端在本地开启会话，锁定应用列表与控制模式。先调用 `android_device(action="status")` 读取 `allowed_packages`、`active_package`、`read_only` 和 `shizuku`。启动和重启时需指定列表内的 `package`。重启应用及查询树莓派音频输出配置需要电视端另行连接 Shizuku。仅查看模式拒绝所有输入和应用控制。电视端拒绝文件、命令、进程和虚拟机工具。

`screen_observe` 仅查看所选应用的当前窗口。Android 13 支持元素树，Android 14 起支持窗口截图。传入 `image_content=true` 时，MCP 将 PNG 放进单独的图片内容块，JSON 中不再重复携带图片数据。用 `ui_action(action="hotkey")` 每次发送一个 `up`、`down`、`left`、`right`、`center`、`back` 或 `home` 键。操作后重新观察，再使用新的元素 ID。

### 典型测试闭环调用序列
1. `list_nodes()` → 确认 `win-test` / `linux-test` 在线
2. `push_file(node="win-test", local_path="./dist/app.msi", remote_path="C:/Temp/app.msi")`
3. `exec_command(node="win-test", command="msiexec /i C:\\Temp\\app.msi /qn")`
4. `process_start(node="win-test", command="C:\\Program Files\\App\\app.exe")`
5. `screen_observe(node="win-test", mode="tree_and_image")`
6. `ui_action(node="win-test", action="click", element_id=3)`
7. `pull_file(node="win-test", remote_path="C:/Users/test/AppData/Local/App/app.log", local_path="./tmp/app.log")`
