use deskmesh_controller::{ControllerConfig, ControllerService};
use deskmesh_gui::check_platform_environment;
use deskmesh_node::{NodeConfig, NodeService};
use deskmesh_protocol::{
    DeskMeshPaths, DiscoveredPeer, IpcRequest, IpcResponse, NodeInfo, NodeIpcRequest,
    NodeIpcResponse, PermissionLevel, PlatformCheckItem,
};
use deskmesh_transport::ipc_call;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

/// Snapshot of live Controller daemon state obtained via local IPC.
#[derive(Debug, Clone, Default)]
pub struct ControllerSnapshot {
    pub connected: bool,
    pub embedded: bool,
    pub fingerprint_short: String,
    pub emergency_stopped: bool,
    pub paired: Vec<NodeInfo>,
    pub discovered: Vec<DiscoveredPeer>,
}

/// Snapshot of live co-located Node daemon state obtained via local IPC.
#[derive(Debug, Clone)]
pub struct NodeSnapshot {
    pub running: bool,
    pub embedded: bool,
    pub info: Option<NodeInfo>,
    pub fingerprint_short: String,
    pub pairing_code: Option<String>,
    pub pairing_expires_at: Option<u64>,
    pub kill_switch_active: bool,
    pub paired_count: usize,
    pub health_items: Vec<PlatformCheckItem>,
}

impl Default for NodeSnapshot {
    fn default() -> Self {
        Self {
            running: false,
            embedded: false,
            info: None,
            fingerprint_short: "offline".to_string(),
            pairing_code: None,
            pairing_expires_at: None,
            kill_switch_active: false,
            paired_count: 0,
            health_items: check_platform_environment(),
        }
    }
}

/// Full UI snapshot polled periodically from Controller and Node IPC endpoints.
#[derive(Debug, Clone, Default)]
pub struct DesktopSnapshot {
    pub controller: ControllerSnapshot,
    pub node: NodeSnapshot,
}

/// IPC-first backend adapter for the GPUI desktop shell.
///
/// Always communicates with Controller and Node through local IPC so GPUI, CLI, and MCP share
/// a single connection pool and trust store. If no external Controller daemon is running, an
/// embedded `ControllerService` serving the canonical IPC path is started automatically.
pub struct DesktopBackend {
    controller_ipc: String,
    node_ipc: String,
    embedded_controller: Mutex<Option<CancellationToken>>,
    embedded_node: Mutex<Option<(Arc<NodeService>, CancellationToken)>>,
}

impl DesktopBackend {
    pub fn new() -> Self {
        Self {
            controller_ipc: DeskMeshPaths::controller_ipc_path(),
            node_ipc: DeskMeshPaths::node_ipc_path(),
            embedded_controller: Mutex::new(None),
            embedded_node: Mutex::new(None),
        }
    }

    async fn ensure_controller_available(&self) {
        if ipc_call::<_, IpcResponse>(&self.controller_ipc, &IpcRequest::GetControllerStatus)
            .await
            .is_ok()
        {
            return;
        }

        let mut guard = self
            .embedded_controller
            .lock()
            .expect("embedded controller lock");
        if guard.is_some() {
            return;
        }

        let cfg = ControllerConfig {
            ipc_path: self.controller_ipc.clone(),
            ..ControllerConfig::default()
        };
        if let Ok(svc) = ControllerService::start(cfg) {
            let svc = Arc::new(svc);
            let cancel = CancellationToken::new();
            let srv_cancel = cancel.clone();
            tokio::spawn(async move {
                let _ = svc.run_ipc_server(srv_cancel).await;
            });
            *guard = Some(cancel);
        }
    }

    pub async fn fetch_snapshot(&self) -> DesktopSnapshot {
        self.ensure_controller_available().await;
        let ctrl_embedded = self
            .embedded_controller
            .lock()
            .expect("embedded controller lock")
            .is_some();
        let node_embedded = self
            .embedded_node
            .lock()
            .expect("embedded node lock")
            .is_some();

        let mut controller = ControllerSnapshot {
            embedded: ctrl_embedded,
            ..ControllerSnapshot::default()
        };

        if let Ok(IpcResponse::ControllerStatus {
            fingerprint_short,
            emergency_stopped,
            ..
        }) =
            ipc_call::<_, IpcResponse>(&self.controller_ipc, &IpcRequest::GetControllerStatus).await
        {
            controller.connected = true;
            controller.fingerprint_short = fingerprint_short;
            controller.emergency_stopped = emergency_stopped;
        }

        if let Ok(IpcResponse::Nodes { nodes }) =
            ipc_call::<_, IpcResponse>(&self.controller_ipc, &IpcRequest::ListNodes).await
        {
            controller.paired = nodes;
        }

        if let Ok(IpcResponse::Discovered { peers }) =
            ipc_call::<_, IpcResponse>(&self.controller_ipc, &IpcRequest::ListDiscovered).await
        {
            controller.discovered = peers;
        }

        let mut node = NodeSnapshot {
            embedded: node_embedded,
            ..NodeSnapshot::default()
        };

        if let Ok(NodeIpcResponse::NodeStatus {
            info,
            fingerprint_short,
            pairing_code,
            pairing_expires_at,
            kill_switch_active,
            paired_count,
        }) = ipc_call::<_, NodeIpcResponse>(&self.node_ipc, &NodeIpcRequest::GetNodeStatus).await
        {
            node.running = true;
            node.info = Some(info);
            node.fingerprint_short = fingerprint_short;
            node.pairing_code = pairing_code;
            node.pairing_expires_at = pairing_expires_at;
            node.kill_switch_active = kill_switch_active;
            node.paired_count = paired_count;
        }

        if node.running
            && let Ok(NodeIpcResponse::Health { items }) =
                ipc_call::<_, NodeIpcResponse>(&self.node_ipc, &NodeIpcRequest::HealthCheck).await
        {
            node.health_items = items;
        }

        DesktopSnapshot { controller, node }
    }

