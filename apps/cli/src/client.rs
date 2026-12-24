use anyhow::{Context, Result, bail};
use deskmesh_mcp::{DeskMeshMcpServer, IpcMcpBackend};
use deskmesh_protocol::{
    ControlRequest, ControlResponse, IpcRequest, IpcResponse, NodeInfo, ShellKind,
};
use deskmesh_transport::ipc_call;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;

/// Parse JSON tool arguments from a literal string or stdin (`"-"`).
pub fn parse_tool_args(raw: Option<&str>) -> Result<Map<String, Value>> {
    let text = match raw {
        None => "{}".to_string(),
        Some("-") => {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .context("failed to read JSON arguments from stdin")?;
            if buf.trim().is_empty() {
                "{}".to_string()
            } else {
                buf
            }
        }
        Some(s) => s.to_string(),
    };
    let value: Value =
        serde_json::from_str(&text).with_context(|| format!("invalid JSON arguments: {text}"))?;
    match value {
        Value::Object(map) => Ok(map),
        other => bail!("tool arguments must be a JSON object, got {other}"),
    }
}

/// Invoke any unified DeskMesh MCP tool once over local Controller IPC without stdio MCP framing.
pub async fn run_call(ipc_path: &str, tool: &str, raw_args: Option<&str>) -> Result<i32> {
    let args = parse_tool_args(raw_args)?;
    let backend = Arc::new(IpcMcpBackend::new(ipc_path.to_string()));
    let server = DeskMeshMcpServer::new(backend);
    let result = server.dispatch_tool(tool, &args).await;
    let is_error = result.is_error == Some(true);
    let mut rendered = Vec::new();
    for block in result.content {
        if let Some(text) = block.as_text() {
            rendered.push(text.text.clone());
        } else {
            rendered.push(serde_json::to_string_pretty(&block).unwrap_or_default());
        }
    }
    let output = rendered.join("\n");
    if is_error {
        eprintln!("{output}");
        Ok(1)
    } else {
        println!("{output}");
        Ok(0)
    }
}

/// Format a list of paired nodes as a compact aligned table.
pub fn format_nodes_table(nodes: &[NodeInfo]) -> String {
    if nodes.is_empty() {
        return "No paired nodes.".to_string();
    }
    let mut lines = Vec::with_capacity(nodes.len() + 1);
    lines.push(format!(
        "{:<20} {:<16} {:<8} {:<7} {:<8} {:<12} {:<10} ADDRESS",
        "ID", "NAME", "OS", "ARCH", "STATUS", "PERMISSION", "ELEVATED"
    ));
    for n in nodes {
        let elevated = match n.elevated {
            Some(true) => "yes",
            Some(false) => "no",
            None => "-",
        };
        lines.push(format!(
            "{:<20} {:<16} {:<8} {:<7} {:<8} {:<12} {:<10} {}",
            n.id,
            n.name,
            n.os.label(),
            n.arch.label(),
            n.status.label(),
            n.permission.label(),
            elevated,
            n.address.as_deref().unwrap_or("-")
        ));
    }
    lines.join("\n")
}

/// Query paired nodes from the local Controller daemon.
pub async fn run_nodes(ipc_path: &str, as_json: bool) -> Result<()> {
    let resp: IpcResponse = ipc_call(ipc_path, &IpcRequest::ListNodes)
        .await
        .with_context(|| {
            format!(
                "could not reach local controller at {ipc_path}. Start `deskmesh controller` first."
            )
        })?;
    match resp {
        IpcResponse::Nodes { nodes } => {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&nodes)?);
            } else {
                println!("{}", format_nodes_table(&nodes));
            }
            Ok(())
        }
        IpcResponse::Error { code, message } => bail!("[{code}] {message}"),
        other => bail!("unexpected controller response: {other:?}"),
    }
}

/// Execute a synchronous command on a paired node and return its exit code.
pub async fn run_exec(
    ipc_path: &str,
    node: &str,
    command_parts: &[String],
    cwd: Option<String>,
    timeout_secs: Option<u64>,
    shell: Option<ShellKind>,
) -> Result<i32> {
    if command_parts.is_empty() {
        bail!("missing command to execute (pass it after `--`)");
    }
    let command = command_parts.join(" ");
    let req = IpcRequest::ForwardControl {
        node: node.to_string(),
        request: ControlRequest::ExecCommand {
            command,
            cwd,
            timeout_secs,
            env: BTreeMap::new(),
            shell,
        },
    };
    let resp: IpcResponse = ipc_call(ipc_path, &req).await.with_context(|| {
        format!(
            "could not reach local controller at {ipc_path}. Start `deskmesh controller` first."
        )
    })?;
    match resp {
        IpcResponse::Control {
            response:
                ControlResponse::CommandResult {
                    exit_code,
                    stdout,
                    stderr,
                    truncated,
                },
        } => {
            if !stdout.is_empty() {
                print!("{stdout}");
                if !stdout.ends_with('\n') {
                    println!();
                }
            }
            if !stderr.is_empty() {
                eprint!("{stderr}");
                if !stderr.ends_with('\n') {
                    eprintln!();
                }
            }
            if truncated {
                eprintln!("[output truncated]");
            }
            Ok(exit_code)
        }
        IpcResponse::Control {
            response: ControlResponse::Error { code, message },
        }
        | IpcResponse::Error { code, message } => bail!("[{code}] {message}"),
        other => bail!("unexpected controller response: {other:?}"),
    }
}

