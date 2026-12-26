pub mod snapshot;
pub mod worker;

use async_trait::async_trait;
use deskmesh_crypto::{
    FileTrustStore, NodeCertificate, PairingTicket, PeerIdentity, TrustStore,
    generate_pairing_code, unix_now_secs,
};
use deskmesh_discovery::{DiscoveredPeer, DiscoveryBackend, MdnsDiscovery};
use deskmesh_exec::{ExecEngine, ExecRequest, LocalExecEngine, ProcessId, default_shell_name};
use deskmesh_gui::{
    GuardedGuiEngine, GuiEngine, LocalGuiEngine, check_platform_environment,
    is_current_process_elevated, is_gui_available, primary_display_resolution,
};
use deskmesh_protocol::{
    Arch, ControlRequest, ControlResponse, DeskMeshPaths, NodeId, NodeInfo, NodeIpcRequest,
    NodeIpcResponse, NodeLoad, NodeStatus, OsKind, PROTOCOL_VERSION, PairingCode, PermissionLevel,
    TransferDirection,
};
use deskmesh_transport::{
    NodeRequestHandler, QuicNodeServer, TransportConfig, default_node_ipc_path, serve_ipc,
};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use sysinfo::{MINIMUM_CPU_UPDATE_INTERVAL, MemoryRefreshKind, System};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

pub use snapshot::{
    HyperVProvider, ParallelsProvider, ProxmoxProvider, SnapshotCommandSpec, SnapshotError,
    SnapshotManager, SnapshotProvider,
};
pub use worker::{DelegatedGuiEngine, WorkerRequest, WorkerResponse, run_desktop_worker};

/// Default data directory for Node identity and `trusted_peers.json`.
pub fn default_node_data_dir() -> PathBuf {
    DeskMeshPaths::node_data_dir()
}

/// Errors produced by `NodeService`.
#[derive(Debug, Error)]
pub enum NodeError {
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("transport error: {0}")]
    Transport(String),
}

/// Runtime configuration for a DeskMesh Node daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeConfig {
    pub node_id: NodeId,
    pub display_name: String,
    pub permission: PermissionLevel,
    pub listen_port: u16,
    pub ipc_path: String,
    pub enable_mdns: bool,
    pub data_dir: PathBuf,
}

/// Derive a canonical `node-*` identifier from a display name without double-prefixing.
pub fn derive_node_id(name: &str) -> NodeId {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        NodeId::new("node-deskmesh-node")
    } else if trimmed.starts_with("node-") {
        NodeId::new(trimmed)
    } else {
        NodeId::new(format!("node-{trimmed}"))
    }
}

impl Default for NodeConfig {
    fn default() -> Self {
        Self {
            node_id: derive_node_id("deskmesh-node"),
            display_name: "deskmesh-node".to_string(),
            permission: PermissionLevel::TestMode,
            listen_port: deskmesh_discovery::DEFAULT_QUIC_PORT,
            ipc_path: default_node_ipc_path(),
            enable_mdns: true,
            data_dir: default_node_data_dir(),
        }
    }
}

/// Thread-safe emergency stop flag shared between the daemon, IPC, and GPUI shell.
#[derive(Debug, Clone, Default)]
pub struct KillSwitch {
    triggered: Arc<AtomicBool>,
}

impl KillSwitch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn trigger(&self) {
        self.triggered.store(true, Ordering::SeqCst);
    }

    pub fn reset(&self) {
        self.triggered.store(false, Ordering::SeqCst);
    }

    pub fn is_triggered(&self) -> bool {
        self.triggered.load(Ordering::SeqCst)
    }

    pub fn flag(&self) -> Arc<AtomicBool> {
        self.triggered.clone()
    }
}

/// Single source of truth for local Node authorization policy (`PermissionLevel` + `KillSwitch`).
#[derive(Debug, Clone)]
pub struct NodePolicyState {
    permission: Arc<RwLock<PermissionLevel>>,
    kill_switch: KillSwitch,
}

