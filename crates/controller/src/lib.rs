pub mod audit;

pub use audit::{AuditEntry, AuditLog};

use deskmesh_crypto::{FileTrustStore, NodeCertificate, PeerIdentity, TrustStore, TrustedPeer};
use deskmesh_discovery::{
    DiscoveredPeer, DiscoveryBackend, DiscoveryEvent, ManualDiscovery, MdnsDiscovery,
};
use deskmesh_protocol::{
    AndroidOperation, Arch, ControlRequest, ControlResponse, DeskMeshPaths, IpcRequest,
    IpcResponse, NodeId, NodeInfo, NodeStatus, ObserveMode, OsKind, PROTOCOL_VERSION, PairingCode,
    PermissionLevel, UiAction,
};
use deskmesh_transport::{
    ControlSession, QuicClient, TransportError, default_controller_ipc_path, serve_ipc,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// Default data directory for Controller identity and `trusted_peers.json`.
pub fn default_controller_data_dir() -> PathBuf {
    DeskMeshPaths::controller_data_dir()
}

/// Runtime configuration for a DeskMesh Controller daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerConfig {
    pub controller_id: NodeId,
    pub display_name: String,
    pub ipc_path: String,
    pub enable_mdns: bool,
    pub data_dir: PathBuf,
}

impl Default for ControllerConfig {
    fn default() -> Self {
        Self {
            controller_id: NodeId::new("controller-local"),
            display_name: "deskmesh-controller".to_string(),
            ipc_path: default_controller_ipc_path(),
            enable_mdns: true,
            data_dir: default_controller_data_dir(),
        }
    }
}

/// Errors produced by `ControllerService`.
#[derive(Debug, Error)]
pub enum ControllerError {
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("discovery error: {0}")]
    Discovery(String),
    #[error("transport error: {0}")]
    Transport(String),
    #[error("invalid argument: {0}")]
    InvalidArg(String),
    #[error("node not found: {0}")]
    NodeNotFound(String),
}

/// In-memory registry tracking paired nodes and unauthenticated LAN discoveries.
#[derive(Debug, Default, Clone)]
pub struct NodeRegistry {
    paired: BTreeMap<String, NodeInfo>,
    discovered: BTreeMap<String, DiscoveredPeer>,
    emergency_stopped: bool,
}

impl NodeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert_paired(&mut self, mut info: NodeInfo) {
        if self.emergency_stopped && info.status == NodeStatus::Online {
            info.status = NodeStatus::Paused;
        }
        self.paired.insert(info.id.as_str().to_string(), info);
    }

    pub fn upsert_discovered(&mut self, peer: DiscoveredPeer) {
        self.discovered.insert(peer.id.as_str().to_string(), peer);
    }

    pub fn remove_discovered(&mut self, node_id: &NodeId) {
        self.discovered.remove(node_id.as_str());
    }

    pub fn remove_paired(&mut self, node_id: &NodeId) -> Option<NodeInfo> {
        self.paired.remove(node_id.as_str())
    }

    pub fn get_paired(&self, node: &str) -> Option<NodeInfo> {
        self.paired
            .get(node)
            .cloned()
            .or_else(|| self.paired.values().find(|n| n.name == node).cloned())
    }

    pub fn list_paired(&self) -> Vec<NodeInfo> {
        self.paired.values().cloned().collect()
    }

    pub fn list_discovered(&self) -> Vec<DiscoveredPeer> {
        self.discovered.values().cloned().collect()
    }

    pub fn is_emergency_stopped(&self) -> bool {
        self.emergency_stopped
    }

    pub fn set_emergency_stop(&mut self, active: bool) {
        self.emergency_stopped = active;
        for node in self.paired.values_mut() {
            if active && node.status == NodeStatus::Online {
                node.status = NodeStatus::Paused;
            } else if !active && node.status == NodeStatus::Paused {
                node.status = NodeStatus::Online;
            }
        }
    }
}

// Until connected, use the least permissive TV mode. The TV always enforces it.
fn initial_permission(os: OsKind) -> PermissionLevel {
    if os == OsKind::Android {
        PermissionLevel::ReadOnly
    } else {
        PermissionLevel::TestMode
    }
}

/// Pre-extracted metadata for the unified IPC audit middleware.
struct AuditContext {
    action: &'static str,
    node: Option<String>,
    base_detail: String,
}

