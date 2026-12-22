use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use deskmesh_controller::ControllerConfig;
use deskmesh_discovery::{DEFAULT_QUIC_PORT, MDNS_SERVICE_TYPE};
use deskmesh_mcp::{McpServerConfig, McpTransportMode, core_tool_specs};
use deskmesh_node::{NodeConfig, NodeRuntime};
use deskmesh_protocol::{NodeId, PROTOCOL_VERSION, PairingCode, PermissionLevel};
use std::net::SocketAddr;

#[derive(Debug, Parser)]
#[command(
    name = "deskmesh",
    version = PROTOCOL_VERSION,
    about = "LAN-native cross-platform desktop mesh & unified MCP control plane for AI agents"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start the DeskMesh Node daemon on a target machine
    Node {
        #[arg(long, default_value = "deskmesh-node")]
        name: String,
        #[arg(long, value_enum, default_value_t = CliPermission::TestMode)]
        permission: CliPermission,
    },
    /// Start the DeskMesh Controller daemon on the primary workstation
    Controller,
    /// Expose the unified DeskMesh MCP server (stdio or streamable-http)
    Mcp {
        #[arg(long, value_enum, default_value_t = CliTransport::Stdio)]
        transport: CliTransport,
        #[arg(long, default_value = "127.0.0.1:48121")]
        bind: SocketAddr,
    },
    /// Pair with a LAN node using its 6-digit SPAKE2 code
    Pair {
        /// 6-digit pairing code shown on the target node
        code: String,
    },
    /// Show DeskMesh protocol constants, default config, and planned MCP tools
    Status,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliPermission {
    ReadOnly,
    TestMode,
    FullControl,
}

impl From<CliPermission> for PermissionLevel {
    fn from(value: CliPermission) -> Self {
        match value {
            CliPermission::ReadOnly => Self::ReadOnly,
            CliPermission::TestMode => Self::TestMode,
            CliPermission::FullControl => Self::FullControl,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliTransport {
    Stdio,
    Http,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let cli = Cli::parse();

    match cli.command {
        Command::Node { name, permission } => {
            let runtime = NodeRuntime::new(NodeConfig {
                node_id: NodeId::new(format!("node-{name}")),
                display_name: name,
                permission: permission.into(),
                listen_port: DEFAULT_QUIC_PORT,
                enable_mdns: true,
            });
            println!(
                "DeskMesh Node daemon (M0 scaffold) — name={}, permission={}, port={}, mdns={}",
                runtime.config().display_name,
                runtime.config().permission.label(),
                runtime.config().listen_port,
                MDNS_SERVICE_TYPE
            );
            println!("Next milestone (M1): live mDNS advertisement, SPAKE2 pairing, and QUIC mTLS.");
        }
        Command::Controller => {
            let config = ControllerConfig::default();
            println!(
                "DeskMesh Controller daemon (M0 scaffold) — ipc={}, mdns={}",
                config.ipc_path, MDNS_SERVICE_TYPE
            );
            println!("Next milestone (M1): live LAN peer browsing and trusted peer pool.");
        }
        Command::Mcp { transport, bind } => {
            let mode = match transport {
                CliTransport::Stdio => McpTransportMode::Stdio,
                CliTransport::Http => McpTransportMode::StreamableHttp { bind_addr: bind },
            };
            let config = McpServerConfig {
                transport: mode,
                ..McpServerConfig::default()
            };
            let tools = core_tool_specs();
            let manifest = serde_json::json!({
                "protocol_version": PROTOCOL_VERSION,
                "status": "m0_scaffold",
                "config": config,
                "tools": tools,
            });
            println!("{}", serde_json::to_string_pretty(&manifest)?);
        }
        Command::Pair { code } => {
            let validated = PairingCode::new(code)?;
            println!(
                "Validated pairing code {validated} (M0 scaffold). Live SPAKE2 handshake lands in M1."
            );
        }
        Command::Status => {
            let controller = ControllerConfig::default();
            println!("DeskMesh v{PROTOCOL_VERSION} (M0: Bootstrap & Architecture)");
            println!("  mDNS service : {MDNS_SERVICE_TYPE}");
            println!("  QUIC port    : {DEFAULT_QUIC_PORT}/udp");
            println!("  Controller   : {}", controller.ipc_path);
            println!("  MCP tools    : {}", core_tool_specs().len());
            for tool in core_tool_specs() {
                let rw = if tool.read_only { "ro" } else { "rw" };
                println!("    - {:<16} [{}] {}", tool.name, rw, tool.description);
            }
        }
    }

    Ok(())
}
