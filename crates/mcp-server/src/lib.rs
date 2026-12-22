use deskmesh_protocol::{
    ControlResponse, IpcRequest, IpcResponse, McpToolSpec, ObserveModeDto, PROTOCOL_VERSION,
    UiActionDto,
};
use deskmesh_transport::ipc_call;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    InitializeResult, ListToolsResult, PaginatedRequestParams, ServerCapabilities, Tool,
    ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::transport::io::stdio;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler, ServiceExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;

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
            description: "Start a long-running task or GUI application in the background and return its process ID.",
            read_only: false,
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
            name: "rollback_snapshot",
            description: "Roll back a test VM node to a clean snapshot via Parallels, Hyper-V, or Proxmox.",
            read_only: false,
        },
    ]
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

/// Unified DeskMesh MCP server exposing all canonical tools via `rmcp`.
#[derive(Clone)]
pub struct DeskMeshMcpServer {
    backend: Arc<dyn McpBackend>,
}

impl DeskMeshMcpServer {
    pub fn new(backend: Arc<dyn McpBackend>) -> Self {
        Self { backend }
    }

    /// Build the JSON Schema definitions for all exposed MCP tools.
    pub fn tool_definitions() -> Vec<Tool> {
        let mk_tool = |spec: &McpToolSpec, schema: Value| -> Tool {
            let map = schema.as_object().cloned().unwrap_or_default();
            let mut tool = Tool::new(spec.name, spec.description, Arc::new(map));
            tool.annotations = Some(ToolAnnotations::new().read_only(spec.read_only));
            tool
        };

        core_tool_specs()
            .iter()
            .map(|spec| {
                let schema = match spec.name {
                    "list_nodes" => json!({
                        "type": "object",
                        "properties": {}
                    }),
                    "push_file" => json!({
                        "type": "object",
                        "properties": {
                            "node": { "type": "string", "description": "Target node ID or name" },
                            "local_path": { "type": "string" },
                            "remote_path": { "type": "string" },
                            "overwrite": { "type": "boolean", "default": true }
                        },
                        "required": ["node", "local_path", "remote_path"]
                    }),
                    "pull_file" => json!({
                        "type": "object",
                        "properties": {
                            "node": { "type": "string" },
                            "remote_path": { "type": "string" },
                            "local_path": { "type": "string" },
                            "overwrite": { "type": "boolean", "default": true }
                        },
                        "required": ["node", "remote_path", "local_path"]
                    }),
                    "exec_command" => json!({
                        "type": "object",
                        "properties": {
                            "node": { "type": "string" },
                            "command": { "type": "string" },
                            "cwd": { "type": "string" },
                            "timeout_secs": { "type": "integer", "minimum": 1 },
                            "env": { "type": "object", "additionalProperties": { "type": "string" } }
                        },
                        "required": ["node", "command"]
                    }),
                    "process_start" => json!({
                        "type": "object",
                        "properties": {
                            "node": { "type": "string" },
                            "command": { "type": "string" },
                            "cwd": { "type": "string" },
                            "env": { "type": "object", "additionalProperties": { "type": "string" } }
                        },
                        "required": ["node", "command"]
                    }),
                    "process_poll" => json!({
                        "type": "object",
                        "properties": {
                            "node": { "type": "string" },
                            "process_id": { "type": "string" },
                            "since_offset": { "type": "integer", "minimum": 0, "default": 0 }
                        },
                        "required": ["node", "process_id"]
                    }),
                    "process_kill" => json!({
                        "type": "object",
                        "properties": {
                            "node": { "type": "string" },
                            "process_id": { "type": "string" },
                            "force": { "type": "boolean", "default": true }
                        },
                        "required": ["node", "process_id"]
                    }),
                    "screen_observe" => json!({
                        "type": "object",
                        "properties": {
                            "node": { "type": "string" },
                            "mode": { "type": "string", "enum": ["image", "tree", "tree_and_image"], "default": "tree_and_image" },
                            "max_width": { "type": "integer", "minimum": 64 }
                        },
                        "required": ["node"]
                    }),
                    "ui_action" => json!({
                        "type": "object",
                        "properties": {
                            "node": { "type": "string" },
                            "action": { "type": "string", "enum": ["click", "type_text", "hotkey", "drag"] },
                            "element_id": { "type": "integer" },
                            "x": { "type": "number" },
                            "y": { "type": "number" },
                            "text": { "type": "string" },
                            "use_clipboard": { "type": "boolean", "default": true },
                            "keys": { "type": "array", "items": { "type": "string" } },
                            "from_x": { "type": "number" },
                            "from_y": { "type": "number" },
                            "to_x": { "type": "number" },
                            "to_y": { "type": "number" }
                        },
                        "required": ["node", "action"]
                    }),
                    "rollback_snapshot" => json!({
                        "type": "object",
                        "properties": {
                            "node": { "type": "string" },
                            "provider": { "type": "string", "enum": ["parallels", "hyperv", "proxmox"] },
                            "target": { "type": "string", "description": "VM name or ID" },
                            "snapshot": { "type": "string", "description": "Snapshot name or ID" }
                        },
                        "required": ["node", "provider", "target", "snapshot"]
                    }),
                    _ => json!({ "type": "object", "properties": {} }),
                };
                mk_tool(spec, schema)
            })
            .collect()
    }