impl AuditContext {
    fn from_request(req: &IpcRequest) -> Option<Self> {
        match req {
            IpcRequest::PairNode { addr, .. } => Some(Self {
                action: "pair_node",
                node: Some(addr.clone()),
                base_detail: format!("addr={addr}"),
            }),
            IpcRequest::UnpairNode { node } => Some(Self {
                action: "unpair_node",
                node: Some(node.clone()),
                base_detail: format!("unpaired {node}"),
            }),
            IpcRequest::SetEmergencyStop { active } => Some(Self {
                action: "set_emergency_stop",
                node: None,
                base_detail: if *active { "activated" } else { "cleared" }.to_string(),
            }),
            IpcRequest::PushFile {
                node,
                local_path,
                remote_path,
                ..
            } => Some(Self {
                action: "push_file",
                node: Some(node.clone()),
                base_detail: format!("{local_path} -> {remote_path}"),
            }),
            IpcRequest::PullFile {
                node,
                remote_path,
                local_path,
                ..
            } => Some(Self {
                action: "pull_file",
                node: Some(node.clone()),
                base_detail: format!("{remote_path} -> {local_path}"),
            }),
            IpcRequest::ForwardControl { node, request } => match request {
                ControlRequest::ExecCommand { command, .. } => Some(Self {
                    action: "exec_command",
                    node: Some(node.clone()),
                    base_detail: truncate_summary(command, 120),
                }),
                ControlRequest::ProcessStart { command, .. } => Some(Self {
                    action: "process_start",
                    node: Some(node.clone()),
                    base_detail: truncate_summary(command, 120),
                }),
                ControlRequest::ProcessKill { process_id, force } => Some(Self {
                    action: "process_kill",
                    node: Some(node.clone()),
                    base_detail: format!("pid={process_id} force={force}"),
                }),
                ControlRequest::ScreenObserve { mode, max_width } => Some(Self {
                    action: "screen_observe",
                    node: Some(node.clone()),
                    base_detail: format!(
                        "mode={} max_width={}",
                        match mode {
                            ObserveMode::Image => "image",
                            ObserveMode::Tree => "tree",
                            ObserveMode::TreeAndImage => "tree_and_image",
                        },
                        max_width.map_or_else(|| "auto".to_string(), |w| w.to_string())
                    ),
                }),
                ControlRequest::UiAction { action } => Some(Self {
                    action: "ui_action",
                    node: Some(node.clone()),
                    base_detail: summarize_ui_action(action),
                }),
                ControlRequest::Android { operation } => Some(Self {
                    action: "android_device",
                    node: Some(node.clone()),
                    base_detail: match operation {
                        AndroidOperation::Status => "status".into(),
                        AndroidOperation::Diagnostics => "diagnostics".into(),
                        AndroidOperation::ListApps { include_system } => {
                            format!("list_apps include_system={include_system}")
                        }
                        AndroidOperation::LaunchApp { package } => {
                            format!("launch_app {}", truncate_summary(package, 160))
                        }
                        AndroidOperation::StopApp { package } => {
                            format!("stop_app {}", truncate_summary(package, 160))
                        }
                        AndroidOperation::RestartApp { package } => {
                            format!("restart_app {}", truncate_summary(package, 160))
                        }
                        AndroidOperation::InstallApk { path } => {
                            format!("install_apk {}", truncate_summary(path, 160))
                        }
                    },
                }),
                ControlRequest::RollbackSnapshot {
                    provider,
                    target,
                    snapshot,
                } => Some(Self {
                    action: "rollback_snapshot",
                    node: Some(node.clone()),
                    base_detail: format!("{provider}:{target}@{snapshot}"),
                }),
                ControlRequest::Ping
                | ControlRequest::GetNodeInfo { .. }
                | ControlRequest::TriggerKillSwitch
                | ControlRequest::ResetKillSwitch
                | ControlRequest::ProcessList
                | ControlRequest::ProcessPoll { .. } => None,
            },
            IpcRequest::GetControllerStatus
            | IpcRequest::ListNodes
            | IpcRequest::ListDiscovered
            | IpcRequest::AddManualPeer { .. } => None,
        }
    }

