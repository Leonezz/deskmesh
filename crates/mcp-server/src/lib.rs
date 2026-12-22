use deskmesh_protocol::McpToolSpec;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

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
        let controller_ipc = if cfg!(windows) {
            r"\\.\pipe\deskmesh-controller".to_string()
        } else {
            "~/.deskmesh/controller.sock".to_string()
        };
        Self {
            transport: McpTransportMode::Stdio,
            controller_ipc,
        }
    }
}

/// Canonical list of the 9 unified MCP tools exposed by DeskMesh.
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
    ]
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
        ];

        assert_eq!(specs.len(), expected.len());
        let names: BTreeSet<&str> = specs.iter().map(|spec| spec.name).collect();
        assert_eq!(names.len(), expected.len());
        for name in expected {
            assert!(names.contains(name), "missing MCP tool spec: {name}");
        }
    }
}