    /// Execute a named MCP tool call directly (also used by end-to-end tests).
    pub async fn dispatch_tool(
        &self,
        name: &str,
        args: &serde_json::Map<String, Value>,
    ) -> CallToolResult {
        let req = match Self::build_ipc_request(name, args) {
            Ok(r) => r,
            Err(msg) => return CallToolResult::error(vec![ContentBlock::text(msg)]),
        };

        let resp = self.backend.execute(req).await;
        match resp {
            IpcResponse::Error { code, message } => {
                CallToolResult::error(vec![ContentBlock::text(format!("[{code}] {message}"))])
            }
            IpcResponse::Control {
                response: ControlResponse::Error { code, message },
            } => CallToolResult::error(vec![ContentBlock::text(format!("[{code}] {message}"))]),
            other => {
                let text = serde_json::to_string_pretty(&other)
                    .unwrap_or_else(|_| format!("{other:?}"));
                CallToolResult::success(vec![ContentBlock::text(text)])
            }
        }
    }

    fn build_ipc_request(
        name: &str,
        args: &serde_json::Map<String, Value>,
    ) -> Result<IpcRequest, String> {
        let req_str = |key: &str| -> Result<String, String> {
            args.get(key)
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .ok_or_else(|| format!("missing required string argument '{key}'"))
        };
        let opt_str = |key: &str| -> Option<String> {
            args.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
        };
        let opt_env = || -> BTreeMap<String, String> {
            args.get("env")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                })
                .unwrap_or_default()
        };

        match name {
            "list_nodes" => Ok(IpcRequest::ListNodes),
            "push_file" => Ok(IpcRequest::PushFile {
                node: req_str("node")?,
                local_path: req_str("local_path")?,
                remote_path: req_str("remote_path")?,
                overwrite: args.get("overwrite").and_then(Value::as_bool).unwrap_or(true),
            }),
            "pull_file" => Ok(IpcRequest::PullFile {
                node: req_str("node")?,
                remote_path: req_str("remote_path")?,
                local_path: req_str("local_path")?,
                overwrite: args.get("overwrite").and_then(Value::as_bool).unwrap_or(true),
            }),
            "exec_command" => Ok(IpcRequest::ExecCommand {
                node: req_str("node")?,
                command: req_str("command")?,
                cwd: opt_str("cwd"),
                timeout_secs: args.get("timeout_secs").and_then(Value::as_u64),
                env: opt_env(),
            }),
            "process_start" => Ok(IpcRequest::ProcessStart {
                node: req_str("node")?,
                command: req_str("command")?,
                cwd: opt_str("cwd"),
                env: opt_env(),
            }),
            "process_poll" => Ok(IpcRequest::ProcessPoll {
                node: req_str("node")?,
                process_id: req_str("process_id")?,
                since_offset: args
                    .get("since_offset")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize,
            }),
            "process_kill" => Ok(IpcRequest::ProcessKill {
                node: req_str("node")?,
                process_id: req_str("process_id")?,
                force: args.get("force").and_then(Value::as_bool).unwrap_or(true),
            }),
            "screen_observe" => {
                let mode = match args.get("mode").and_then(Value::as_str) {
                    Some("image") => ObserveModeDto::Image,
                    Some("tree") => ObserveModeDto::Tree,
                    _ => ObserveModeDto::TreeAndImage,
                };
                Ok(IpcRequest::ScreenObserve {
                    node: req_str("node")?,
                    mode,
                    max_width: args
                        .get("max_width")
                        .and_then(Value::as_u64)
                        .map(|n| n as u32),
                })
            }
            "ui_action" => {
                let node = req_str("node")?;
                let action_name = req_str("action")?;
                let action = match action_name.as_str() {
                    "click" => UiActionDto::Click {
                        element_id: args
                            .get("element_id")
                            .and_then(Value::as_u64)
                            .map(|v| v as u32),
                        x: args.get("x").and_then(Value::as_f64).map(|v| v as f32),
                        y: args.get("y").and_then(Value::as_f64).map(|v| v as f32),
                    },
                    "type_text" => UiActionDto::TypeText {
                        text: req_str("text")?,
                        use_clipboard: args
                            .get("use_clipboard")
                            .and_then(Value::as_bool)
                            .unwrap_or(true),
                    },
                    "hotkey" => UiActionDto::Hotkey {
                        keys: args
                            .get("keys")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    },
                    "drag" => UiActionDto::Drag {
                        from_x: args.get("from_x").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                        from_y: args.get("from_y").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                        to_x: args.get("to_x").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                        to_y: args.get("to_y").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                    },
                    other => return Err(format!("unknown ui_action '{other}'")),
                };
                Ok(IpcRequest::UiAction { node, action })
            }
            "rollback_snapshot" => Ok(IpcRequest::RollbackSnapshot {
                node: req_str("node")?,
                provider: req_str("provider")?,
                target: req_str("target")?,
                snapshot: req_str("snapshot")?,
            }),
            other => Err(format!("unknown tool '{other}'")),
        }
    }
}