    fn finalize(self, resp: &IpcResponse) -> (String, Option<String>, bool, String) {
        let ok = ipc_response_ok(resp);
        let (node, detail) = match resp {
            IpcResponse::Paired { node } => (
                Some(node.name.clone()),
                format!(
                    "paired {} @ {}",
                    node.id,
                    node.address.as_deref().unwrap_or("-")
                ),
            ),
            IpcResponse::FileTransferred { result } => (
                self.node,
                format!("{} ({} bytes)", self.base_detail, result.bytes_transferred),
            ),
            IpcResponse::Control {
                response: ControlResponse::CommandResult { exit_code, .. },
            } => (
                self.node,
                format!("{} (exit {exit_code})", self.base_detail),
            ),
            IpcResponse::Control {
                response: ControlResponse::ProcessStarted { process_id, .. },
            } => (
                self.node,
                format!("{} (pid={process_id})", self.base_detail),
            ),
            IpcResponse::Control {
                response: ControlResponse::Observation { observation },
            } => (
                self.node,
                format!(
                    "{} -> {}x{}",
                    self.base_detail, observation.width, observation.height
                ),
            ),
            _ if ok => (self.node, self.base_detail),
            _ => (
                self.node,
                format!("{} ({})", self.base_detail, ipc_error_summary(resp)),
            ),
        };
        (self.action.to_string(), node, ok, detail)
    }
}

/// Live Controller service managing discovery, pairing, single trust store, pooled QUIC client,
/// audit middleware, and local IPC.
pub struct ControllerService {
    config: ControllerConfig,
    cert: NodeCertificate,
    identity: PeerIdentity,
    trust_store: Arc<FileTrustStore>,
    quic_client: QuicClient,
    registry: Arc<RwLock<NodeRegistry>>,
    sessions: Arc<RwLock<BTreeMap<String, ControlSession>>>,
    mdns: Option<Arc<MdnsDiscovery>>,
    manual: Arc<ManualDiscovery>,
    audit: AuditLog,
}

impl ControllerService {
    pub fn start(config: ControllerConfig) -> Result<Self, ControllerError> {
        let cert = NodeCertificate::load_or_generate(&config.data_dir, &config.controller_id)
            .map_err(|err| ControllerError::Crypto(err.to_string()))?;
        let trust_store = Arc::new(
            FileTrustStore::load(config.data_dir.join("trusted_peers.json"))
                .map_err(|err| ControllerError::Crypto(err.to_string()))?,
        );
        let quic_client = QuicClient::with_defaults(cert.clone())
            .map_err(|err| ControllerError::Transport(err.to_string()))?;

        let identity = PeerIdentity {
            node_id: config.controller_id.clone(),
            display_name: config.display_name.clone(),
            fingerprint: cert.fingerprint.clone(),
            os: OsKind::current(),
            arch: Arch::current(),
        };

        let mut registry = NodeRegistry::new();
        for peer in trust_store
            .list_peers()
            .map_err(|err| ControllerError::Crypto(err.to_string()))?
        {
            registry.upsert_paired(NodeInfo {
                id: peer.node_id,
                name: peer.display_name,
                os: peer.os,
                arch: peer.arch,
                status: NodeStatus::Offline,
                permission: initial_permission(peer.os),
                resolution: None,
                address: None,
                elevated: None,
                gui_available: None,
                shell: None,
            });
        }

        let mdns = if config.enable_mdns {
            match MdnsDiscovery::new() {
                Ok(d) => Some(Arc::new(d)),
                Err(err) => {
                    warn!(error = %err, "mDNS browse unavailable; manual peer mode still works");
                    None
                }
            }
        } else {
            None
        };

        let audit = AuditLog::new(config.data_dir.join("audit_log.jsonl"));

        Ok(Self {
            config,
            cert,
            identity,
            trust_store,
            quic_client,
            registry: Arc::new(RwLock::new(registry)),
            sessions: Arc::new(RwLock::new(BTreeMap::new())),
            mdns,
            manual: Arc::new(ManualDiscovery::new()),
            audit,
        })
    }

    pub fn config(&self) -> &ControllerConfig {
        &self.config
    }

    pub fn certificate(&self) -> &NodeCertificate {
        &self.cert
    }

    pub fn registry(&self) -> Arc<RwLock<NodeRegistry>> {
        self.registry.clone()
    }

    pub fn audit_log(&self) -> &AuditLog {
        &self.audit
    }

