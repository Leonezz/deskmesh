pub mod audit;

pub use audit::{AuditEntry, AuditLog};

use deskmesh_crypto::{FileTrustStore, NodeCertificate, PeerIdentity, TrustStore};
use deskmesh_discovery::{DiscoveredPeer, DiscoveryBackend, DiscoveryEvent, ManualDiscovery, MdnsDiscovery};
use deskmesh_protocol::{
    Arch, ControlRequest, ControlResponse, DiscoveredPeerDto, IpcRequest, IpcResponse, NodeId,
    NodeInfo, NodeStatus, OsKind, PROTOCOL_VERSION, PairingCode, PermissionLevel, UiActionDto,
};
use deskmesh_transport::{
    ControlSession, QuicControllerClient, default_controller_ipc_path, serve_ipc,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::RwLock;
use tracing::{info, warn};

/// Default data directory for Controller identity and `trusted_peers.json`.
pub fn default_controller_data_dir() -> PathBuf {
    let base = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join(".deskmesh").join("controller")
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

/// Live Controller service managing discovery, pairing, trust store, sessions, and local IPC.
pub struct ControllerService {
    config: ControllerConfig,
    cert: NodeCertificate,
    identity: PeerIdentity,
    trust_store: Arc<RwLock<FileTrustStore>>,
    verifier_store: Arc<dyn TrustStore>,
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
        let trust_store = FileTrustStore::load(config.data_dir.join("trusted_peers.json"))
            .map_err(|err| ControllerError::Crypto(err.to_string()))?;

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
                permission: PermissionLevel::TestMode,
                resolution: None,
                address: None,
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

        let verifier_store: Arc<dyn TrustStore> = Arc::new(trust_store.clone());
        let audit = AuditLog::new(config.data_dir.join("audit_log.jsonl"));

        Ok(Self {
            config,
            cert,
            identity,
            trust_store: Arc::new(RwLock::new(trust_store)),
            verifier_store,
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
        if let Some(mdns) = &self.mdns {
            if let Ok(mut found) = mdns.poll_events() {
                events.append(&mut found);
            }
        }
        if let Ok(mut manual_events) = self.manual.poll_events() {
            events.append(&mut manual_events);
        }

        if events.is_empty() {
            return;
        }

        let mut reg = self.registry.write().await;
        for event in events {
            match event {
                DiscoveryEvent::PeerFound(peer) => {
                    if let Some(mut existing) = reg.get_paired(peer.id.as_str()) {
                        existing.address = Some(peer.addr.to_string());
                        existing.status = NodeStatus::Online;
                        reg.upsert_paired(existing);
                    }
                    reg.upsert_discovered(peer);
                }
                DiscoveryEvent::PeerLost(id) => {
                    reg.remove_discovered(&id);
                }
            }
        }
    }

    /// Pair with a remote node over QUIC SPAKE2 and record it in `trusted_peers.json` + registry.
    pub async fn pair_node(&self, addr_str: &str, code_str: &str) -> Result<NodeInfo, ControllerError> {
        let addr: SocketAddr = addr_str
            .parse()
            .map_err(|err| ControllerError::InvalidArg(format!("invalid addr '{addr_str}': {err}")))?;
        let code = PairingCode::new(code_str)
            .map_err(|err| ControllerError::InvalidArg(err.to_string()))?;

        let mut store = self.trust_store.write().await;
        let paired = QuicControllerClient::pair_with_node(
            addr,
            &code,
            &self.cert,
            &self.identity,
            &mut *store,
        )
        .await
        .map_err(|err| ControllerError::Transport(err.to_string()))?;
        drop(store);

        let info = NodeInfo {
            id: paired.node_id,
            name: paired.display_name,
            os: paired.os,
            arch: paired.arch,
            status: NodeStatus::Online,
            permission: PermissionLevel::TestMode,
            resolution: None,
            address: Some(addr.to_string()),
        };

        self.registry.write().await.upsert_paired(info.clone());
        info!(node_id = %info.id, addr = %addr, "controller paired node");
        Ok(info)
    }

    /// Get an active pinned-mTLS `ControlSession` for `node`, reconnecting if necessary.
    pub async fn ensure_session(&self, node: &str) -> Result<ControlSession, ControllerError> {
        let node_info = self
            .registry
            .read()
            .await
            .get_paired(node)
            .ok_or_else(|| ControllerError::NodeNotFound(node.to_string()))?;

        if let Some(session) = self.sessions.read().await.get(node_info.id.as_str()).cloned() {
            if session.ping().await.is_ok() {
                return Ok(session);
            }
        }

        let addr_str = node_info.address.ok_or_else(|| {
            ControllerError::NodeNotFound(format!("node '{}' has no known address", node_info.name))
        })?;
        let addr: SocketAddr = addr_str
            .parse()
            .map_err(|err| ControllerError::InvalidArg(format!("invalid node addr '{addr_str}': {err}")))?;

        let session = QuicControllerClient::connect_with_reconnect(
            addr,
            &self.cert,
            self.verifier_store.clone(),
            3,
            Duration::from_millis(150),
        )
        .await
        .map_err(|err| ControllerError::Transport(err.to_string()))?;

        self.sessions
            .write()
            .await
            .insert(node_info.id.as_str().to_string(), session.clone());
        Ok(session)
    }

    /// Handle a single `IpcRequest` from CLI, MCP, or GPUI.
    pub async fn handle_ipc(&self, req: IpcRequest) -> IpcResponse {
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
                }
            }
            IpcRequest::ListNodes => IpcResponse::Nodes {
                nodes: self.registry.read().await.list_paired(),
            },
            IpcRequest::ListDiscovered => {
                let peers = self
                    .registry
                    .read()
                    .await
                    .list_discovered()
                    .into_iter()
                    .map(|p| DiscoveredPeerDto {
                        id: p.id,
                        name: p.name,
                        os: p.os,
                        arch: p.arch,
                        short_fingerprint: p.short_fingerprint,
                        protocol_version: p.protocol_version,
                        addr: p.addr.to_string(),
                    })
                    .collect();
                IpcResponse::Discovered { peers }
            }
            IpcRequest::AddManualPeer { peer } => match peer.addr.parse::<SocketAddr>() {
                Ok(addr) => {
                    let discovered = DiscoveredPeer {
                        id: peer.id,
                        name: peer.name,
                        os: peer.os,
                        arch: peer.arch,
                        short_fingerprint: peer.short_fingerprint,
                        protocol_version: peer.protocol_version,
                        addr,
                    };
                    if let Err(err) = self.manual.add_peer(discovered) {
                        return IpcResponse::Error {
                            code: "discovery_error".to_string(),
                            message: err.to_string(),
                        };
                    }
                    self.poll_discovery().await;
                    IpcResponse::Ack
                }
                Err(err) => IpcResponse::Error {
                    code: "invalid_addr".to_string(),
                    message: err.to_string(),
                },
            },
            IpcRequest::PairNode { addr, code } => match self.pair_node(&addr, &code).await {
                Ok(node) => {
                    self.audit.record(
                        "pair_node",
                        Some(node.name.clone()),
                        true,
                        format!("paired {} @ {addr}", node.id),
                    );
                    IpcResponse::Paired { node }
                }
                Err(err) => {
                    let msg = err.to_string();
                    self.audit.record(
                        "pair_node",
                        Some(addr),
                        false,
                        truncate_summary(&msg, 160),
                    );
                    IpcResponse::Error {
                        code: "pair_failed".to_string(),
                        message: msg,
                    }
                }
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
                self.audit.record(
                    "set_emergency_stop",
                    None,
                    true,
                    if active { "activated" } else { "cleared" },
                );
                IpcResponse::Ack
            }
            IpcRequest::ExecCommand {
                node,
                command,
                cwd,
                timeout_secs,
                env,
            } => {
                let cmd_summary = truncate_summary(&command, 120);
                let resp = self
                    .forward_control(
                        &node,
                        ControlRequest::ExecCommand {
                            command,
                            cwd,
                            timeout_secs,
                            env,
                        },
                    )
                    .await;
                let ok = ipc_response_ok(&resp);
                let detail = match &resp {
                    IpcResponse::Control {
                        response: ControlResponse::CommandResult { exit_code, .. },
                    } => format!("{cmd_summary} (exit {exit_code})"),
                    _ => format!("{cmd_summary} ({})", ipc_error_summary(&resp)),
                };
                self.audit
                    .record("exec_command", Some(node), ok, detail);
                resp
            }
            IpcRequest::ProcessStart {
                node,
                command,
                cwd,
                env,
            } => {
                let cmd_summary = truncate_summary(&command, 120);
                let resp = self
                    .forward_control(&node, ControlRequest::ProcessStart { command, cwd, env })
                    .await;
                let ok = ipc_response_ok(&resp);
                let detail = match &resp {
                    IpcResponse::Control {
                        response: ControlResponse::ProcessStarted { process_id, .. },
                    } => format!("{cmd_summary} (pid={process_id})"),
                    _ => format!("{cmd_summary} ({})", ipc_error_summary(&resp)),
                };
                self.audit
                    .record("process_start", Some(node), ok, detail);
                resp
            }
            IpcRequest::ProcessPoll {
                node,
                process_id,
                since_offset,
            } => {
                self.forward_control(
                    &node,
                    ControlRequest::ProcessPoll {
                        process_id,
                        since_offset,
                    },
                )
                .await
            }
            IpcRequest::ProcessKill {
                node,
                process_id,
                force,
            } => {
                let resp = self
                    .forward_control(
                        &node,
                        ControlRequest::ProcessKill {
                            process_id: process_id.clone(),
                            force,
                        },
                    )
                    .await;
                let ok = ipc_response_ok(&resp);
                let detail = if ok {
                    format!("pid={process_id} force={force}")
                } else {
                    format!("pid={process_id} force={force} ({})", ipc_error_summary(&resp))
                };
                self.audit
                    .record("process_kill", Some(node), ok, detail);
                resp
            }
            IpcRequest::ScreenObserve {
                node,
                mode,
                max_width,
            } => {
                let resp = self
                    .forward_control(&node, ControlRequest::ScreenObserve { mode, max_width })
                    .await;
                let ok = ipc_response_ok(&resp);
                let detail = match &resp {
                    IpcResponse::Control {
                        response: ControlResponse::Observation { observation },
                    } => format!(
                        "mode={mode:?} max_width={max_width:?} {}x{}",
                        observation.width, observation.height
                    ),
                    _ => format!(
                        "mode={mode:?} max_width={max_width:?} ({})",
                        ipc_error_summary(&resp)
                    ),
                };
                self.audit
                    .record("screen_observe", Some(node), ok, detail);
                resp
            }
            IpcRequest::UiAction { node, action } => {
                let action_summary = summarize_ui_action(&action);
                let resp = self
                    .forward_control(&node, ControlRequest::UiAction { action })
                    .await;
                let ok = ipc_response_ok(&resp);
                let detail = if ok {
                    action_summary
                } else {
                    format!("{action_summary} ({})", ipc_error_summary(&resp))
                };
                self.audit
                    .record("ui_action", Some(node), ok, detail);
                resp
            }
            IpcRequest::RollbackSnapshot {
                node,
                provider,
                target,
                snapshot,
            } => {
                let resp = self
                    .forward_control(
                        &node,
                        ControlRequest::RollbackSnapshot {
                            provider: provider.clone(),
                            target: target.clone(),
                            snapshot: snapshot.clone(),
                        },
                    )
                    .await;
                let ok = ipc_response_ok(&resp);
                self.audit.record(
                    "rollback_snapshot",
                    Some(node),
                    ok,
                    format!("{provider}:{target}@{snapshot}"),
                );
                resp
            }
            IpcRequest::PushFile {
                node,
                local_path,
                remote_path,
                overwrite,
            } => match self.ensure_session(&node).await {
                Ok(session) => {
                    match session
                        .push_file(std::path::Path::new(&local_path), &remote_path, overwrite)
                        .await
                    {
                        Ok(result) => {
                            self.audit.record(
                                "push_file",
                                Some(node),
                                result.ok,
                                format!(
                                    "{local_path} -> {remote_path} ({} bytes)",
                                    result.bytes_transferred
                                ),
                            );
                            IpcResponse::FileTransferred { result }
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            self.audit.record(
                                "push_file",
                                Some(node),
                                false,
                                format!(
                                    "{local_path} -> {remote_path} ({})",
                                    truncate_summary(&msg, 120)
                                ),
                            );
                            IpcResponse::Error {
                                code: "push_failed".to_string(),
                                message: msg,
                            }
                        }
                    }
                }
                Err(err) => {
                    let msg = err.to_string();
                    self.audit.record(
                        "push_file",
                        Some(node),
                        false,
                        format!(
                            "{local_path} -> {remote_path} ({})",
                            truncate_summary(&msg, 120)
                        ),
                    );
                    IpcResponse::Error {
                        code: "connect_failed".to_string(),
                        message: msg,
                    }
                }
            },
            IpcRequest::PullFile {
                node,
                remote_path,
                local_path,
                overwrite,
            } => match self.ensure_session(&node).await {
                Ok(session) => {
                    match session
                        .pull_file(&remote_path, std::path::Path::new(&local_path), overwrite)
                        .await
                    {
                        Ok(result) => {
                            self.audit.record(
                                "pull_file",
                                Some(node),
                                result.ok,
                                format!(
                                    "{remote_path} -> {local_path} ({} bytes)",
                                    result.bytes_transferred
                                ),
                            );
                            IpcResponse::FileTransferred { result }
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            self.audit.record(
                                "pull_file",
                                Some(node),
                                false,
                                format!(
                                    "{remote_path} -> {local_path} ({})",
                                    truncate_summary(&msg, 120)
                                ),
                            );
                            IpcResponse::Error {
                                code: "pull_failed".to_string(),
                                message: msg,
                            }
                        }
                    }
                }
                Err(err) => {
                    let msg = err.to_string();
                    self.audit.record(
                        "pull_file",
                        Some(node),
                        false,
                        format!(
                            "{remote_path} -> {local_path} ({})",
                            truncate_summary(&msg, 120)
                        ),
                    );
                    IpcResponse::Error {
                        code: "connect_failed".to_string(),
                        message: msg,
                    }
                }
            },
        }
    }

    async fn forward_control(&self, node: &str, req: ControlRequest) -> IpcResponse {
        match self.ensure_session(node).await {
            Ok(session) => match session.request(&req).await {
                Ok(response) => IpcResponse::Control { response },
                Err(err) => IpcResponse::Error {
                    code: "rpc_failed".to_string(),
                    message: err.to_string(),
                },
            },
            Err(err) => IpcResponse::Error {
                code: "connect_failed".to_string(),
                message: err.to_string(),
            },
        }
    }

    /// Run background discovery polling + local IPC server indefinitely.
    pub async fn run_ipc_server(self: Arc<Self>) -> Result<(), ControllerError> {
        let poller = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(1));
            loop {
                ticker.tick().await;
                poller.poll_discovery().await;
            }
        });

        let ipc_path = self.config.ipc_path.clone();
        let handler_svc = self.clone();
        serve_ipc(&ipc_path, move |req: IpcRequest| {
            let svc = handler_svc.clone();
            async move { svc.handle_ipc(req).await }
        })
        .await
        .map_err(|err| ControllerError::Transport(err.to_string()))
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

fn summarize_ui_action(action: &UiActionDto) -> String {
    match action {
        UiActionDto::Click { element_id, x, y } => {
            format!("click(element={element_id:?}, x={x:?}, y={y:?})")
        }
        UiActionDto::TypeText {
            text,
            use_clipboard,
        } => format!(
            "type_text(len={}, clipboard={use_clipboard})",
            text.chars().count()
        ),
        UiActionDto::Hotkey { keys } => format!("hotkey({})", keys.join("+")),
        UiActionDto::Drag {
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
            .handle_ipc(IpcRequest::ExecCommand {
                node: "missing-node".to_string(),
                command: "echo hello".to_string(),
                cwd: None,
                timeout_secs: Some(5),
                env: BTreeMap::new(),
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
}