impl ServerHandler for DeskMeshMcpServer {
    fn get_info(&self) -> InitializeResult {
        InitializeResult::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("deskmesh", PROTOCOL_VERSION))
            .with_instructions(
                "Use push_file/pull_file for binaries and logs, exec_command/process_* for shell & lifecycle, and screen_observe/ui_action for GUI interaction.",
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(Self::tool_definitions()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = request.arguments.unwrap_or_default();
        let result = self.dispatch_tool(request.name.as_ref(), &args).await;
        Ok(CallToolResponse::Complete(result))
    }
}

/// Serve `DeskMeshMcpServer` over stdio (for Claude Code, Cursor, Antigravity, etc.).
pub async fn serve_stdio(backend: Arc<dyn McpBackend>) -> anyhow::Result<()> {
    let server = DeskMeshMcpServer::new(backend);
    let service = server.serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}

/// Serve `DeskMeshMcpServer` over Streamable HTTP on `bind_addr`.
pub async fn serve_streamable_http(
    bind_addr: SocketAddr,
    backend: Arc<dyn McpBackend>,
) -> anyhow::Result<()> {
    let http_service = StreamableHttpService::new(
        move || Ok(DeskMeshMcpServer::new(backend.clone())),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    );

    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    tracing::info!(%bind_addr, "DeskMesh MCP Streamable HTTP server listening");

    loop {
        let (stream, _) = listener.accept().await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn core_tools_match_protocol_and_are_unique() {
        let specs = core_tool_specs();
        let expected = [
            "list_nodes",
            "push_file",
            "pull_file",
            "exec_command",
            "process_start",
            "process_poll",
            "process_kill",
            "screen_observe",
            "ui_action",
            "rollback_snapshot",
        ];

        assert_eq!(specs.len(), expected.len());
        let names: BTreeSet<&str> = specs.iter().map(|spec| spec.name).collect();
        assert_eq!(names.len(), expected.len());
        for name in expected {
            assert!(names.contains(name), "missing MCP tool spec: {name}");
        }
    }

    #[test]
    fn tool_definitions_expose_valid_schemas() {
        let defs = DeskMeshMcpServer::tool_definitions();
        assert_eq!(defs.len(), core_tool_specs().len());
        for tool in defs {
            assert_eq!(
                tool.input_schema.get("type").and_then(Value::as_str),
                Some("object")
            );
        }
    }
}