    /// Poll both mDNS and manual discovery queues into `NodeRegistry`.
    pub async fn poll_discovery(&self) {
        let mut events = Vec::new();
        if let Some(mdns) = &self.mdns
            && let Ok(mut found) = mdns.poll_events()
        {
            events.append(&mut found);
        }
        if let Ok(mut manual_events) = self.manual.poll_events() {
            events.append(&mut manual_events);
        }

        if events.is_empty() {
            return;
        }

        let mut stale_sessions = Vec::new();
        {
            let mut reg = self.registry.write().await;
            for event in events {
                match event {
                    DiscoveryEvent::PeerFound(peer) => {
                        if let Some(mut existing) = reg.get_paired(peer.id.as_str()) {
                            existing.address = Some(peer.addr.to_string());
                            existing.status = NodeStatus::Online;
                            reg.upsert_paired(existing);
                        } else if !peer.short_fingerprint.is_empty()
                            && let Ok(trusted) = self.trust_store.list_peers()
                        {
                            let matches: Vec<TrustedPeer> = trusted
                                .into_iter()
                                .filter(|tp| tp.fingerprint.short() == peer.short_fingerprint)
                                .collect();
                            if matches.len() == 1 && matches[0].node_id != peer.id {
                                let old_peer = &matches[0];
                                let migrated = TrustedPeer {
                                    node_id: peer.id.clone(),
                                    display_name: peer.name.clone(),
                                    ..old_peer.clone()
                                };
                                if self.trust_store.save_peer(migrated).is_ok() {
                                    let old_info = reg.remove_paired(&old_peer.node_id);
                                    stale_sessions.push(old_peer.node_id.as_str().to_string());
                                    reg.upsert_paired(NodeInfo {
                                        id: peer.id.clone(),
                                        name: peer.name.clone(),
                                        os: peer.os,
                                        arch: peer.arch,
                                        status: NodeStatus::Online,
                                        permission: old_info
                                            .as_ref()
                                            .map(|n| n.permission)
                                            .unwrap_or_else(|| initial_permission(peer.os)),
                                        resolution: old_info.and_then(|n| n.resolution),
                                        address: Some(peer.addr.to_string()),
                                        elevated: None,
                                        gui_available: None,
                                        shell: None,
                                    });
                                    info!(
                                        old_node_id = %old_peer.node_id,
                                        new_node_id = %peer.id,
                                        fp = %peer.short_fingerprint,
                                        "migrated paired node id by certificate fingerprint"
                                    );
                                }
                            }
                        }
                        reg.upsert_discovered(peer);
                    }
                    DiscoveryEvent::PeerLost(id) => {
                        reg.remove_discovered(&id);
                        if let Some(node) = reg.paired.get_mut(id.as_str())
                            && node.os == OsKind::Android
                        {
                            node.status = NodeStatus::Offline;
                        }
                    }
                }
            }
        }
        if !stale_sessions.is_empty() {
            let mut sessions = self.sessions.write().await;
            for old_id in stale_sessions {
                sessions.remove(&old_id);
            }
        }
    }

    async fn prune_stale_paired_ids(&self) {
        let Ok(trusted) = self.trust_store.list_peers() else {
            return;
        };
        let keep: std::collections::HashSet<String> = trusted
            .into_iter()
            .map(|tp| tp.node_id.as_str().to_string())
            .collect();
        let removed_ids: Vec<String> = {
            let mut reg = self.registry.write().await;
            let stale: Vec<NodeId> = reg
                .paired
                .keys()
                .filter(|id| !keep.contains(*id))
                .map(|id| NodeId::new(id.clone()))
                .collect();
            let mut out = Vec::with_capacity(stale.len());
            for id in stale {
                reg.remove_paired(&id);
                out.push(id.as_str().to_string());
            }
            out
        };
        if !removed_ids.is_empty() {
            let mut sessions = self.sessions.write().await;
            for id in removed_ids {
                sessions.remove(&id);
            }
        }
    }

    /// Remove a paired node from the trust store, registry, and live session pool.
    pub async fn unpair_node(&self, node: &str) -> Result<NodeInfo, ControllerError> {
        let info = self
            .registry
            .read()
            .await
            .get_paired(node)
            .ok_or_else(|| ControllerError::NodeNotFound(node.to_string()))?;
        self.trust_store
            .remove_peer(&info.id)
            .map_err(|err| ControllerError::Crypto(err.to_string()))?;
        self.registry.write().await.remove_paired(&info.id);
        self.sessions.write().await.remove(info.id.as_str());
        info!(node_id = %info.id, "controller unpaired node");
        Ok(info)
    }

