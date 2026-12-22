# DeskMesh 路线图

项目通过 GitHub Milestones 与 Issues 分 5 个阶段推进，**M0–M4 已全部完成并落地核心实现与测试**。

---

## M0：Bootstrap & Architecture ✅
- [x] 创建公开仓库 `Leonezz/deskmesh` 与 MIT License
- [x] 编写 `README.md`、`docs/ARCHITECTURE.md`、`docs/PROTOCOL.md`、`docs/ROADMAP.md`
- [x] 搭建 11 个成员的 Cargo Workspace（9 个核心库 + `apps/cli` + `apps/desktop`）
- [x] 实现 `deskmesh-desktop`（`gpui-kit 1.1.0` + `gpui-component 1.1.0`）深/浅双色主题交互壳
- [x] 配置 macOS / Linux / Windows 三平台 GitHub Actions CI

## M1：LAN Discovery & mTLS Pairing ✅（Issues #1–#4）
- [x] `core-discovery`：接入 `mdns-sd` 广播与监听 `_deskmesh._tcp.local.` + `ManualDiscovery` 回落
- [x] `core-crypto`：`rcgen` Ed25519 自签证书、原子 `FileTrustStore` 与 SPAKE2 6 位码指纹绑定握手
- [x] `core-transport`：单端口 `quinn` + `rustls`（`ring`）双 ALPN QUIC mTLS、心跳重连与本地 IPC
- [x] `node-daemon` / `controller` / `cli` / `desktop` 实时接线与配对 UI

## M2：File Streaming, Shell/PTY & MCP v1 ✅（Issues #5–#7）
- [x] QUIC `StreamKind::FileTransfer` 分块流式 `push_file` / `pull_file` 与 SHA-256 校验
- [x] `exec-engine`：`LocalExecEngine`（超时、头尾截断、后台进程 `start`/`poll`/`kill`、`portable-pty`、权限拦截）
- [x] `mcp-server`：基于官方 `rmcp 3.17.0` 通过本地 IPC 暴露 `stdio` / `streamable-http`

## M3：Cross-Platform GUI Engine & Kill Switch ✅（Issues #8–#10）
- [x] `gui-engine`：Windows UIA / Linux AT-SPI2 解析器、Wayland `restore_token` 持久化、macOS/Win/Linux 后端
- [x] Set-of-Mark 截图压缩与编号框叠加渲染（`overlay.rs`）
- [x] 剪贴板安全文本输入（防中文输入法乱码）与 `GuardedGuiEngine` 急停保护
- [x] `deskmesh-desktop` Node 视图接入实时平台环境自检

## M4：Production Hardening & Packaging ✅（Issues #11–#12）
- [x] Windows 双进程拆分 IPC 桥接（`DelegatedGuiEngine` + `run_desktop_worker` + `deskmesh worker`）
- [x] VM 快照回滚适配器（Parallels / Hyper-V / Proxmox）与 `rollback_snapshot` MCP 工具
- [x] Controller 追加式审计日志（`audit_log.jsonl`）与 Markdown 回放报告导出（`deskmesh audit export`）
- [x] 三平台 Release 打包 Workflow（`.github/workflows/release.yml`）与 [docs/PACKAGING.md](PACKAGING.md)