/// Push a local file to a paired node over QUIC via the local Controller daemon.
pub async fn run_push(
    ipc_path: &str,
    node: &str,
    local_path: &str,
    remote_path: &str,
    overwrite: bool,
) -> Result<()> {
    let req = IpcRequest::PushFile {
        node: node.to_string(),
        local_path: local_path.to_string(),
        remote_path: remote_path.to_string(),
        overwrite,
    };
    let resp: IpcResponse = ipc_call(ipc_path, &req).await.with_context(|| {
        format!(
            "could not reach local controller at {ipc_path}. Start `deskmesh controller` first."
        )
    })?;
    match resp {
        IpcResponse::FileTransferred { result } => {
            if !result.ok {
                bail!(
                    "transfer failed: {}",
                    result.error.unwrap_or_else(|| "unknown error".to_string())
                );
            }
            println!(
                "Pushed {} -> {} ({} bytes, sha256:{}, {}ms)",
                local_path,
                remote_path,
                result.bytes_transferred,
                result.sha256_hex,
                result.elapsed_ms
            );
            Ok(())
        }
        IpcResponse::Error { code, message } => bail!("[{code}] {message}"),
        other => bail!("unexpected controller response: {other:?}"),
    }
}

/// Pull a file from a paired node to local disk over QUIC via the local Controller daemon.
pub async fn run_pull(
    ipc_path: &str,
    node: &str,
    remote_path: &str,
    local_path: &str,
    overwrite: bool,
) -> Result<()> {
    let req = IpcRequest::PullFile {
        node: node.to_string(),
        remote_path: remote_path.to_string(),
        local_path: local_path.to_string(),
        overwrite,
    };
    let resp: IpcResponse = ipc_call(ipc_path, &req).await.with_context(|| {
        format!(
            "could not reach local controller at {ipc_path}. Start `deskmesh controller` first."
        )
    })?;
    match resp {
        IpcResponse::FileTransferred { result } => {
            if !result.ok {
                bail!(
                    "transfer failed: {}",
                    result.error.unwrap_or_else(|| "unknown error".to_string())
                );
            }
            println!(
                "Pulled {} -> {} ({} bytes, sha256:{}, {}ms)",
                remote_path,
                local_path,
                result.bytes_transferred,
                result.sha256_hex,
                result.elapsed_ms
            );
            Ok(())
        }
        IpcResponse::Error { code, message } => bail!("[{code}] {message}"),
        other => bail!("unexpected controller response: {other:?}"),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use deskmesh_protocol::{Arch, FileTransferAck, NodeId, NodeStatus, OsKind, PermissionLevel};
    use deskmesh_transport::serve_ipc;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn parse_tool_args_defaults_and_rejects_non_objects() {
        assert!(parse_tool_args(None).unwrap().is_empty());
        let obj = parse_tool_args(Some(r#"{"node":"win"}"#)).unwrap();
        assert_eq!(obj.get("node").and_then(Value::as_str), Some("win"));
        assert!(parse_tool_args(Some("[1,2,3]")).is_err());
    }

    #[tokio::test]
    async fn thin_cli_commands_roundtrip_over_ipc() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("controller.sock");
        let sock_str = sock.to_string_lossy().into_owned();
        let cancel = CancellationToken::new();

        let srv_path = sock_str.clone();
        let srv_cancel = cancel.clone();
        let server = tokio::spawn(async move {
            serve_ipc(&srv_path, srv_cancel, |req: IpcRequest| async move {
                match req {
                    IpcRequest::ListNodes => IpcResponse::Nodes {
                        nodes: vec![NodeInfo {
                            id: NodeId::new("node-1"),
                            name: "demo".to_string(),
                            os: OsKind::Linux,
                            arch: Arch::X86_64,
                            status: NodeStatus::Online,
                            permission: PermissionLevel::TestMode,
                            resolution: Some("1920x1080".to_string()),
                            address: Some("127.0.0.1:48120".to_string()),
                            elevated: Some(false),
                            gui_available: Some(true),
                            shell: Some("sh".to_string()),
                        }],
                    },
                    IpcRequest::ForwardControl {
                        request: ControlRequest::ExecCommand { command, .. },
                        ..
                    } => IpcResponse::Control {
                        response: ControlResponse::CommandResult {
                            exit_code: 0,
                            stdout: format!("ran:{command}\n"),
                            stderr: String::new(),
                            truncated: false,
                        },
                    },
                    IpcRequest::PushFile { .. } | IpcRequest::PullFile { .. } => {
                        IpcResponse::FileTransferred {
                            result: FileTransferAck {
                                ok: true,
                                bytes_transferred: 42,
                                sha256_hex: "deadbeef".to_string(),
                                elapsed_ms: 5,
                                error: None,
                            },
                        }
                    }
                    _ => IpcResponse::Ack,
                }
            })
            .await
        });

        for _ in 0..40 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        assert_eq!(run_call(&sock_str, "list_nodes", None).await.unwrap(), 0);
        run_nodes(&sock_str, false).await.unwrap();
        run_nodes(&sock_str, true).await.unwrap();
        assert_eq!(
            run_exec(
                &sock_str,
                "node-1",
                &["echo".to_string(), "hi".to_string()],
                None,
                Some(10),
                Some(ShellKind::Sh),
            )
            .await
            .unwrap(),
            0
        );
        run_push(&sock_str, "node-1", "/a", "/b", true)
            .await
            .unwrap();
        run_pull(&sock_str, "node-1", "/b", "/a", true)
            .await
            .unwrap();

        cancel.cancel();
        server.await.unwrap().unwrap();
    }
}