impl NodePolicyState {
    pub fn new(permission: PermissionLevel, kill_switch: KillSwitch) -> Self {
        Self {
            permission: Arc::new(RwLock::new(permission)),
            kill_switch,
        }
    }

    pub fn permission(&self) -> PermissionLevel {
        *self.permission.read()
    }

    pub fn permission_handle(&self) -> Arc<RwLock<PermissionLevel>> {
        self.permission.clone()
    }

    pub fn set_permission(&self, level: PermissionLevel) {
        *self.permission.write() = level;
    }

    pub fn kill_switch(&self) -> &KillSwitch {
        &self.kill_switch
    }
}

/// A single baseline shared by all paired controllers. No periodic background
/// task and no process list, file names, or host network interfaces are read.
#[derive(Default)]
struct LoadSampler {
    system: System,
    previous: Option<(Instant, NodeLoad)>,
}

impl LoadSampler {
    fn sample(&mut self) -> NodeLoad {
        if let Some((at, load)) = self.previous
            && at.elapsed() < MINIMUM_CPU_UPDATE_INTERVAL
        {
            return load;
        }
        self.system.refresh_cpu_usage();
        self.system
            .refresh_memory_specifics(MemoryRefreshKind::new().with_ram());
        let cpu = self.system.global_cpu_usage();
        let warm = self
            .previous
            .is_some_and(|(at, _)| at.elapsed() <= Duration::from_secs(30));
        let load = NodeLoad {
            cpu_tenths_percent: (warm && !self.system.cpus().is_empty() && cpu.is_finite())
                .then(|| (cpu.clamp(0., 100.) * 10.).round() as u16),
            used_memory_bytes: self.system.used_memory(),
            total_memory_bytes: self.system.total_memory(),
            uptime_secs: System::uptime(),
        };
        self.previous = Some((Instant::now(), load));
        load
    }
}

struct NodeRpcHandler {
    node_id: NodeId,
    display_name: String,
    local_addr: SocketAddr,
    policy: NodePolicyState,
    sampler: Arc<Mutex<LoadSampler>>,
    exec: Arc<LocalExecEngine>,
    gui: Arc<GuardedGuiEngine>,
    snapshots: Arc<SnapshotManager>,
}

impl NodeRpcHandler {
    fn current_node_info(&self) -> NodeInfo {
        NodeInfo {
            id: self.node_id.clone(),
            name: self.display_name.clone(),
            os: OsKind::current(),
            arch: Arch::current(),
            status: if self.policy.kill_switch().is_triggered() {
                NodeStatus::Paused
            } else {
                NodeStatus::Online
            },
            permission: self.policy.permission(),
            resolution: primary_display_resolution(),
            address: Some(self.local_addr.to_string()),
            elevated: Some(is_current_process_elevated()),
            gui_available: Some(is_gui_available()),
            shell: Some(default_shell_name().to_string()),
        }
    }
}