    /// Pair with a remote node over QUIC SPAKE2 and record it in `trusted_peers.json` + registry.
    pub async fn pair_node(
        &self,
        addr_str: &str,
        code_str: &str,
    ) -> Result<NodeInfo, ControllerError> {
        let addr: SocketAddr = addr_str.parse().map_err(|err| {
            ControllerError::InvalidArg(format!("invalid addr '{addr_str}': {err}"))
        })?;
        let code = PairingCode::new(code_str)
            .map_err(|err| ControllerError::InvalidArg(err.to_string()))?;

        let paired = self
            .quic_client
            .pair_with_node(addr, &code, &self.identity, self.trust_store.as_ref())
            .await
            .map_err(|err| ControllerError::Transport(err.to_string()))?;

        let mut info = NodeInfo {
            id: paired.node_id,
            name: paired.display_name,
            os: paired.os,
            arch: paired.arch,
            status: NodeStatus::Online,
            permission: initial_permission(paired.os),
            resolution: None,
            address: Some(addr.to_string()),
            elevated: None,
            gui_available: None,
            shell: None,
        };

        self.prune_stale_paired_ids().await;
        self.registry.write().await.upsert_paired(info.clone());
        // TV permissions belong to the current local session. Pairing is still
        // successful if the TV closes it before we can fetch its metadata.
        if info.os == OsKind::Android {
            self.evict_session(info.id.as_str()).await;
            let _ = tokio::time::timeout(
                Duration::from_secs(4),
                self.ensure_session(info.id.as_str()),
            )
            .await;
            if let Some(current) = self.registry.read().await.get_paired(info.id.as_str()) {
                info = current;
            }
        }
        info!(node_id = %info.id, addr = %addr, "controller paired node");
        Ok(info)
    }

    /// Return a live pinned-mTLS `ControlSession` for `node`, reusing open connections without an
    /// extra ping RTT.
    pub async fn ensure_session(&self, node: &str) -> Result<ControlSession, ControllerError> {
        let node_info = self
            .registry
            .read()
            .await
            .get_paired(node)
            .ok_or_else(|| ControllerError::NodeNotFound(node.to_string()))?;

        if let Some(session) = self
            .sessions
            .read()
            .await
            .get(node_info.id.as_str())
            .cloned()
            && session.is_open()
        {
            return Ok(session);
        }

        let addr_str = node_info.address.ok_or_else(|| {
            ControllerError::NodeNotFound(format!("node '{}' has no known address", node_info.name))
        })?;
        let addr: SocketAddr = addr_str.parse().map_err(|err| {
            ControllerError::InvalidArg(format!("invalid node addr '{addr_str}': {err}"))
        })?;

        let session = self
            .quic_client
            .connect_with_reconnect(
                addr,
                self.trust_store.clone(),
                3,
                Duration::from_millis(150),
            )
            .await
            .map_err(|err| ControllerError::Transport(err.to_string()))?;

        if node_info.os == OsKind::Android {
            let live = tokio::time::timeout(Duration::from_secs(3), session.get_node_info())
                .await
                .map_err(|_| ControllerError::Transport("TV metadata timed out".into()))?
                .map_err(|err| ControllerError::Transport(err.to_string()))?;
            if live.id != node_info.id || live.os != OsKind::Android {
                return Err(ControllerError::Transport("Unexpected TV identity".into()));
            }
            let mut registry = self.registry.write().await;
            if let Some(mut node) = registry.get_paired(node_info.id.as_str()) {
                node.resolution = live.resolution;
                node.permission = live.permission;
                node.status = live.status;
                node.elevated = live.elevated;
                node.gui_available = live.gui_available;
                node.shell = live.shell;
                registry.upsert_paired(node);
            }
        }
        self.sessions
            .write()
            .await
            .insert(node_info.id.as_str().to_string(), session.clone());
        Ok(session)
    }

    async fn evict_session(&self, node: &str) {
        let id = self
            .registry
            .read()
            .await
            .get_paired(node)
            .map(|n| n.id.as_str().to_string());
        if let Some(id) = id {
            self.sessions.write().await.remove(&id);
        }
    }

    /// Handle a single `IpcRequest` wrapped with the unified audit-logging middleware.
    pub async fn handle_ipc(&self, req: IpcRequest) -> IpcResponse {
        let audit_ctx = AuditContext::from_request(&req);
        let resp = self.dispatch_ipc(req).await;
        if let Some(ctx) = audit_ctx {
            let (action, node, ok, detail) = ctx.finalize(&resp);
            self.audit.record_async(action, node, ok, detail).await;
        }
        resp
    }

