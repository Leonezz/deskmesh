use deskmesh_protocol::{
    AndroidOperation, ControlRequest, ControlResponse, IpcRequest, IpcResponse, McpToolSpec,
    ObserveMode, PROTOCOL_VERSION, ShellKind, UiAction,
};
use deskmesh_transport::ipc_call;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, InitializeResult, ServerCapabilities, Tool,
};
use rmcp::transport::io::stdio;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ServerHandler, ServiceExt, schemars, tool, tool_handler, tool_router};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Transport mode used to expose the unified DeskMesh MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum McpTransportMode {
    Stdio,
    StreamableHttp { bind_addr: SocketAddr },
}

/// Configuration for the DeskMesh MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub transport: McpTransportMode,
    pub controller_ipc: String,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            transport: McpTransportMode::Stdio,
            controller_ipc: deskmesh_transport::default_controller_ipc_path(),
        }
    }
}

/// Canonical list of unified MCP tools exposed by DeskMesh.
pub fn core_tool_specs() -> Vec<McpToolSpec> {
    vec![
        McpToolSpec {
            name: "list_nodes",
            description: "List paired and online DeskMesh nodes with OS, architecture, status, and permission tier.",
            read_only: true,
        },
        McpToolSpec {
            name: "push_file",
            description: "Stream a local file or archive directly to a target node over QUIC with SHA-256 verification.",
            read_only: false,
        },
        McpToolSpec {
            name: "pull_file",
            description: "Stream a log, artifact, or file from a target node back to local disk over QUIC.",
            read_only: true,
        },
        McpToolSpec {
            name: "exec_command",
            description: "Execute a synchronous shell command with timeout, UTF-8 normalization, and output truncation.",
            read_only: false,
        },
        McpToolSpec {
            name: "process_start",
            description: "Start a long-running task or GUI application in the background and return its process ID and OS PID.",
            read_only: false,
        },
        McpToolSpec {
            name: "process_list",
            description: "List managed background processes tracked by a target node.",
            read_only: true,
        },
        McpToolSpec {
            name: "process_poll",
            description: "Incrementally read stdout/stderr output and lifecycle status for a managed background process.",
            read_only: true,
        },
        McpToolSpec {
            name: "process_kill",
            description: "Terminate a managed background process on a target node.",
            read_only: false,
        },
        McpToolSpec {
            name: "screen_observe",
            description: "Capture a compressed screenshot and/or accessibility UI element tree with Set-of-Mark IDs.",
            read_only: true,
        },
        McpToolSpec {
            name: "ui_action",
            description: "Perform clicks, clipboard-safe text input, hotkeys, or drags using element IDs or normalized coordinates.",
            read_only: false,
        },
        McpToolSpec {
            name: "android_device",
            description: "Inspect Android status/apps/diagnostics, launch/stop/restart any package, or install an APK.",
            read_only: false,
        },
        McpToolSpec {
            name: "rollback_snapshot",
            description: "Roll back a test VM node to a clean snapshot via Parallels, Hyper-V, or Proxmox.",
            read_only: false,
        },
    ]
}

#[derive(Debug, Clone, Copy, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObserveModeArg {
    Image,
    Tree,
    #[default]
    TreeAndImage,
}