    pub async fn pair_node(&self, addr: String, code: String) -> Result<NodeInfo, String> {
        self.ensure_controller_available().await;
        match ipc_call::<_, IpcResponse>(&self.controller_ipc, &IpcRequest::PairNode { addr, code })
            .await
        {
            Ok(IpcResponse::Paired { node }) => Ok(node),
            Ok(IpcResponse::Error { message, .. }) => Err(message),
            Ok(other) => Err(format!("unexpected IPC response: {other:?}")),
            Err(err) => Err(err.to_string()),
        }
    }

    pub async fn set_emergency_stop(&self, active: bool) -> Result<(), String> {
        self.ensure_controller_available().await;
        let _ = ipc_call::<_, IpcResponse>(
            &self.controller_ipc,
            &IpcRequest::SetEmergencyStop { active },
        )
        .await
        .map_err(|err| err.to_string())?;
        // Also propagate to any co-located Node daemon listening on local IPC.
        let _ = ipc_call::<_, NodeIpcResponse>(
            &self.node_ipc,
            &NodeIpcRequest::SetKillSwitch { active },
        )
        .await;
        Ok(())
    }

    pub async fn start_embedded_node(&self) -> Result<(), String> {
        if ipc_call::<_, NodeIpcResponse>(&self.node_ipc, &NodeIpcRequest::GetNodeStatus)
            .await
            .is_ok()
        {
            return Ok(());
        }

        let mut guard = self.embedded_node.lock().expect("embedded node lock");
        if guard.is_some() {
            return Ok(());
        }

        let cfg = NodeConfig {
            ipc_path: self.node_ipc.clone(),
            ..NodeConfig::default()
        };
        let svc = Arc::new(NodeService::start(cfg).map_err(|err| err.to_string())?);
        let _ = svc.open_pairing_code();

        let cancel = CancellationToken::new();
        let run_svc = svc.clone();
        let run_cancel = cancel.clone();
        tokio::spawn(async move {
            run_svc.run(run_cancel).await;
        });

        let ipc_svc = svc.clone();
        let ipc_cancel = cancel.clone();
        let ipc_path = self.node_ipc.clone();
        tokio::spawn(async move {
            let _ = ipc_svc.run_local_ipc(&ipc_path, ipc_cancel).await;
        });

        *guard = Some((svc, cancel));
        Ok(())
    }

    pub fn stop_embedded_node(&self) {
        if let Some((svc, cancel)) = self
            .embedded_node
            .lock()
            .expect("embedded node lock")
            .take()
        {
            svc.shutdown();
            cancel.cancel();
        }
    }

    pub async fn node_regenerate_code(&self) -> Result<String, String> {
        match ipc_call::<_, NodeIpcResponse>(&self.node_ipc, &NodeIpcRequest::RegeneratePairingCode)
            .await
        {
            Ok(NodeIpcResponse::PairingCode { code, .. }) => Ok(code),
            Ok(NodeIpcResponse::Error { message, .. }) => Err(message),
            Ok(other) => Err(format!("unexpected node IPC response: {other:?}")),
            Err(err) => Err(err.to_string()),
        }
    }

    pub async fn node_set_permission(&self, level: PermissionLevel) -> Result<(), String> {
        match ipc_call::<_, NodeIpcResponse>(
            &self.node_ipc,
            &NodeIpcRequest::SetPermission { level },
        )
        .await
        {
            Ok(NodeIpcResponse::Ack) => Ok(()),
            Ok(NodeIpcResponse::Error { message, .. }) => Err(message),
            Ok(other) => Err(format!("unexpected node IPC response: {other:?}")),
            Err(err) => Err(err.to_string()),
        }
    }
}

impl Drop for DesktopBackend {
    fn drop(&mut self) {
        if let Some(cancel) = self
            .embedded_controller
            .lock()
            .expect("embedded controller lock")
            .take()
        {
            cancel.cancel();
        }
        self.stop_embedded_node();
    }
}