    async fn dispatch_ipc(&self, req: IpcRequest) -> IpcResponse {
        // Cover nodes without a live QUIC session when the stop was broadcast.
        if matches!(
            &req,
            IpcRequest::ForwardControl { .. }
                | IpcRequest::PushFile { .. }
                | IpcRequest::PullFile { .. }
        ) && self.registry.read().await.is_emergency_stopped()
        {
            return emergency_stop_error();
        }
        match req {
            IpcRequest::GetControllerStatus => {
                let reg = self.registry.read().await;
                IpcResponse::ControllerStatus {
                    protocol_version: PROTOCOL_VERSION.to_string(),
                    controller_id: self.config.controller_id.clone(),
                    fingerprint_short: self.cert.fingerprint.short().to_string(),
                    paired_count: reg.list_paired().len(),
                    discovered_count: reg.list_discovered().len(),
                    emergency_stopped: reg.is_emergency_stopped(),
                    ipc_path: self.config.ipc_path.clone(),
                    pid: Some(std::process::id()),
                }
            }
            IpcRequest::ListNodes => IpcResponse::Nodes {
                nodes: self.registry.read().await.list_paired(),
            },
            IpcRequest::ListDiscovered => IpcResponse::Discovered {
                peers: self.registry.read().await.list_discovered(),
            },
            IpcRequest::AddManualPeer { peer } => {
                if let Err(err) = self.manual.add_peer(peer) {
                    return IpcResponse::Error {
                        code: "discovery_error".to_string(),
                        message: err.to_string(),
                    };
                }
                self.poll_discovery().await;
                IpcResponse::Ack
            }
            IpcRequest::PairNode { addr, code } => match self.pair_node(&addr, &code).await {
                Ok(node) => IpcResponse::Paired { node },
                Err(err) => IpcResponse::Error {
                    code: "pair_failed".to_string(),
                    message: err.to_string(),
                },
            },
            IpcRequest::UnpairNode { node } => match self.unpair_node(&node).await {
                Ok(_) => IpcResponse::Ack,
                Err(err) => IpcResponse::Error {
                    code: "unpair_failed".to_string(),
                    message: err.to_string(),
                },
            },
            IpcRequest::SetEmergencyStop { active } => {
                self.registry.write().await.set_emergency_stop(active);
                let sessions: Vec<ControlSession> =
                    self.sessions.read().await.values().cloned().collect();
                let rpc = if active {
                    ControlRequest::TriggerKillSwitch
                } else {
                    ControlRequest::ResetKillSwitch
                };
                for session in sessions {
                    let _ = session.request(&rpc).await;
                }
                IpcResponse::Ack
            }
            IpcRequest::ForwardControl { node, request } => {
                if matches!(
                    request,
                    ControlRequest::GetNodeInfo {
                        include_metrics: true
                    }
                ) {
                    // A desktop client can leave the page while the IPC handler is
                    // still connecting. Bound retries here as well as in the client.
                    return tokio::time::timeout(
                        Duration::from_secs(4),
                        self.forward_control(&node, request),
                    )
                    .await
                    .unwrap_or_else(|_| IpcResponse::Error {
                        code: "monitor_timeout".into(),
                        message: "Node did not respond in time".into(),
                    });
                }
                self.forward_control(&node, request).await
            }
            IpcRequest::PushFile {
                node,
                local_path,
                remote_path,
                overwrite,
            } => {
                self.forward_transfer(&node, true, local_path, remote_path, overwrite)
                    .await
            }
            IpcRequest::PullFile {
                node,
                remote_path,
                local_path,
                overwrite,
            } => {
                self.forward_transfer(&node, false, local_path, remote_path, overwrite)
                    .await
            }
        }
    }

    async fn forward_transfer(
        &self,
        node: &str,
        is_push: bool,
        local_path: String,
        remote_path: String,
        overwrite: bool,
    ) -> IpcResponse {
        let session = match self.ensure_session(node).await {
            Ok(s) => s,
            Err(err) => {
                return IpcResponse::Error {
                    code: "connect_failed".to_string(),
                    message: err.to_string(),
                };
            }
        };

        let result = if is_push {
            session
                .push_file(Path::new(&local_path), &remote_path, overwrite)
                .await
        } else {
            session
                .pull_file(&remote_path, Path::new(&local_path), overwrite)
                .await
        };

        match result {
            Ok(result) => IpcResponse::FileTransferred { result },
            Err(err) => IpcResponse::Error {
                code: if is_push {
                    "push_failed"
                } else {
                    "pull_failed"
                }
                .to_string(),
                message: err.to_string(),
            },
        }
    }