impl From<ObserveModeArg> for ObserveMode {
    fn from(value: ObserveModeArg) -> Self {
        match value {
            ObserveModeArg::Image => Self::Image,
            ObserveModeArg::Tree => Self::Tree,
            ObserveModeArg::TreeAndImage => Self::TreeAndImage,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PushFileArgs {
    /// Target node ID or display name.
    pub node: String,
    /// Local file path on the Controller machine.
    pub local_path: String,
    /// Destination path on the target node.
    pub remote_path: String,
    /// Whether to overwrite an existing destination file.
    #[serde(default = "default_true")]
    pub overwrite: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PullFileArgs {
    /// Target node ID or display name.
    pub node: String,
    /// Source file path on the target node.
    pub remote_path: String,
    /// Local destination path on the Controller machine.
    pub local_path: String,
    /// Whether to overwrite an existing local destination file.
    #[serde(default = "default_true")]
    pub overwrite: bool,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShellKindArg {
    #[default]
    Auto,
    Pwsh,
    Powershell,
    Cmd,
    Sh,
    Bash,
    Direct,
}

impl From<ShellKindArg> for ShellKind {
    fn from(value: ShellKindArg) -> Self {
        match value {
            ShellKindArg::Auto => Self::Auto,
            ShellKindArg::Pwsh => Self::Pwsh,
            ShellKindArg::Powershell => Self::Powershell,
            ShellKindArg::Cmd => Self::Cmd,
            ShellKindArg::Sh => Self::Sh,
            ShellKindArg::Bash => Self::Bash,
            ShellKindArg::Direct => Self::Direct,
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExecCommandArgs {
    /// Target node ID or display name.
    pub node: String,
    /// Shell command or executable path to execute.
    pub command: String,
    /// Optional working directory on the target node.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Optional timeout in seconds.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// Optional environment variables.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Optional shell interpreter (`auto`, `pwsh`, `powershell`, `cmd`, `sh`, `bash`, or `direct`).
    #[serde(default)]
    pub shell: Option<ShellKindArg>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProcessStartArgs {
    /// Target node ID or display name.
    pub node: String,
    /// Shell command or executable path to launch in the background.
    pub command: String,
    /// Optional working directory on the target node.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Optional environment variables.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Optional shell interpreter (`auto`, `pwsh`, `powershell`, `cmd`, `sh`, `bash`, or `direct`).
    #[serde(default)]
    pub shell: Option<ShellKindArg>,
    /// Detach the process so it survives DeskMesh restarts (stdout/stderr discarded).
    #[serde(default)]
    pub detached: bool,
    /// Optional arguments passed directly to `command` without invoking a shell.
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProcessListArgs {
    /// Target node ID or display name.
    pub node: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProcessPollArgs {
    /// Target node ID or display name.
    pub node: String,
    /// Managed background process ID returned by `process_start`.
    pub process_id: String,
    /// Byte offset from which to read incremental output.
    #[serde(default)]
    pub since_offset: usize,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProcessKillArgs {
    /// Target node ID or display name.
    pub node: String,
    /// Managed background process ID returned by `process_start`.
    pub process_id: String,
    /// Send a forceful kill signal when `true`, or graceful termination when `false`.
    #[serde(default = "default_true")]
    pub force: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ScreenObserveArgs {
    /// Target node ID or display name.
    pub node: String,
    /// Capture mode: `image`, `tree`, or `tree_and_image`.
    #[serde(default)]
    pub mode: ObserveModeArg,
    /// Optional maximum screenshot width in pixels.
    #[serde(default)]
    pub max_width: Option<u32>,
    /// Return the PNG as native MCP image content, with the UI tree in JSON.
    #[serde(default)]
    pub image_content: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UiActionArgs {
    /// Target node ID or display name.
    pub node: String,
    /// Action kind: `click`, `type_text`, `hotkey`, or `drag`.
    pub action: String,
    /// Optional Set-of-Mark element ID for `click`.
    #[serde(default)]
    pub element_id: Option<u32>,
    /// Optional normalized X coordinate `[0.0, 1.0]` for `click`.
    #[serde(default)]
    pub x: Option<f32>,
    /// Optional normalized Y coordinate `[0.0, 1.0]` for `click`.
    #[serde(default)]
    pub y: Option<f32>,
    /// UTF-8 text payload for `type_text`.
    #[serde(default)]
    pub text: Option<String>,
    /// Use clipboard-safe paste injection for `type_text`.
    #[serde(default = "default_true")]
    pub use_clipboard: bool,
    /// Key names for `hotkey`. On Android: up, down, left, right, center/enter/ok, back, home, recents, notifications, quick_settings, power_dialog, lock_screen, all_apps (1–16 sequential keys).
    #[serde(default)]
    pub keys: Vec<String>,
    /// Starting normalized X coordinate for `drag`.
    #[serde(default)]
    pub from_x: f32,
    /// Starting normalized Y coordinate for `drag`.
    #[serde(default)]
    pub from_y: f32,
    /// Target normalized X coordinate for `drag`.
    #[serde(default)]
    pub to_x: f32,
    /// Target normalized Y coordinate for `drag`.
    #[serde(default)]
    pub to_y: f32,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AndroidAction {
    Status,
    ListApps,
    LaunchApp,
    StopApp,
    RestartApp,
    InstallApk,
    Diagnostics,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AndroidDeviceArgs {
    /// Target Android node ID or display name.
    pub node: String,
    pub action: AndroidAction,
    /// Android package name (required for launch_app, stop_app, and restart_app).
    #[serde(default)]
    pub package: Option<String>,
    /// APK path on the Android node (relative to staging_dir or absolute), required for install_apk.
    #[serde(default)]
    pub path: Option<String>,
    /// Include system packages when action is list_apps.
    #[serde(default)]
    pub include_system: bool,
}

impl AndroidDeviceArgs {
    fn request(self) -> Result<IpcRequest, &'static str> {
        use AndroidAction::*;
        let operation = match (self.action, self.package, self.path) {
            (Status, None, None) => AndroidOperation::Status,
            (Diagnostics, None, None) => AndroidOperation::Diagnostics,
            (ListApps, None, None) => AndroidOperation::ListApps {
                include_system: self.include_system,
            },
            (Status | Diagnostics | ListApps, _, _) => {
                return Err("This action takes no package or path");
            }
            (InstallApk, None, Some(path)) if !path.trim().is_empty() => {
                AndroidOperation::InstallApk {
                    path: path.trim().to_string(),
                }
            }
            (InstallApk, _, _) => {
                return Err("Supply a non-empty APK path and no package for install_apk");
            }
            (action, Some(package), None)
                if !package.is_empty()
                    && package.len() <= 255
                    && package.split('.').all(|part| {
                        let mut bytes = part.bytes();
                        bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
                            && bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    }) =>
            {
                match action {
                    LaunchApp => AndroidOperation::LaunchApp { package },
                    StopApp => AndroidOperation::StopApp { package },
                    RestartApp => AndroidOperation::RestartApp { package },
                    _ => unreachable!(),
                }
            }
            _ => return Err("Supply a valid Android package name and no path"),
        };
        Ok(IpcRequest::ForwardControl {
            node: self.node,
            request: ControlRequest::Android { operation },
        })
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RollbackSnapshotArgs {
    /// Target node ID or display name.
    pub node: String,
    /// Hypervisor provider (`parallels`, `hyperv`, or `proxmox`).
    pub provider: String,
    /// VM name or numeric ID.
    pub target: String,
    /// Snapshot name or ID to restore.
    pub snapshot: String,
}

/// Trait abstracting how `DeskMeshMcpServer` dispatches tool calls to the Controller.
pub trait McpBackend: Send + Sync + 'static {
    fn execute<'a>(
        &'a self,
        request: IpcRequest,
    ) -> Pin<Box<dyn Future<Output = IpcResponse> + Send + 'a>>;
}

/// Production backend forwarding every MCP call over local IPC to the running Controller daemon.
#[derive(Clone)]
pub struct IpcMcpBackend {
    ipc_path: String,
}

impl IpcMcpBackend {
    pub fn new(ipc_path: impl Into<String>) -> Self {
        Self {
            ipc_path: ipc_path.into(),
        }
    }
}

impl McpBackend for IpcMcpBackend {
    fn execute<'a>(
        &'a self,
        request: IpcRequest,
    ) -> Pin<Box<dyn Future<Output = IpcResponse> + Send + 'a>> {
        Box::pin(async move {
            match ipc_call::<_, IpcResponse>(&self.ipc_path, &request).await {
                Ok(resp) => resp,
                Err(err) => IpcResponse::Error {
                    code: "ipc_unavailable".to_string(),
                    message: format!(
                        "Could not reach DeskMesh controller at {} ({err}). Start `deskmesh controller` first.",
                        self.ipc_path
                    ),
                },
            }
        })
    }
}

fn ipc_response_to_tool_result(resp: IpcResponse) -> CallToolResult {
    match resp {
        IpcResponse::Error { code, message } => {
            CallToolResult::error(vec![ContentBlock::text(format!("[{code}] {message}"))])
        }
        IpcResponse::Control {
            response: ControlResponse::Error { code, message },
        } => CallToolResult::error(vec![ContentBlock::text(format!("[{code}] {message}"))]),
        other => {
            let text =
                serde_json::to_string_pretty(&other).unwrap_or_else(|_| format!("{other:?}"));
            CallToolResult::success(vec![ContentBlock::text(text)])
        }
    }
}

fn observation_result(mut response: IpcResponse, image_content: bool) -> CallToolResult {
    let png = match &mut response {
        IpcResponse::Control {
            response: ControlResponse::Observation { observation },
        } if image_content => observation.image_base64.take(),
        _ => None,
    };
    let mut result = ipc_response_to_tool_result(response);
    if let Some(data) = png {
        result.content.push(ContentBlock::image(data, "image/png"));
    }
    result
}

/// Unified DeskMesh MCP server exposing all canonical tools via `rmcp` macros and `schemars`.
#[derive(Clone)]
pub struct DeskMeshMcpServer {
    backend: Arc<dyn McpBackend>,
    tool_router: ToolRouter<Self>,
}

impl DeskMeshMcpServer {
    pub fn new(backend: Arc<dyn McpBackend>) -> Self {
        Self {
            backend,
            tool_router: Self::tool_router(),
        }
    }

    /// Return the generated JSON Schema tool definitions from the `rmcp` router.
    pub fn tool_definitions() -> Vec<Tool> {
        Self::tool_router().list_all()
    }

    async fn call_backend(&self, request: IpcRequest) -> CallToolResult {
        ipc_response_to_tool_result(self.backend.execute(request).await)
    }

    /// Execute a named MCP tool call directly using the same typed handlers exposed to `rmcp`.
    pub async fn dispatch_tool(
        &self,
        name: &str,
        args: &serde_json::Map<String, serde_json::Value>,
    ) -> CallToolResult {
        fn parse<T: serde::de::DeserializeOwned>(
            args: &serde_json::Map<String, serde_json::Value>,
        ) -> Result<Parameters<T>, String> {
            serde_json::from_value(serde_json::Value::Object(args.clone()))
                .map(Parameters)
                .map_err(|err| format!("failed to deserialize parameters: {err}"))
        }
        let err_result = |msg: String| CallToolResult::error(vec![ContentBlock::text(msg)]);

        match name {
            "list_nodes" => self.list_nodes().await,
            "push_file" => match parse(args) {
                Ok(p) => self.push_file(p).await,
                Err(msg) => err_result(msg),
            },
            "pull_file" => match parse(args) {
                Ok(p) => self.pull_file(p).await,
                Err(msg) => err_result(msg),
            },
            "exec_command" => match parse(args) {
                Ok(p) => self.exec_command(p).await,
                Err(msg) => err_result(msg),
            },
            "process_start" => match parse(args) {
                Ok(p) => self.process_start(p).await,
                Err(msg) => err_result(msg),
            },
            "process_list" => match parse(args) {
                Ok(p) => self.process_list(p).await,
                Err(msg) => err_result(msg),
            },
            "process_poll" => match parse(args) {
                Ok(p) => self.process_poll(p).await,
                Err(msg) => err_result(msg),
            },
            "process_kill" => match parse(args) {
                Ok(p) => self.process_kill(p).await,
                Err(msg) => err_result(msg),
            },
            "screen_observe" => match parse(args) {
                Ok(p) => self.screen_observe(p).await,
                Err(msg) => err_result(msg),
            },
            "ui_action" => match parse(args) {
                Ok(p) => self.ui_action(p).await,
                Err(msg) => err_result(msg),
            },
            "android_device" => match parse(args) {
                Ok(p) => self.android_device(p).await,
                Err(msg) => err_result(msg),
            },
            "rollback_snapshot" => match parse(args) {
                Ok(p) => self.rollback_snapshot(p).await,
                Err(msg) => err_result(msg),
            },
            other => err_result(format!("unknown tool '{other}'")),
        }
    }
}

#[tool_router]
impl DeskMeshMcpServer {
    #[tool(
        name = "list_nodes",
        description = "List paired and online DeskMesh nodes with OS, architecture, status, and permission tier.",
        annotations(read_only_hint = true)
    )]
    async fn list_nodes(&self) -> CallToolResult {
        self.call_backend(IpcRequest::ListNodes).await
    }

    #[tool(
        name = "push_file",
        description = "Stream a local file or archive directly to a target node over QUIC with SHA-256 verification.",
        annotations(read_only_hint = false)
    )]
    async fn push_file(&self, Parameters(args): Parameters<PushFileArgs>) -> CallToolResult {
        self.call_backend(IpcRequest::PushFile {
            node: args.node,
            local_path: args.local_path,
            remote_path: args.remote_path,
            overwrite: args.overwrite,
        })
        .await
    }

    #[tool(
        name = "pull_file",
        description = "Stream a log, artifact, or file from a target node back to local disk over QUIC.",
        annotations(read_only_hint = true)
    )]
    async fn pull_file(&self, Parameters(args): Parameters<PullFileArgs>) -> CallToolResult {
        self.call_backend(IpcRequest::PullFile {
            node: args.node,
            remote_path: args.remote_path,
            local_path: args.local_path,
            overwrite: args.overwrite,
        })
        .await
    }

    #[tool(
        name = "exec_command",
        description = "Execute a synchronous shell command with timeout, UTF-8 normalization, and output truncation.",
        annotations(read_only_hint = false)
    )]
    async fn exec_command(&self, Parameters(args): Parameters<ExecCommandArgs>) -> CallToolResult {
        self.call_backend(IpcRequest::ForwardControl {
            node: args.node,
            request: ControlRequest::ExecCommand {
                command: args.command,
                cwd: args.cwd,
                timeout_secs: args.timeout_secs,
                env: args.env,
                shell: args.shell.map(Into::into),
            },
        })
        .await
    }

    #[tool(
        name = "process_start",
        description = "Start a long-running task or GUI application in the background and return its process ID and OS PID.",
        annotations(read_only_hint = false)
    )]
    async fn process_start(
        &self,
        Parameters(args): Parameters<ProcessStartArgs>,
    ) -> CallToolResult {
        self.call_backend(IpcRequest::ForwardControl {
            node: args.node,
            request: ControlRequest::ProcessStart {
                command: args.command,
                cwd: args.cwd,
                env: args.env,
                shell: args.shell.map(Into::into),
                detached: args.detached,
                args: args.args,
            },
        })
        .await
    }

    #[tool(
        name = "process_list",
        description = "List managed background processes tracked by a target node.",
        annotations(read_only_hint = true)
    )]
    async fn process_list(&self, Parameters(args): Parameters<ProcessListArgs>) -> CallToolResult {
        self.call_backend(IpcRequest::ForwardControl {
            node: args.node,
            request: ControlRequest::ProcessList,
        })
        .await
    }

    #[tool(
        name = "process_poll",
        description = "Incrementally read stdout/stderr output and lifecycle status for a managed background process.",
        annotations(read_only_hint = true)
    )]
    async fn process_poll(&self, Parameters(args): Parameters<ProcessPollArgs>) -> CallToolResult {
        self.call_backend(IpcRequest::ForwardControl {
            node: args.node,
            request: ControlRequest::ProcessPoll {
                process_id: args.process_id,
                since_offset: args.since_offset,
            },
        })
        .await
    }

    #[tool(
        name = "process_kill",
        description = "Terminate a managed background process on a target node.",
        annotations(read_only_hint = false)
    )]
    async fn process_kill(&self, Parameters(args): Parameters<ProcessKillArgs>) -> CallToolResult {
        self.call_backend(IpcRequest::ForwardControl {
            node: args.node,
            request: ControlRequest::ProcessKill {
                process_id: args.process_id,
                force: args.force,
            },
        })
        .await
    }

    #[tool(
        name = "screen_observe",
        description = "Capture a compressed screenshot and/or accessibility UI element tree with Set-of-Mark IDs.",
        annotations(read_only_hint = true)
    )]
    async fn screen_observe(
        &self,
        Parameters(args): Parameters<ScreenObserveArgs>,
    ) -> CallToolResult {
        let response = self
            .backend
            .execute(IpcRequest::ForwardControl {
                node: args.node,
                request: ControlRequest::ScreenObserve {
                    mode: args.mode.into(),
                    max_width: args.max_width,
                },
            })
            .await;
        observation_result(response, args.image_content)
    }

    #[tool(
        name = "ui_action",
        description = "Perform clicks, clipboard-safe text input, hotkeys, or drags using element IDs or normalized coordinates.",
        annotations(read_only_hint = false)
    )]
    async fn ui_action(&self, Parameters(args): Parameters<UiActionArgs>) -> CallToolResult {
        let action = match args.action.as_str() {
            "click" => UiAction::Click {
                element_id: args.element_id,
                x: args.x,
                y: args.y,
            },
            "type_text" => match args.text {
                Some(text) => UiAction::TypeText {
                    text,
                    use_clipboard: args.use_clipboard,
                },
                None => {
                    return CallToolResult::error(vec![ContentBlock::text(
                        "missing required string argument 'text' for ui_action=type_text",
                    )]);
                }
            },
            "hotkey" => UiAction::Hotkey { keys: args.keys },
            "drag" => UiAction::Drag {
                from_x: args.from_x,
                from_y: args.from_y,
                to_x: args.to_x,
                to_y: args.to_y,
            },
            other => {
                return CallToolResult::error(vec![ContentBlock::text(format!(
                    "unknown ui_action '{other}'"
                ))]);
            }
        };

        self.call_backend(IpcRequest::ForwardControl {
            node: args.node,
            request: ControlRequest::UiAction { action },
        })
        .await
    }

    #[tool(
        name = "android_device",
        description = "Android only. status returns API level, read_only, shizuku, staging_dir, global_control and active_package. list_apps enumerates installed packages (include_system optional). launch_app opens any package. stop_app/restart_app force-stop via Shizuku. install_apk installs an APK from staging_dir or an absolute path (silent via Shizuku, otherwise system prompt). diagnostics reads uptime, RAM and audio output when available.",
        annotations(read_only_hint = false)
    )]
    async fn android_device(
        &self,
        Parameters(args): Parameters<AndroidDeviceArgs>,
    ) -> CallToolResult {
        match args.request() {
            Ok(request) => self.call_backend(request).await,
            Err(message) => CallToolResult::error(vec![ContentBlock::text(message)]),
        }
    }

    #[tool(
        name = "rollback_snapshot",
        description = "Roll back a test VM node to a clean snapshot via Parallels, Hyper-V, or Proxmox.",
        annotations(read_only_hint = false)
    )]
    async fn rollback_snapshot(
        &self,
        Parameters(args): Parameters<RollbackSnapshotArgs>,
    ) -> CallToolResult {
        self.call_backend(IpcRequest::ForwardControl {
            node: args.node,
            request: ControlRequest::RollbackSnapshot {
                provider: args.provider,
                target: args.target,
                snapshot: args.snapshot,
            },
        })
        .await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for DeskMeshMcpServer {
    fn get_info(&self) -> InitializeResult {
        InitializeResult::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("deskmesh", PROTOCOL_VERSION))
            .with_instructions(
                "Use screen_observe (image_content=true for vision) and ui_action for GUI interaction. Android nodes support global multi-window screen_observe and ui_action (whole-display capture on Android 13+), push_file/pull_file (relative paths resolve under staging_dir from android_device status), exec_command (uses Shizuku ADB shell when connected, else app shell), and android_device (status, list_apps, launch_app, stop_app, restart_app, install_apk, diagnostics). Managed background processes and VM snapshots are desktop-only.",
            )
    }
}

