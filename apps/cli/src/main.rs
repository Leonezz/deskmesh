mod client;
mod service;
mod update;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use deskmesh_controller::{
    AuditLog, ControllerConfig, ControllerService, default_controller_data_dir,
};
use deskmesh_discovery::{DEFAULT_QUIC_PORT, MDNS_SERVICE_TYPE};
use deskmesh_gui::{LocalGuiEngine, check_platform_environment};
use deskmesh_mcp::{IpcMcpBackend, core_tool_specs, serve_stdio, serve_streamable_http};
use deskmesh_node::{NodeConfig, NodeService, run_desktop_worker};
use deskmesh_protocol::{
    DeskMeshPaths, IpcRequest, IpcResponse, PROTOCOL_VERSION, PairingCode, PermissionLevel,
    ShellKind,
};
use deskmesh_transport::{
    default_controller_ipc_path, default_node_ipc_path, default_worker_ipc_path, ipc_call,
};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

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
        ipc: Option<String>,
        #[arg(long)]
        no_mdns: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Run as a Windows Service Control Manager (SCM) host delegating GUI calls to a Desktop Worker
        #[arg(long)]
        service: bool,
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
        #[arg(long)]
        ipc: Option<String>,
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
    /// Remove a paired node from the local Controller trust store
    Unpair {
        /// Target node ID or display name
        node: String,
        /// Controller IPC socket/pipe path
        #[arg(long)]
        ipc: Option<String>,
    },
    /// Show live Controller status (if running) or defaults and MCP tools
    Status {
        #[arg(long)]
        ipc: Option<String>,
    },
    /// Invoke a DeskMesh MCP tool once over local Controller IPC (no stdio JSON-RPC handshake needed)
    Call {
        /// MCP tool name (e.g. list_nodes, exec_command, push_file)
        tool: String,
        /// Optional JSON object arguments (defaults to "{}"; pass "-" to read from stdin)
        args: Option<String>,
        #[arg(long)]
        ipc: Option<String>,
    },
    /// List paired DeskMesh nodes via the local Controller daemon
    Nodes {
        /// Print raw JSON instead of a table
        #[arg(long)]
        json: bool,
        #[arg(long)]
        ipc: Option<String>,
    },
    /// Execute a synchronous command on a paired node
    Exec {
        /// Target node ID or display name
        node: String,
        /// Optional working directory on the target node
        #[arg(long)]
        cwd: Option<String>,
        /// Optional timeout in seconds
        #[arg(long)]
        timeout: Option<u64>,
        /// Optional shell interpreter
        #[arg(long, value_enum)]
        shell: Option<CliShell>,
        #[arg(long)]
        ipc: Option<String>,
        /// Command and arguments to run (place after `--`)
        #[arg(trailing_var_arg = true, required = true)]
        command: Vec<String>,
    },
    /// Stream a local file to a paired node over QUIC with SHA-256 verification
    Push {
        /// Target node ID or display name
        node: String,
        /// Local source file path
        local_path: String,
        /// Remote destination file path
        remote_path: String,
        /// Fail if the remote destination already exists
        #[arg(long)]
        no_overwrite: bool,
        #[arg(long)]
        ipc: Option<String>,
    },
    /// Stream a remote file from a paired node to local disk over QUIC
    Pull {
        /// Target node ID or display name
        node: String,
        /// Remote source file path
        remote_path: String,
        /// Local destination file path
        local_path: String,
        /// Fail if the local destination already exists
        #[arg(long)]
        no_overwrite: bool,
        #[arg(long)]
        ipc: Option<String>,
    },
    /// Run the interactive-session Desktop Worker (split-privilege companion for Windows Session 0)
    Worker {
        #[arg(long)]
        ipc: Option<String>,
    },
    /// Manage background service installation guidance and status
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Export the Controller audit log as a Markdown replay report
    Audit {
        #[command(subcommand)]
        action: AuditAction,
    },
    /// Self-update the DeskMesh binary from a local/LAN file or GitHub Releases
    Update {
        /// Local binary path pushed over LAN for offline OTA update
        #[arg(long)]
        from_file: Option<PathBuf>,
        /// Optional expected SHA-256 hex digest when using --from-file
        #[arg(long)]
        sha256: Option<String>,
        /// Download and install the latest (or --tag) release from GitHub Releases
        #[arg(long)]
        from_github: bool,
        /// Check the latest GitHub release tag without installing
        #[arg(long)]
        check: bool,
        /// GitHub repository in owner/name format
        #[arg(long, default_value = "Leonezz/deskmesh")]
        repo: String,
        /// Specific GitHub release tag (e.g. v0.2.0)
        #[arg(long)]
        tag: Option<String>,
        /// Override destination binary path (defaults to current executable)
        #[arg(long)]
        target_bin: Option<PathBuf>,
        /// Restart the local background node service after updating
        #[arg(long)]
        restart_service: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ServiceAction {
    Install {
        /// Request Windows UAC elevation if not already running as Administrator
        #[arg(long)]
        elevate: bool,
    },
    Uninstall,
    Status,
}

#[derive(Debug, Subcommand)]
enum AuditAction {
    Export {
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        output: Option<PathBuf>,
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

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliShell {
    Auto,
    Pwsh,
    Powershell,
    Cmd,
    Sh,
    Bash,
    Direct,
}

impl From<CliShell> for ShellKind {
    fn from(value: CliShell) -> Self {
        match value {
            CliShell::Auto => Self::Auto,
            CliShell::Pwsh => Self::Pwsh,
            CliShell::Powershell => Self::Powershell,
            CliShell::Cmd => Self::Cmd,
            CliShell::Sh => Self::Sh,
            CliShell::Bash => Self::Bash,
            CliShell::Direct => Self::Direct,
        }
    }
}

fn spawn_ctrl_c_watcher(cancel: CancellationToken) {
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            cancel.cancel();
        }
    });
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
            ipc,
            no_mdns,
            data_dir,
            service,
        } => {
            let mut config = NodeConfig {
                node_id: deskmesh_node::derive_node_id(&name),
                display_name: name,
                permission: permission.into(),
                listen_port: port,
                ipc_path: ipc.unwrap_or_else(default_node_ipc_path),
                enable_mdns: !no_mdns,
                data_dir: if service {
                    DeskMeshPaths::system_service_node_data_dir()
                } else {
                    NodeConfig::default().data_dir
                },
            };
            if let Some(dir) = data_dir {
                config.data_dir = dir;
            }

            let ipc_path = config.ipc_path.clone();
            if service {
                service::run_windows_service_host(config, ipc_path)?;
                return Ok(());
            }
            let service = Arc::new(NodeService::start(config)?);
            let code = service.open_pairing_code();
            println!("DeskMesh Node v{PROTOCOL_VERSION} started");
            println!("  Node ID      : {}", service.config().node_id);
            println!(
                "  Fingerprint  : {}",
                service.certificate().fingerprint.short()
            );
            println!("  Listen Addr  : {}", service.local_addr());
            println!("  Local IPC    : {ipc_path}");
            println!("  Permission   : {}", service.config().permission.label());
            println!(
                "  mDNS         : {}",
                if service.config().enable_mdns {
                    MDNS_SERVICE_TYPE
                } else {
                    "disabled"
                }
            );
            println!("  Pairing Code : {code} (valid 180s)");
            println!("Press Ctrl+C to stop.");

            let cancel = CancellationToken::new();
            spawn_ctrl_c_watcher(cancel.clone());

            let ipc_svc = service.clone();
            let ipc_cancel = cancel.clone();
            let ipc_task =
                tokio::spawn(async move { ipc_svc.run_local_ipc(&ipc_path, ipc_cancel).await });

            service.run(cancel).await;
            service.shutdown();
            let _ = ipc_task.await;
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
            println!(
                "  Fingerprint   : {}",
                service.certificate().fingerprint.short()
            );
            println!("  IPC Endpoint  : {}", service.config().ipc_path);
            println!(
                "  mDNS          : {}",
                if service.config().enable_mdns {
                    MDNS_SERVICE_TYPE
                } else {
                    "disabled"
                }
            );
            println!("Press Ctrl+C to stop.");

            let cancel = CancellationToken::new();
            spawn_ctrl_c_watcher(cancel.clone());
            service.run_ipc_server(cancel).await?;
        }
        Command::Mcp {
            transport,
            bind,
            ipc,
        } => {
            let ipc_path = ipc.unwrap_or_else(default_controller_ipc_path);
            let backend = Arc::new(IpcMcpBackend::new(ipc_path));
            match transport {
                CliTransport::Stdio => serve_stdio(backend).await?,
                CliTransport::Http => {
                    let cancel = CancellationToken::new();
                    spawn_ctrl_c_watcher(cancel.clone());
                    serve_streamable_http(bind, backend, cancel).await?;
                }
            }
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
                    println!(
                        "Paired successfully with {} ({}) at {addr}",
                        node.name, node.id
                    );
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
        Command::Unpair { node, ipc } => {
            let ipc_path = ipc.unwrap_or_else(default_controller_ipc_path);
            let req = IpcRequest::UnpairNode { node: node.clone() };
            match ipc_call::<_, IpcResponse>(&ipc_path, &req).await {
                Ok(IpcResponse::Ack) => {
                    println!("Unpaired {node}");
                }
                Ok(IpcResponse::Error { code, message }) => {
                    anyhow::bail!("unpair failed [{code}]: {message}");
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
                    println!(
                        "  Kill Switch  : {}",
                        if emergency_stopped { "ACTIVE" } else { "armed" }
                    );
                }
                _ => {
                    println!("  Daemon       : not running");
                }
            }
            println!("  MCP tools    : {}", core_tool_specs().len());
            for tool in core_tool_specs() {
                let rw = if tool.read_only { "ro" } else { "rw" };
                println!("    - {:<18} [{}] {}", tool.name, rw, tool.description);
            }
        }
        Command::Call { tool, args, ipc } => {
            let ipc_path = ipc.unwrap_or_else(default_controller_ipc_path);
            let code = client::run_call(&ipc_path, &tool, args.as_deref()).await?;
            if code != 0 {
                std::process::exit(code);
            }
        }
        Command::Nodes { json, ipc } => {
            let ipc_path = ipc.unwrap_or_else(default_controller_ipc_path);
            client::run_nodes(&ipc_path, json).await?;
        }
        Command::Exec {
            node,
            cwd,
            timeout,
            shell,
            ipc,
            command,
        } => {
            let ipc_path = ipc.unwrap_or_else(default_controller_ipc_path);
            let code = client::run_exec(
                &ipc_path,
                &node,
                &command,
                cwd,
                timeout,
                shell.map(Into::into),
            )
            .await?;
            if code != 0 {
                std::process::exit(code);
            }
        }
        Command::Push {
            node,
            local_path,
            remote_path,
            no_overwrite,
            ipc,
        } => {
            let ipc_path = ipc.unwrap_or_else(default_controller_ipc_path);
            client::run_push(&ipc_path, &node, &local_path, &remote_path, !no_overwrite).await?;
        }
        Command::Pull {
            node,
            remote_path,
            local_path,
            no_overwrite,
            ipc,
        } => {
            let ipc_path = ipc.unwrap_or_else(default_controller_ipc_path);
            client::run_pull(&ipc_path, &node, &remote_path, &local_path, !no_overwrite).await?;
        }
        Command::Worker { ipc } => {
            let ipc_path = ipc.unwrap_or_else(default_worker_ipc_path);
            println!("DeskMesh Desktop Worker listening at {ipc_path}");
            let gui = Arc::new(LocalGuiEngine::new());
            let cancel = CancellationToken::new();
            spawn_ctrl_c_watcher(cancel.clone());
            run_desktop_worker(&ipc_path, cancel, gui).await?;
        }
        Command::Service { action } => match action {
            ServiceAction::Install { elevate } => {
                service::install_service(elevate)?;
            }
            ServiceAction::Uninstall => {
                service::uninstall_service()?;
            }
            ServiceAction::Status => {
                println!("Environment readiness checks:");
                for item in check_platform_environment() {
                    println!("  [{:?}] {} — {}", item.status, item.title, item.detail);
                }
            }
        },
        Command::Audit { action } => match action {
            AuditAction::Export { data_dir, output } => {
                let dir = data_dir.unwrap_or_else(default_controller_data_dir);
                let log = AuditLog::new(dir.join("audit_log.jsonl"));
                let md = log.export_markdown_report()?;
                if let Some(out_path) = output {
                    std::fs::write(&out_path, md)?;
                    println!("Exported audit replay report to {}", out_path.display());
                } else {
                    print!("{md}");
                }
            }
        },
        Command::Update {
            from_file,
            sha256,
            from_github,
            check,
            repo,
            tag,
            target_bin,
            restart_service,
        } => {
            if check {
                let (latest_tag, asset_url) = update::check_github_latest(&repo).await?;
                println!("Current version : v{PROTOCOL_VERSION}");
                println!("Latest release  : {latest_tag}");
                match asset_url {
                    Some(url) => println!("Platform asset  : {url}"),
                    None => println!(
                        "Platform asset  : not found for {}/{}",
                        std::env::consts::OS,
                        std::env::consts::ARCH
                    ),
                }
                return Ok(());
            }

            let target = match target_bin {
                Some(path) => path,
                None => std::env::current_exe()?,
            };

            if let Some(file_path) = from_file {
                let report = update::apply_binary_update(&file_path, &target, sha256.as_deref())?;
                println!(
                    "Updated {} ({} bytes, sha256:{})",
                    report.target_bin.display(),
                    report.bytes,
                    report.sha256
                );
                if let Some(bak) = report.backup_path {
                    println!("Backup saved at {}", bak.display());
                }
            } else if from_github {
                let (release_tag, report) =
                    update::update_from_github(&repo, tag.as_deref(), &target).await?;
                println!(
                    "Updated {} to {release_tag} ({} bytes, sha256:{})",
                    report.target_bin.display(),
                    report.bytes,
                    report.sha256
                );
                if let Some(bak) = report.backup_path {
                    println!("Backup saved at {}", bak.display());
                }
            } else {
                anyhow::bail!("specify one of --check, --from-file <PATH>, or --from-github");
            }

            if restart_service {
                update::restart_local_service()?;
            }
        }
    }

    Ok(())
}