    async fn forward_control(&self, node: &str, req: ControlRequest) -> IpcResponse {
        let tv_query = matches!(
            &req,
            ControlRequest::Android {
                operation: AndroidOperation::Status
                    | AndroidOperation::Diagnostics
                    | AndroidOperation::ListApps { .. },
            }
        );
        let mut retried = false;
        loop {
            let session = match self.ensure_session(node).await {
                Ok(session) => session,
                Err(err) => {
                    return IpcResponse::Error {
                        code: "connect_failed".to_string(),
                        message: err.to_string(),
                    };
                }
            };
            if retried && self.registry.read().await.is_emergency_stopped() {
                return emergency_stop_error();
            }
            match session.request(&req).await {
                Ok(response) => return IpcResponse::Control { response },
                // Opening the stream failed before sending the request.
                Err(TransportError::Disconnected(_)) if !retried => self.evict_session(node).await,
                // Replacing a running APK can drop the connection while reading a reply.
                // Retry only TV queries, since an action may have already run.
                Err(TransportError::Stream(_)) if !retried && tv_query && !session.is_open() => {}
                Err(err) => {
                    return IpcResponse::Error {
                        code: "rpc_failed".to_string(),
                        message: err.to_string(),
                    };
                }
            }
            retried = true;
        }
    }

    /// Run background discovery polling + local IPC server until cancelled.
    pub async fn run_ipc_server(
        self: Arc<Self>,
        cancel: CancellationToken,
    ) -> Result<(), ControllerError> {
        let poller = self.clone();
        let poll_cancel = cancel.clone();
        let poll_task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(1));
            loop {
                tokio::select! {
                    _ = poll_cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        poller.poll_discovery().await;
                    }
                }
            }
        });

        let ipc_path = self.config.ipc_path.clone();
        let handler_svc = self.clone();
        let res = serve_ipc(&ipc_path, cancel, move |req: IpcRequest| {
            let svc = handler_svc.clone();
            async move { svc.handle_ipc(req).await }
        })
        .await
        .map_err(|err| ControllerError::Transport(err.to_string()));

        let _ = poll_task.await;
        self.quic_client.close();
        res
    }
}

fn emergency_stop_error() -> IpcResponse {
    IpcResponse::Error {
        code: "emergency_stop".into(),
        message: "Remote actions are suspended during emergency stop".into(),
    }
}

fn ipc_response_ok(resp: &IpcResponse) -> bool {
    !matches!(
        resp,
        IpcResponse::Error { .. }
            | IpcResponse::Control {
                response: ControlResponse::Error { .. }
            }
    )
}

fn ipc_error_summary(resp: &IpcResponse) -> String {
    match resp {
        IpcResponse::Error { code, message } => {
            truncate_summary(&format!("{code}: {message}"), 120)
        }
        IpcResponse::Control {
            response: ControlResponse::Error { code, message },
        } => truncate_summary(&format!("{code}: {message}"), 120),
        _ => "error".to_string(),
    }
}