#[async_trait]
impl NodeRequestHandler for NodeRpcHandler {
    async fn handle_control(&self, req: ControlRequest) -> ControlResponse {
        match req {
            ControlRequest::Ping => ControlResponse::Pong,
            ControlRequest::Android { .. } => ControlResponse::Error {
                code: "unsupported_platform".into(),
                message: "android_device requires an Android node".into(),
            },
            ControlRequest::GetNodeInfo { include_metrics } => {
                let load = if include_metrics && !self.policy.kill_switch().is_triggered() {
                    let sampler = self.sampler.clone();
                    tokio::task::spawn_blocking(move || sampler.lock().sample())
                        .await
                        .ok()
                } else {
                    None
                };
                let info = self.current_node_info();
                ControlResponse::NodeInfo {
                    load: load.filter(|_| info.status == NodeStatus::Online),
                    info,
                    link: None,
                }
            }
            ControlRequest::TriggerKillSwitch => {
                self.policy.kill_switch().trigger();
                ControlResponse::Ack
            }
            ControlRequest::ResetKillSwitch => {
                self.policy.kill_switch().reset();
                ControlResponse::Ack
            }
            other if self.policy.kill_switch().is_triggered() => {
                let _ = other;
                ControlResponse::Error {
                    code: "kill_switch_active".to_string(),
                    message: "kill switch is active; remote operations are suspended".to_string(),
                }
            }
            ControlRequest::ExecCommand {
                command,
                cwd,
                timeout_secs,
                env,
                shell,
            } => match self
                .exec
                .exec_sync(ExecRequest {
                    command,
                    cwd,
                    timeout_secs,
                    env,
                    use_pty: false,
                    shell: shell.unwrap_or_default(),
                    detached: false,
                    args: Vec::new(),
                })
                .await
            {
                Ok(out) => ControlResponse::CommandResult {
                    exit_code: out.exit_code,
                    stdout: out.stdout,
                    stderr: out.stderr,
                    truncated: out.truncated,
                },
                Err(err) => ControlResponse::Error {
                    code: "exec_error".to_string(),
                    message: err.to_string(),
                },
            },
            ControlRequest::ProcessStart {
                command,
                cwd,
                env,
                shell,
                detached,
                args,
            } => match self
                .exec
                .start(ExecRequest {
                    command,
                    cwd,
                    timeout_secs: None,
                    env,
                    use_pty: false,
                    shell: shell.unwrap_or_default(),
                    detached,
                    args,
                })
                .await
            {
                Ok((pid, os_pid)) => ControlResponse::ProcessStarted {
                    process_id: pid.to_string(),
                    status: deskmesh_protocol::ProcessStatus::Running,
                    pid: os_pid,
                    detached,
                },
                Err(err) => ControlResponse::Error {
                    code: "process_start_error".to_string(),
                    message: err.to_string(),
                },
            },
            ControlRequest::ProcessList => ControlResponse::ProcessListed {
                processes: self.exec.list().await,
            },
            ControlRequest::ProcessPoll {
                process_id,
                since_offset,
            } => match self
                .exec
                .poll(&ProcessId(process_id.clone()), since_offset)
                .await
            {
                Ok((status, output_chunk, next_offset)) => ControlResponse::ProcessPolled {
                    process_id,
                    status,
                    output_chunk,
                    next_offset,
                },
                Err(err) => ControlResponse::Error {
                    code: "process_poll_error".to_string(),
                    message: err.to_string(),
                },
            },
            ControlRequest::ProcessKill { process_id, force } => {
                match self.exec.kill(&ProcessId(process_id.clone()), force).await {
                    Ok(terminated) => ControlResponse::ProcessKilled {
                        process_id,
                        terminated,
                    },
                    Err(err) => ControlResponse::Error {
                        code: "process_kill_error".to_string(),
                        message: err.to_string(),
                    },
                }
            }
            ControlRequest::ScreenObserve { mode, max_width } => {
                match self.gui.observe(mode, max_width).await {
                    Ok(observation) => ControlResponse::Observation { observation },
                    Err(err) => ControlResponse::Error {
                        code: "gui_observe_error".to_string(),
                        message: err.to_string(),
                    },
                }
            }
            ControlRequest::UiAction { action } => match self.gui.perform(action).await {
                Ok(()) => ControlResponse::UiActionDone {
                    ok: true,
                    message: None,
                },
                Err(err) => ControlResponse::Error {
                    code: "gui_action_error".to_string(),
                    message: err.to_string(),
                },
            },
            ControlRequest::RollbackSnapshot {
                provider,
                target,
                snapshot,
            } => match self.snapshots.rollback(&provider, &target, &snapshot).await {
                Ok(output) => ControlResponse::SnapshotRolledBack {
                    provider,
                    target,
                    snapshot,
                    output,
                },
                Err(err) => ControlResponse::Error {
                    code: "snapshot_error".to_string(),
                    message: err.to_string(),
                },
            },
        }
    }

