use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use deskmesh_controller::{ControllerConfig, ControllerService};
use deskmesh_discovery::{DEFAULT_QUIC_PORT, MDNS_SERVICE_TYPE};
use deskmesh_mcp::{McpServerConfig, McpTransportMode, core_tool_specs};
use deskmesh_node::{NodeConfig, NodeService};
use deskmesh_protocol::{
    IpcRequest, IpcResponse, NodeId, PROTOCOL_VERSION, PairingCode, PermissionLevel,
};
use deskmesh_transport::{default_controller_ipc_path, ipc_call};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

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
        #[arg(long, default_value_t = DEFAULT_QUIC_PORT)]
        port: u16,
        #[arg(long)]
        no_mdns: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Start the DeskMesh Controller daemon on the primary workstation
    Controller {
        #[arg(long)]
        ipc: Option<String>,
        #[arg(long)]
        no_mdns: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Expose the unified DeskMesh MCP server (stdio or streamable-http)
    Mcp {
        #[arg(long, value_enum, default_value_t = CliTransport::Stdio)]
        transport: CliTransport,
        #[arg(long, default_value = "127.0.0.1:48121")]
        bind: SocketAddr,
    },
    /// Pair with a LAN node using its address and 6-digit SPAKE2 code
    Pair {
        /// Target node QUIC socket address (e.g. 192.168.1.42:48120)
        addr: String,
        /// 6-digit pairing code shown on the target node
        code: String,
        /// Controller IPC socket/pipe path
        #[arg(long)]
        ipc: Option<String>,
    },
    /// Show live Controller status (if running) or defaults and MCP tools
    Status {
        #[arg(long)]
        ipc: Option<String>,
    },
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

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let cli = Cli::parse();

    match cli.command {
        Command::Node {
            name,
            permission,
            port,
            no_mdns,
            data_dir,
        } => {
            let mut config = NodeConfig {
                node_id: NodeId::new(format!("node-{name}")),
                display_name: name,
                permission: permission.into(),
                listen_port: port,
                enable_mdns: !no_mdns,
                ..NodeConfig::default()
            };
            if let Some(dir) = data_dir {
                config.data_dir = dir;
            }

            let service = NodeService::start(config)?;
            let code = service.open_pairing_code();
            println!("DeskMesh Node v{PROTOCOL_VERSION} started");
            println!("  Node ID      : {}", service.config().node_id);
            println!("  Fingerprint  : {}", service.certificate().fingerprint.short());
            println!("  Listen Addr  : {}", service.local_addr());
            println!("  Permission   : {}", service.config().permission.label());
            println!("  mDNS         : {}", if service.config().enable_mdns { MDNS_SERVICE_TYPE } else { "disabled" });
            println!("  Pairing Code : {code} (valid 180s)");
            println!("Press Ctrl+C to stop.");

            tokio::select! {
                _ = service.run() => {}
                _ = tokio::signal::ctrl_c() => {
                    service.shutdown();
                }
            }
        }
        Command::Controller {
            ipc,
            no_mdns,
            data_dir,
        } => {
            let mut config = ControllerConfig {
                enable_mdns: !no_mdns,
                ..ControllerConfig::default()
            };
            if let Some(path) = ipc {
                config.ipc_path = path;
            }
            if let Some(dir) = data_dir {
                config.data_dir = dir;
            }

            let service = Arc::new(ControllerService::start(config)?);
            println!("DeskMesh Controller v{PROTOCOL_VERSION} started");
            println!("  Controller ID : {}", service.config().controller_id);
            println!("  Fingerprint   : {}", service.certificate().fingerprint.short());
            println!("  IPC Endpoint  : {}", service.config().ipc_path);
            println!("  mDNS          : {}", if service.config().enable_mdns { MDNS_SERVICE_TYPE } else { "disabled" });
            println!("Press Ctrl+C to stop.");

            tokio::select! {
                res = service.run_ipc_server() => { res?; }
                _ = tokio::signal::ctrl_c() => {}
            }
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
                "status": "ready_for_m2_rmcp",
                "config": config,
                "tools": tools,
            });
            println!("{}", serde_json::to_string_pretty(&manifest)?);
        }
        Command::Pair { addr, code, ipc } => {
            let validated = PairingCode::new(&code)?;
            let ipc_path = ipc.unwrap_or_else(default_controller_ipc_path);
            let req = IpcRequest::PairNode {
                addr: addr.clone(),
                code: validated.to_string(),
            };
            match ipc_call::<_, IpcResponse>(&ipc_path, &req).await {
                Ok(IpcResponse::Paired { node }) => {
                    println!("Paired successfully with {} ({}) at {addr}", node.name, node.id);
                }
                Ok(IpcResponse::Error { code, message }) => {
                    anyhow::bail!("pairing failed [{code}]: {message}");
                }
                Ok(other) => {
                    anyhow::bail!("unexpected response from controller: {other:?}");
                }
                Err(err) => {
                    anyhow::bail!(
                        "could not reach local controller at {ipc_path} ({err}). Start `deskmesh controller` first."
                    );
                }
            }
        }
        Command::Status { ipc } => {
            let ipc_path = ipc.unwrap_or_else(default_controller_ipc_path);
            println!("DeskMesh v{PROTOCOL_VERSION}");
            println!("  mDNS service : {MDNS_SERVICE_TYPE}");
            println!("  QUIC port    : {DEFAULT_QUIC_PORT}/udp");
            println!("  Controller   : {ipc_path}");
            match ipc_call::<_, IpcResponse>(&ipc_path, &IpcRequest::GetControllerStatus).await {
                Ok(IpcResponse::ControllerStatus {
                    controller_id,
                    fingerprint_short,
                    paired_count,
                    discovered_count,
                    emergency_stopped,
                    ..
                }) => {
                    println!("  Daemon       : RUNNING ({controller_id}, fp:{fingerprint_short})");
                    println!("  Paired       : {paired_count}");
                    println!("  Discovered   : {discovered_count}");
                    println!("  Kill Switch  : {}", if emergency_stopped { "ACTIVE" } else { "armed" });
                }
                _ => {
                    println!("  Daemon       : not running");
                }
            }
            println!("  MCP tools    : {}", core_tool_specs().len());
            for tool in core_tool_specs() {
                let rw = if tool.read_only { "ro" } else { "rw" };
                println!("    - {:<16} [{}] {}", tool.name, rw, tool.description);
            }
        }
    }

    Ok(())
}