fn truncate_summary(text: &str, max_chars: usize) -> String {
    let single_line = text.replace(['\r', '\n'], " ");
    let mut chars = single_line.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

fn summarize_ui_action(action: &UiAction) -> String {
    match action {
        UiAction::Click { element_id, x, y } => {
            format!("click(element={element_id:?}, x={x:?}, y={y:?})")
        }
        UiAction::TypeText {
            text,
            use_clipboard,
        } => format!(
            "type_text(len={}, clipboard={use_clipboard})",
            text.chars().count()
        ),
        UiAction::Hotkey { keys } => format!("hotkey({})", keys.join("+")),
        UiAction::Drag {
            from_x,
            from_y,
            to_x,
            to_y,
        } => format!("drag({from_x},{from_y}->{to_x},{to_y})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_tracks_nodes_and_emergency_stop() {
        let mut registry = NodeRegistry::new();
        registry.upsert_paired(NodeInfo {
            id: NodeId::new("win-01"),
            name: "win-test".to_string(),
            os: OsKind::Windows,
            arch: Arch::X86_64,
            status: NodeStatus::Online,
            permission: PermissionLevel::TestMode,
            resolution: Some("1920x1080".to_string()),
            address: None,
            elevated: None,
            gui_available: None,
            shell: None,
        });

        assert_eq!(registry.list_paired().len(), 1);
        registry.set_emergency_stop(true);
        assert!(registry.is_emergency_stopped());
        assert_eq!(registry.list_paired()[0].status, NodeStatus::Paused);

        registry.set_emergency_stop(false);
        assert!(!registry.is_emergency_stopped());
        assert_eq!(registry.list_paired()[0].status, NodeStatus::Online);
    }

    #[tokio::test]
    async fn handle_ipc_records_audit_entries_for_actions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let svc = ControllerService::start(ControllerConfig {
            controller_id: NodeId::new("ctrl-test"),
            display_name: "ctrl-test".to_string(),
            ipc_path: dir.path().join("ctrl.sock").display().to_string(),
            enable_mdns: false,
            data_dir: dir.path().to_path_buf(),
        })
        .expect("start controller");

        let _ = svc
            .handle_ipc(IpcRequest::SetEmergencyStop { active: true })
            .await;
        let _ = svc
            .handle_ipc(IpcRequest::ForwardControl {
                node: "missing-node".to_string(),
                request: ControlRequest::ExecCommand {
                    command: "echo hello".to_string(),
                    cwd: None,
                    timeout_secs: Some(5),
                    env: BTreeMap::new(),
                    shell: None,
                },
            })
            .await;
        let _ = svc
            .handle_ipc(IpcRequest::PushFile {
                node: "missing-node".to_string(),
                local_path: "/tmp/a.bin".to_string(),
                remote_path: "/tmp/b.bin".to_string(),
                overwrite: true,
            })
            .await;

        let entries = svc.audit_log().read_all().expect("read audit log");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].action, "set_emergency_stop");
        assert!(entries[0].ok);
        assert_eq!(entries[1].action, "exec_command");
        assert!(!entries[1].ok);
        assert_eq!(entries[2].action, "push_file");
        assert!(!entries[2].ok);

        let report = svc
            .audit_log()
            .export_markdown_report()
            .expect("export report");
        assert!(report.contains("`set_emergency_stop`"));
        assert!(report.contains("`exec_command`"));
        assert!(report.contains("`push_file`"));
    }

    #[tokio::test]
    async fn discovery_migrates_paired_node_id_by_unique_fingerprint_and_unpair_removes_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let trust_store =
            FileTrustStore::load(dir.path().join("trusted_peers.json")).expect("load trust store");
        let fp = deskmesh_crypto::Fingerprint::new(
            "778a122301965c8fc39cc586a8fb9402d2386138b4f40fc367fcba7d268598b8",
        );
        trust_store
            .save_peer(TrustedPeer {
                node_id: NodeId::new("node-local"),
                display_name: "deskmesh-node".to_string(),
                fingerprint: fp.clone(),
                os: OsKind::Windows,
                arch: Arch::X86_64,
                paired_at_unix_secs: 1_700_000_000,
            })
            .expect("seed old peer");

        let svc = ControllerService::start(ControllerConfig {
            controller_id: NodeId::new("ctrl-test"),
            display_name: "ctrl-test".to_string(),
            ipc_path: dir.path().join("ctrl.sock").display().to_string(),
            enable_mdns: false,
            data_dir: dir.path().to_path_buf(),
        })
        .expect("start controller");

        let _ = svc
            .handle_ipc(IpcRequest::AddManualPeer {
                peer: DiscoveredPeer {
                    id: NodeId::new("node-deskmesh-node"),
                    name: "deskmesh-node".to_string(),
                    os: OsKind::Windows,
                    arch: Arch::X86_64,
                    short_fingerprint: fp.short().to_string(),
                    protocol_version: PROTOCOL_VERSION.to_string(),
                    addr: "192.0.2.50:48120".parse().unwrap(),
                },
            })
            .await;

        let paired = svc.registry().read().await.list_paired();
        assert_eq!(paired.len(), 1);
        assert_eq!(paired[0].id, NodeId::new("node-deskmesh-node"));
        assert_eq!(paired[0].address.as_deref(), Some("192.0.2.50:48120"));
        assert_eq!(paired[0].status, NodeStatus::Online);

        let reloaded =
            FileTrustStore::load(dir.path().join("trusted_peers.json")).expect("reload store");
        let persisted = reloaded.list_peers().expect("list persisted");
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].node_id, NodeId::new("node-deskmesh-node"));

        let unpair_resp = svc
            .handle_ipc(IpcRequest::UnpairNode {
                node: "node-deskmesh-node".to_string(),
            })
            .await;
        assert!(matches!(unpair_resp, IpcResponse::Ack));
        assert!(svc.registry().read().await.list_paired().is_empty());
        assert!(
            FileTrustStore::load(dir.path().join("trusted_peers.json"))
                .expect("reload after unpair")
                .list_peers()
                .expect("list")
                .is_empty()
        );
    }
}