/// Serve `DeskMeshMcpServer` over stdio (for Claude Code, Cursor, Antigravity, etc.).
pub async fn serve_stdio(backend: Arc<dyn McpBackend>) -> anyhow::Result<()> {
    let server = DeskMeshMcpServer::new(backend);
    let service = server.serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}

/// Serve `DeskMeshMcpServer` over Streamable HTTP on `bind_addr` until cancelled.
pub async fn serve_streamable_http(
    bind_addr: SocketAddr,
    backend: Arc<dyn McpBackend>,
    cancel: CancellationToken,
) -> anyhow::Result<()> {
    let http_service = StreamableHttpService::new(
        move || Ok(DeskMeshMcpServer::new(backend.clone())),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    );

    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    tracing::info!(%bind_addr, "DeskMesh MCP Streamable HTTP server listening");

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                break;
            }
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let io = hyper_util::rt::TokioIo::new(stream);
                let svc = http_service.clone();
                tokio::spawn(async move {
                    let service = hyper_util::service::TowerToHyperService::new(svc);
                    let _ = hyper_util::server::conn::auto::Builder::new(
                        hyper_util::rt::TokioExecutor::new(),
                    )
                    .serve_connection(io, service)
                    .await;
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::collections::BTreeSet;

    #[test]
    fn native_image_is_explicit_and_never_duplicated_in_text() {
        let response = IpcResponse::Control {
            response: ControlResponse::Observation {
                observation: deskmesh_protocol::ScreenObservation {
                    width: 640,
                    height: 360,
                    image_base64: Some("cG5n".to_string()),
                    elements: Vec::new(),
                    fallback_to_vision: false,
                },
            },
        };
        let args: ScreenObserveArgs = serde_json::from_str(r#"{"node":"tv"}"#).unwrap();
        let legacy =
            serde_json::to_value(observation_result(response.clone(), args.image_content)).unwrap();
        assert_eq!(legacy["content"].as_array().unwrap().len(), 1);
        assert!(
            legacy["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("cG5n")
        );
        let native = serde_json::to_value(observation_result(response, true)).unwrap();
        assert_eq!(native["content"][1]["type"], "image");
        assert_eq!(native["content"][1]["mimeType"], "image/png");
        assert_eq!(native["content"][1]["data"], "cG5n");
        let text = native["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("cG5n"));
        let metadata: Value = serde_json::from_str(text).unwrap();
        assert_eq!(metadata["response"]["observation"]["width"], 640);
    }

    #[test]
    fn android_device_validates_operation_and_package() {
        let check = |action, package: Option<&str>, path: Option<&str>, include_system| {
            AndroidDeviceArgs {
                node: "tv".to_string(),
                action,
                package: package.map(String::from),
                path: path.map(String::from),
                include_system,
            }
            .request()
        };
        assert!(check(AndroidAction::Status, None, None, false).is_ok());
        assert!(check(AndroidAction::ListApps, None, None, true).is_ok());
        assert!(check(AndroidAction::ListApps, Some("pkg"), None, false).is_err());
        assert!(check(AndroidAction::Diagnostics, Some("ignored"), None, false).is_err());
        assert!(check(AndroidAction::Status, None, Some("a.apk"), false).is_err());
        assert!(check(AndroidAction::LaunchApp, None, None, false).is_err());
        assert!(check(AndroidAction::StopApp, Some("invalid name"), None, false).is_err());
        assert!(check(AndroidAction::RestartApp, Some("invalid name"), None, false).is_err());
        assert!(check(AndroidAction::LaunchApp, Some("app..tv"), None, false).is_err());
        assert!(check(AndroidAction::LaunchApp, Some("app.2"), None, false).is_err());
        assert!(
            check(
                AndroidAction::LaunchApp,
                Some("org.jellyfin.androidtv"),
                Some("a.apk"),
                false
            )
            .is_err()
        );
        assert!(check(AndroidAction::InstallApk, None, None, false).is_err());
        assert!(check(AndroidAction::InstallApk, None, Some("   "), false).is_err());
        assert!(
            check(
                AndroidAction::InstallApk,
                Some("org.app"),
                Some("a.apk"),
                false
            )
            .is_err()
        );
        assert!(matches!(
            check(AndroidAction::LaunchApp, Some("org.jellyfin.androidtv"), None, false),
            Ok(IpcRequest::ForwardControl {
                request: ControlRequest::Android { operation: AndroidOperation::LaunchApp { package } }, ..
            }) if package == "org.jellyfin.androidtv"
        ));
        assert!(matches!(
            check(AndroidAction::StopApp, Some("com.android.settings"), None, false),
            Ok(IpcRequest::ForwardControl {
                request: ControlRequest::Android { operation: AndroidOperation::StopApp { package } }, ..
            }) if package == "com.android.settings"
        ));
        assert!(matches!(
            check(AndroidAction::InstallApk, None, Some(" app-debug.apk "), false),
            Ok(IpcRequest::ForwardControl {
                request: ControlRequest::Android { operation: AndroidOperation::InstallApk { path } }, ..
            }) if path == "app-debug.apk"
        ));
    }

    #[test]
    fn core_tools_match_router_definitions_and_are_unique() {
        let specs = core_tool_specs();
        let expected: BTreeSet<&str> = specs.iter().map(|spec| spec.name).collect();
        assert_eq!(expected.len(), specs.len());

        let defs = DeskMeshMcpServer::tool_definitions();
        assert_eq!(defs.len(), specs.len());
        let def_names: BTreeSet<&str> = defs.iter().map(|t| t.name.as_ref()).collect();
        assert_eq!(def_names, expected);

        for tool in defs {
            assert_eq!(
                tool.input_schema.get("type").and_then(Value::as_str),
                Some("object")
            );
        }
    }
}