    async fn authorize_file_transfer(
        &self,
        direction: TransferDirection,
        _remote_path: &str,
    ) -> Result<(), String> {
        if self.policy.kill_switch().is_triggered() {
            return Err("emergency stop active; file transfer suspended".to_string());
        }
        if direction == TransferDirection::Push
            && self.policy.permission() == PermissionLevel::ReadOnly
        {
            return Err("permission denied: ReadOnly node cannot accept push_file".to_string());
        }
        Ok(())
    }
}

/// Live Node daemon combining Ed25519 identity, single `FileTrustStore`, `QuicNodeServer`,
/// unified `NodePolicyState`, local management IPC, and mDNS.
pub struct NodeService {
    config: NodeConfig,
    cert: NodeCertificate,
    trust_store: Arc<FileTrustStore>,
    server: Arc<QuicNodeServer>,
    policy: NodePolicyState,
    mdns: Option<MdnsDiscovery>,
}

impl NodeService {
    /// Initialize identity, load trusted peers, bind QUIC server, and optionally start mDNS.
    pub fn start(config: NodeConfig) -> Result<Self, NodeError> {
        Self::start_with_gui(config, Arc::new(LocalGuiEngine::new()))
    }

    /// Initialize a `NodeService` using a custom `GuiEngine` (e.g., `DelegatedGuiEngine` or test mock).
    pub fn start_with_gui(
        config: NodeConfig,
        gui_backend: Arc<dyn GuiEngine>,
    ) -> Result<Self, NodeError> {
        let cert = NodeCertificate::load_or_generate(&config.data_dir, &config.node_id)
            .map_err(|err| NodeError::Crypto(err.to_string()))?;
        let trust_path = config.data_dir.join("trusted_peers.json");
        let trust_store = Arc::new(
            FileTrustStore::load(trust_path).map_err(|err| NodeError::Crypto(err.to_string()))?,
        );

        let bind_addr = SocketAddr::new(
            std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
            config.listen_port,
        );

        let node_identity = PeerIdentity {
            node_id: config.node_id.clone(),
            display_name: config.display_name.clone(),
            fingerprint: cert.fingerprint.clone(),
            os: OsKind::current(),
            arch: Arch::current(),
        };

        let policy = NodePolicyState::new(config.permission, KillSwitch::new());
        let exec = Arc::new(LocalExecEngine::with_shared_permission(
            policy.permission_handle(),
            policy.kill_switch().flag(),
        ));
        let gui = Arc::new(GuardedGuiEngine::with_shared_permission(
            gui_backend,
            policy.permission_handle(),
            policy.kill_switch().flag(),
        ));
        let snapshots = Arc::new(SnapshotManager::with_shared_permission(
            policy.permission_handle(),
            policy.kill_switch().flag(),
        ));

        let transport_cfg = TransportConfig {
            bind_addr,
            ..TransportConfig::default()
        };
        let bound_server =
            QuicNodeServer::bind(&transport_cfg, &cert, node_identity, trust_store.clone())
                .map_err(|err| NodeError::Transport(err.to_string()))?;
        let local_addr = bound_server.local_addr();

        let handler: Arc<dyn NodeRequestHandler> = Arc::new(NodeRpcHandler {
            node_id: config.node_id.clone(),
            display_name: config.display_name.clone(),
            local_addr,
            policy: policy.clone(),
            sampler: Arc::default(),
            exec,
            gui,
            snapshots,
        });
        let server = Arc::new(bound_server.with_handler(handler));

        let mdns = if config.enable_mdns {
            match MdnsDiscovery::new() {
                Ok(discovery) => {
                    let announced = DiscoveredPeer {
                        id: config.node_id.clone(),
                        name: config.display_name.clone(),
                        os: OsKind::current(),
                        arch: Arch::current(),
                        short_fingerprint: cert.fingerprint.short().to_string(),
                        protocol_version: PROTOCOL_VERSION.to_string(),
                        addr: local_addr,
                        addresses: Vec::new(),
                    };
                    if let Err(err) = discovery.advertise(&announced) {
                        warn!(error = %err, "mDNS advertise failed; continuing without multicast");
                    }
                    Some(discovery)
                }
                Err(err) => {
                    warn!(error = %err, "mDNS unavailable; continuing without multicast");
                    None
                }
            }
        } else {
            None
        };

        Ok(Self {
            config,
            cert,
            trust_store,
            server,
            policy,
            mdns,
        })
    }

