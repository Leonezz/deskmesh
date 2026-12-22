# DeskMesh 路线图

项目通过 GitHub Milestones 与 Issues 分 5 个阶段逐步推进：

---

## M0：Bootstrap & Architecture（已完成初始化）
目标：建立开源仓库、清晰架构文档、可编译测试的 Cargo Workspace 骨架与 GPUI 桌面壳。

- [x] 创建公开仓库 `Leonezz/deskmesh` 与 MIT License
- [x] 编写 `README.md`、`docs/ARCHITECTURE.md`、`docs/PROTOCOL.md`、`docs/ROADMAP.md`
- [x] 搭建 11 个成员的 Cargo Workspace（9 个核心库 + `apps/cli` + `apps/desktop`）
- [x] 实现核心协议类型、基础单元测试与 `deskmesh` CLI 入口
- [x] 实现 `deskmesh-desktop`（`gpui-kit 1.1.0` + `gpui-component 1.1.0`）深/浅双色主题双模式交互壳（Controller / Node + Kill Switch）
- [x] 配置 macOS / Linux / Windows 三平台 GitHub Actions CI

---

## M1：LAN Discovery & mTLS Pairing
目标：两台局域网电脑启动后自动相互发现，通过 6 位配对码建立长期加密信任连接。

- [ ] 实现 `core-discovery`：接入 `mdns-sd` 广播与监听 `_deskmesh._tcp.local.`，支持手动 IP 回落
- [ ] 实现 `core-crypto`：SPAKE2 6 位码握手、Ed25519 身份生成与 `trusted_peers.json` 持久化
- [ ] 实现 `core-transport`：基于 `quinn` + `rustls` 的 QUIC mTLS 连接、心跳保活与自动重连
- [ ] 在 `apps/desktop` 中接入实时局域网发现列表与配对码弹窗流程

**验收标准**：Mac 与 Linux/Windows 在同一局域网下零手动 IP 完成发现与配对，断开重连自动恢复。

---

## M2：File Streaming, Shell/PTY & MCP v1
目标：打通最有价值的无头跨平台测试闭环。

- [ ] 基于 QUIC `StreamKind::FileTransfer` 实现大文件分块流式 `push_file` / `pull_file` 与 SHA-256 校验
- [ ] 实现 `exec-engine`：基于 `portable-pty`（ConPTY / Unix PTY）执行命令、UTF-8 归一化、超长输出截断与后台进程池
- [ ] 实现 `mcp-server`：基于官方 `rmcp` 通过本地 IPC 连接 `controller`，提供 `stdio` 与 `streamable-http` 模式
- [ ] 完成权限档位校验（`ReadOnly` / `TestMode` / `FullControl`）

**验收标准**：在 Mac 上通过 Claude Code / Cursor 调用单个 `deskmesh` MCP，向 Windows/Linux 传输安装包、静默安装、跑命令并拉回日志。

---

## M3：Cross-Platform GUI Engine & Kill Switch
目标：补齐图形界面观测、点击、安全文本输入与物理急停保护。

- [ ] Windows 后端：DXGI Desktop Duplication 截屏 + `IUIAutomation` 控件树 + `SendInput`
- [ ] Linux 后端：X11（`XShm`/`XTest` + `AT-SPI2`）及 Wayland Portal（`restore_token` 持久化）
- [ ] 剪贴板安全文本输入（规避中文输入法吞字乱码）与 Set-of-Mark 控件编号标注
- [ ] 物理急停（全局快捷键 + 真实鼠标移动检测 + 被控端悬浮状态条）

**验收标准**：Agent 可自动打开被测桌面应用、识别按钮并完成点击与表单输入，测试人员动鼠标即立刻夺回控制权。

---

## M4：Production Hardening & Packaging
目标：攻克系统权限边界，做到真正可分发、可回归。

- [ ] Windows 双进程架构（高权限 Service + 用户桌面 Worker），彻底解决 Session 0 与 UAC 弹窗隔离
- [ ] 可选虚拟显示器隔离支持（Linux Xvfb / Windows Virtual Display Driver）
- [ ] 审计回放报告导出与 VM 快照回滚插件接口（Parallels / Hyper-V / Proxmox）
- [ ] 三平台打包脚本、发布流程与代码签名指南