    pub fn config(&self) -> &NodeConfig {
        &self.config
    }

    pub fn certificate(&self) -> &NodeCertificate {
        &self.cert
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.server.local_addr()
    }

    pub fn trust_store(&self) -> &FileTrustStore {
        self.trust_store.as_ref()
    }

    pub fn kill_switch(&self) -> &KillSwitch {
        self.policy.kill_switch()
    }

    pub fn permission(&self) -> PermissionLevel {
        self.policy.permission()
    }

    /// Update the local permission tier atomically across RPC, exec, GUI, snapshots, and transfers.
    pub fn set_permission(&self, level: PermissionLevel) {
        self.policy.set_permission(level);
        info!(node_id = %self.config.node_id, permission = level.label(), "updated local node permission");
    }

    pub fn server(&self) -> Arc<QuicNodeServer> {
        self.server.clone()
    }

    pub fn current_node_info(&self) -> NodeInfo {
        NodeInfo {
            id: self.config.node_id.clone(),
            name: self.config.display_name.clone(),
            os: OsKind::current(),
            arch: Arch::current(),
            status: if self.policy.kill_switch().is_triggered() {
                NodeStatus::Paused
            } else {
                NodeStatus::Online
            },
            permission: self.policy.permission(),
            resolution: primary_display_resolution(),
            address: Some(self.server.local_addr().to_string()),
            elevated: Some(is_current_process_elevated()),
            gui_available: Some(is_gui_available()),
            shell: Some(default_shell_name().to_string()),
        }
    }

    /// Generate and activate a fresh 6-digit SPAKE2 pairing code.
    pub fn open_pairing_code(&self) -> PairingCode {
        let code = generate_pairing_code();
        let ticket = PairingTicket::new(code.clone(), unix_now_secs());
        self.server.set_pairing_ticket(ticket);
        info!(node_id = %self.config.node_id, code = %code, "activated 6-digit pairing code");
        code
    }

    /// Handle a local management IPC request from CLI or GPUI.
    pub fn handle_local_ipc(&self, req: NodeIpcRequest) -> NodeIpcResponse {
        match req {
            NodeIpcRequest::GetNodeStatus => {
                let active = self.server.active_pairing_ticket(unix_now_secs());
                let paired_count = self.trust_store.list_peers().map(|p| p.len()).unwrap_or(0);
                NodeIpcResponse::NodeStatus {
                    info: self.current_node_info(),
                    fingerprint_short: self.cert.fingerprint.short().to_string(),
                    pairing_code: active.as_ref().map(|(c, _)| c.to_string()),
                    pairing_expires_at: active.map(|(_, exp)| exp),
                    kill_switch_active: self.policy.kill_switch().is_triggered(),
                    paired_count,
                    pid: Some(std::process::id()),
                }
            }
            NodeIpcRequest::RegeneratePairingCode => {
                let code = generate_pairing_code();
                let ticket = PairingTicket::new(code.clone(), unix_now_secs());
                let expires_at_unix_secs = ticket.expires_at_unix_secs;
                self.server.set_pairing_ticket(ticket);
                NodeIpcResponse::PairingCode {
                    code: code.to_string(),
                    expires_at_unix_secs,
                }
            }
            NodeIpcRequest::SetPermission { level } => {
                self.set_permission(level);
                NodeIpcResponse::Ack
            }
            NodeIpcRequest::SetKillSwitch { active } => {
                if active {
                    self.policy.kill_switch().trigger();
                } else {
                    self.policy.kill_switch().reset();
                }
                NodeIpcResponse::Ack
            }
            NodeIpcRequest::HealthCheck => NodeIpcResponse::Health {
                items: check_platform_environment(),
            },
        }
    }

    /// Serve local Node management IPC until cancelled.
    pub async fn run_local_ipc(
        self: Arc<Self>,
        ipc_path: &str,
        cancel: CancellationToken,
    ) -> Result<(), NodeError> {
        serve_ipc(ipc_path, cancel, move |req: NodeIpcRequest| {
            let svc = self.clone();
            async move { svc.handle_local_ipc(req) }
        })
        .await
        .map_err(|err| NodeError::Transport(err.to_string()))
    }

    /// Run the QUIC server accept loop until cancelled or closed.
    pub async fn run(&self, cancel: CancellationToken) {
        self.server.run(cancel).await;
    }

    /// Stop advertising and shut down the QUIC server.
    pub fn shutdown(&self) {
        if let Some(mdns) = &self.mdns {
            let _ = mdns.stop_advertising();
        }
        self.server.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_switch_triggers_and_resets_across_clones() {
        let ks = KillSwitch::new();
        let cloned = ks.clone();

        assert!(!ks.is_triggered());
        ks.trigger();
        assert!(cloned.is_triggered());
        cloned.reset();
        assert!(!ks.is_triggered());
    }

    #[tokio::test]
    async fn local_ipc_updates_permission_pairing_and_kill_switch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let svc = NodeService::start(NodeConfig {
            node_id: NodeId::new("node-ipc-test"),
            display_name: "ipc-node".to_string(),
            permission: PermissionLevel::TestMode,
            listen_port: 0,
            ipc_path: dir.path().join("node.sock").to_string_lossy().into_owned(),
            enable_mdns: false,
            data_dir: dir.path().to_path_buf(),
        })
        .expect("start node");

        assert!(matches!(
            svc.handle_local_ipc(NodeIpcRequest::SetPermission {
                level: PermissionLevel::ReadOnly
            }),
            NodeIpcResponse::Ack
        ));
        assert_eq!(svc.permission(), PermissionLevel::ReadOnly);

        let code = match svc.handle_local_ipc(NodeIpcRequest::RegeneratePairingCode) {
            NodeIpcResponse::PairingCode { code, .. } => code,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(code.len(), 6);

        let _ = svc.handle_local_ipc(NodeIpcRequest::SetKillSwitch { active: true });
        match svc.handle_local_ipc(NodeIpcRequest::GetNodeStatus) {
            NodeIpcResponse::NodeStatus {
                info,
                pairing_code,
                kill_switch_active,
                ..
            } => {
                assert_eq!(info.permission, PermissionLevel::ReadOnly);
                assert_eq!(info.status, NodeStatus::Paused);
                assert_eq!(pairing_code.as_deref(), Some(code.as_str()));
                assert!(kill_switch_active);
            }
            other => panic!("unexpected status: {other:?}"),
        }

        svc.shutdown();
    }

    #[test]
    fn default_node_id_matches_cli_derivation() {
        assert_eq!(
            NodeConfig::default().node_id,
            derive_node_id("deskmesh-node")
        );
        assert_eq!(
            derive_node_id("deskmesh-node"),
            NodeId::new("node-deskmesh-node")
        );
        assert_eq!(derive_node_id("node-lab-1"), NodeId::new("node-lab-1"));
        assert_eq!(derive_node_id("  "), NodeId::new("node-deskmesh-node"));
    }
}
