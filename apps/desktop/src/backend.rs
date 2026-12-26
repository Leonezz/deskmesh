use deskmesh_controller::{AuditEntry, ControllerConfig, ControllerService};
use deskmesh_gui::check_platform_environment;
use deskmesh_node::{NodeConfig, NodeService};
use deskmesh_protocol::{
    ControlRequest, ControlResponse, DeskMeshPaths, DiscoveredPeer, IpcRequest, IpcResponse,
    LinkStats, NodeId, NodeInfo, NodeIpcRequest, NodeIpcResponse, NodeLoad, PermissionLevel,
    PlatformCheckItem,
};
use deskmesh_transport::ipc_call;
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

/// Aggregate CPU and resident memory usage for DeskMesh's own process(es).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AppResourceUsage {
    /// Total normalized CPU usage in tenths of a percent (`0..=1000` => `0.0%..=100.0%`).
    pub cpu_tenths_percent: Option<u16>,
    /// Total resident memory (RSS) in bytes.
    pub memory_bytes: u64,
    /// Number of DeskMesh processes included in this reading.
    pub process_count: usize,
}

impl AppResourceUsage {
    pub fn format_cpu(self) -> String {
        match self.cpu_tenths_percent {
            Some(tenths) => format!("{:.1}%", f64::from(tenths) / 10.0),
            None => "—".to_string(),
        }
    }

    pub fn format_memory(self) -> String {
        const KIB: f64 = 1024.0;
        const MIB: f64 = 1024.0 * 1024.0;
        const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
        if self.memory_bytes >= 1024 * 1024 * 1024 {
            format!("{:.2} GB", self.memory_bytes as f64 / GIB)
        } else if self.memory_bytes >= 1024 * 1024 {
            format!("{:.1} MB", self.memory_bytes as f64 / MIB)
        } else {
            format!("{:.0} KB", self.memory_bytes as f64 / KIB)
        }
    }
}

struct AppResourceSampler {
    system: System,
    logical_cpus: usize,
    last_sample_at: Option<Instant>,
    warmed_pids: HashSet<Pid>,
    last_usage: AppResourceUsage,
}

impl AppResourceSampler {
    fn new() -> Self {
        let logical_cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        Self {
            system: System::new(),
            logical_cpus,
            last_sample_at: None,
            warmed_pids: HashSet::new(),
            last_usage: AppResourceUsage::default(),
        }
    }

    fn sample(&mut self, pids: &[u32]) -> AppResourceUsage {
        self.sample_with_min_interval(pids, Duration::from_secs(2))
    }

    fn sample_with_min_interval(
        &mut self,
        pids: &[u32],
        min_interval: Duration,
    ) -> AppResourceUsage {
        if self
            .last_sample_at
            .is_some_and(|at| at.elapsed() < min_interval)
            && self.last_usage.memory_bytes > 0
        {
            return self.last_usage;
        }

        let mut unique = pids.to_vec();
        unique.sort_unstable();
        unique.dedup();
        let sys_pids: Vec<Pid> = unique.into_iter().map(Pid::from_u32).collect();

        // Refresh only DeskMesh's own PID(s), never a full system process scan.
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&sys_pids),
            ProcessRefreshKind::new().with_cpu().with_memory(),
        );

        let mut memory_bytes = 0u64;
        let mut raw_cpu_sum = 0.0f32;
        let mut process_count = 0usize;
        let mut has_warmed = false;
        let mut alive = HashSet::with_capacity(sys_pids.len());

        for &pid in &sys_pids {
            if let Some(proc_info) = self.system.process(pid) {
                alive.insert(pid);
                process_count += 1;
                memory_bytes = memory_bytes.saturating_add(proc_info.memory());
                if self.warmed_pids.contains(&pid) {
                    has_warmed = true;
                    raw_cpu_sum += proc_info.cpu_usage();
                }
            }
        }

        self.warmed_pids = alive;
        let cpu_tenths_percent = if has_warmed {
            let normalized = (raw_cpu_sum / (self.logical_cpus.max(1) as f32)).clamp(0.0, 100.0);
            Some((normalized * 10.0).round() as u16)
        } else {
            None
        };

        let usage = AppResourceUsage {
            cpu_tenths_percent,
            memory_bytes,
            process_count,
        };
        self.last_sample_at = Some(Instant::now());
        self.last_usage = usage;
        usage
    }
}

pub struct NodeReading {
    pub info: NodeInfo,
    pub load: Option<NodeLoad>,
    pub link: Option<LinkStats>,
}

/// Snapshot of live Controller daemon state obtained via local IPC.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControllerSnapshot {
    pub connected: bool,
    pub embedded: bool,
    pub fingerprint_short: String,
    pub emergency_stopped: bool,
    pub paired: Vec<NodeInfo>,
    pub discovered: Vec<DiscoveredPeer>,
}

/// Snapshot of live co-located Node daemon state obtained via local IPC.
#[derive(Debug, Clone, PartialEq, Eq)]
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

impl NodeSnapshot {
    pub fn listen_addr(&self) -> Option<SocketAddr> {
        self.info.as_ref()?.address.as_deref()?.parse().ok()
    }

    /// The daemon usually listens on `[::]` (dual-stack) or `0.0.0.0`. Only enumerate
    /// interfaces when the user asks for addresses to enter on another machine.
    pub fn connection_addresses(&self) -> Vec<(String, SocketAddr)> {
        let Some(listen) = self.listen_addr() else {
            return Vec::new();
        };
        if !listen.ip().is_unspecified() {
            return vec![(String::new(), listen)];
        }
        let include_v6 = listen.is_ipv6();
        let mut addresses: Vec<_> = if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|iface| {
                if !iface.is_oper_up() || iface.is_loopback() || iface.ip().is_unspecified() {
                    return None;
                }
                let addr = match iface.ip() {
                    std::net::IpAddr::V4(v4) if !v4.is_link_local() => {
                        SocketAddr::new(std::net::IpAddr::V4(v4), listen.port())
                    }
                    std::net::IpAddr::V6(v6) if include_v6 && !v6.is_unicast_link_local() => {
                        SocketAddr::new(std::net::IpAddr::V6(v6), listen.port())
                    }
                    std::net::IpAddr::V6(v6) if include_v6 => {
                        let idx = iface.index?;
                        if idx == 0 {
                            return None;
                        }
                        SocketAddr::V6(std::net::SocketAddrV6::new(v6, listen.port(), 0, idx))
                    }
                    _ => return None,
                };
                Some((iface.name, addr))
            })
            .collect();
        addresses.sort_by(|(name_a, addr_a), (name_b, addr_b)| {
            deskmesh_discovery::addr_priority_rank(addr_a)
                .cmp(&deskmesh_discovery::addr_priority_rank(addr_b))
                .then_with(|| name_a.cmp(name_b))
                .then_with(|| addr_a.to_string().cmp(&addr_b.to_string()))
        });
        addresses.dedup();
        let mut seen = HashSet::with_capacity(addresses.len());
        addresses.retain(|(_, addr)| seen.insert(*addr));
        addresses
    }
}

/// Full UI snapshot polled periodically from Controller and Node IPC endpoints.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopSnapshot {
    pub controller: ControllerSnapshot,
    pub node: NodeSnapshot,
    pub resources: AppResourceUsage,
}

/// A resume must only affect services that the user saw paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmergencyAction {
    StopAll,
    ResumeController,
    ResumeLocal,
    ResumeAll,
}

impl DesktopSnapshot {
    pub fn resume_action(&self) -> Option<EmergencyAction> {
        match (
            self.controller.emergency_stopped,
            self.node.kill_switch_active,
        ) {
            (true, true) => Some(EmergencyAction::ResumeAll),
            (true, false) => Some(EmergencyAction::ResumeController),
            (false, true) => Some(EmergencyAction::ResumeLocal),
            (false, false) => None,
        }
    }

    pub fn fully_stopped(&self) -> bool {
        self.controller.emergency_stopped && (!self.node.running || self.node.kill_switch_active)
    }

    /// Discovery also advertises paired peers and sometimes this computer's own node.
    pub fn nearby(&self) -> impl Iterator<Item = &DiscoveredPeer> {
        self.controller.discovered.iter().filter(|peer| {
            !self.controller.paired.iter().any(|node| node.id == peer.id)
                && !self.node.info.as_ref().is_some_and(|local| {
                    local.id == peer.id && self.node.fingerprint_short == peer.short_fingerprint
                })
        })
    }
}

/// One audit log entry as shown on the activity page. `detail` is the controller's audit
/// summary (command line, file paths, screen size, error, ...). Typed text is never logged,
/// only its length.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Activity {
    pub timestamp: u64,
    pub action: String,
    pub node: Option<String>,
    pub ok: bool,
    pub detail: String,
}

impl Activity {
    /// Stable across log refreshes, so an expanded row stays expanded when new entries arrive.
    pub fn key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }
}

pub const ACTIVITY_LIMIT: usize = 100;

fn read_activity(mut file: impl Read + Seek) -> std::io::Result<Vec<Activity>> {
    // Read a bounded tail, even when a controller has been running for months.
    const TAIL_BYTES: u64 = 256 * 1024;
    let end = file.seek(SeekFrom::End(0))?;
    let start = end.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut data = Vec::new();
    file.take(end - start).read_to_end(&mut data)?;
    Ok(data
        .rsplit(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<AuditEntry>(line).ok())
        .take(ACTIVITY_LIMIT)
        .map(|entry| {
            let (action, detail) = match (entry.action.as_str(), entry.summary.as_str()) {
                // The label already says which way the stop went.
                ("set_emergency_stop", "activated") => ("emergency_stop".into(), String::new()),
                ("set_emergency_stop", "cleared") => ("resume_control".into(), String::new()),
                _ => (entry.action, entry.summary),
            };
            Activity {
                timestamp: entry.timestamp_unix_secs,
                action,
                node: entry.node,
                ok: entry.ok,
                detail,
            }
        })
        .collect())
}

#[derive(Default)]
pub struct ActivityLog {
    last_read: Option<(u64, SystemTime)>,
}

impl ActivityLog {
    /// Called on the background runtime while the activity page is visible.
    pub fn changes(&mut self) -> std::io::Result<Option<Vec<Activity>>> {
        let path = DeskMeshPaths::controller_data_dir().join("audit_log.jsonl");
        let metadata = match path.metadata() {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.last_read = None;
                return Ok(Some(Vec::new()));
            }
            Err(err) => return Err(err),
        };
        let stamp = (metadata.len(), metadata.modified()?);
        if self.last_read == Some(stamp) {
            return Ok(None);
        }
        let events = read_activity(std::fs::File::open(path)?)?;
        self.last_read = Some(stamp);
        Ok(Some(events))
    }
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
    #[cfg(windows)]
    embedded_worker: Mutex<Option<CancellationToken>>,
    resource_sampler: Arc<Mutex<AppResourceSampler>>,
}

impl DesktopBackend {
    pub fn new() -> Self {
        Self {
            controller_ipc: DeskMeshPaths::controller_ipc_path(),
            node_ipc: DeskMeshPaths::node_ipc_path(),
            embedded_controller: Mutex::new(None),
            embedded_node: Mutex::new(None),
            #[cfg(windows)]
            embedded_worker: Mutex::new(None),
            resource_sampler: Arc::new(Mutex::new(AppResourceSampler::new())),
        }
    }

    async fn controller_status(&self) -> Option<IpcResponse> {
        let request = IpcRequest::GetControllerStatus;
        if let Ok(status) = ipc_call(&self.controller_ipc, &request).await {
            return Some(status);
        }
        self.start_controller_if_needed();
        // The service binds its socket on a background task. Avoid flashing a
        // disconnected controller and empty device list while it starts.
        for delay in [20, 60, 120] {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            if let Ok(status) = ipc_call(&self.controller_ipc, &request).await {
                return Some(status);
            }
        }
        None
    }

    fn start_controller_if_needed(&self) {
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
        let status = self.controller_status().await;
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

        let mut controller_pid = None;
        if let Some(IpcResponse::ControllerStatus {
            fingerprint_short,
            emergency_stopped,
            pid,
            ..
        }) = status
        {
            controller.connected = true;
            controller.fingerprint_short = fingerprint_short;
            controller.emergency_stopped = emergency_stopped;
            controller_pid = pid;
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

        let mut node_pid = None;
        if let Ok(NodeIpcResponse::NodeStatus {
            info,
            fingerprint_short,
            pairing_code,
            pairing_expires_at,
            kill_switch_active,
            paired_count,
            pid,
        }) = ipc_call::<_, NodeIpcResponse>(&self.node_ipc, &NodeIpcRequest::GetNodeStatus).await
        {
            node.running = true;
            node.info = Some(info);
            node.fingerprint_short = fingerprint_short;
            node.pairing_code = pairing_code;
            node.pairing_expires_at = pairing_expires_at;
            node.kill_switch_active = kill_switch_active;
            node.paired_count = paired_count;
            node_pid = pid;
        }

        if node.running
            && let Ok(NodeIpcResponse::Health { items }) =
                ipc_call::<_, NodeIpcResponse>(&self.node_ipc, &NodeIpcRequest::HealthCheck).await
        {
            node.health_items = items;
        }

        #[cfg(windows)]
        {
            if node.running && !node.embedded {
                self.start_worker_if_needed();
            } else {
                self.stop_worker();
            }
        }

        let mut pids = vec![std::process::id()];
        if let Some(pid) = controller_pid {
            pids.push(pid);
        }
        if let Some(pid) = node_pid {
            pids.push(pid);
        }
        let sampler = Arc::clone(&self.resource_sampler);
        let resources = tokio::task::spawn_blocking(move || {
            sampler.lock().expect("resource sampler lock").sample(&pids)
        })
        .await
        .unwrap_or_default();

        DesktopSnapshot {
            controller,
            node,
            resources,
        }
    }

    #[cfg(windows)]
    fn start_worker_if_needed(&self) {
        let mut guard = self.embedded_worker.lock().expect("embedded worker lock");
        if guard.is_some() {
            return;
        }
        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        let worker_ipc = DeskMeshPaths::worker_ipc_path();
        let gui = Arc::new(deskmesh_gui::LocalGuiEngine::new());
        tokio::spawn(async move {
            let _ = deskmesh_node::run_desktop_worker(&worker_ipc, worker_cancel, gui).await;
        });
        *guard = Some(cancel);
    }

    #[cfg(windows)]
    fn stop_worker(&self) {
        if let Some(cancel) = self
            .embedded_worker
            .lock()
            .expect("embedded worker lock")
            .take()
        {
            cancel.cancel();
        }
    }

    /// Locate the companion `deskmesh` CLI executable beside the desktop binary or in `PATH`.
    fn locate_cli_executable() -> std::path::PathBuf {
        let bin_name = format!("deskmesh{}", std::env::consts::EXE_SUFFIX);
        std::env::current_exe()
            .ok()
            .map(|exe| exe.with_file_name(&bin_name))
            .filter(|path| path.is_file())
            .unwrap_or_else(|| std::path::PathBuf::from("deskmesh"))
    }

    /// Install the platform-native background node service, stopping the embedded node first so
    /// the QUIC port is released cleanly.
    pub async fn install_local_service(&self) -> Result<(), String> {
        self.stop_embedded_node();
        let cli = Self::locate_cli_executable();
        #[cfg(target_os = "windows")]
        {
            deskmesh_gui::spawn_elevated_windows(&cli, Some("service install"))
        }
        #[cfg(not(target_os = "windows"))]
        {
            let output = tokio::process::Command::new(&cli)
                .args(["service", "install"])
                .output()
                .await
                .map_err(|err| format!("failed to run {}: {err}", cli.display()))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let stdout = String::from_utf8_lossy(&output.stdout);
                let msg = if !stderr.trim().is_empty() {
                    stderr.trim()
                } else {
                    stdout.trim()
                };
                return Err(if msg.is_empty() {
                    format!("service install failed with {}", output.status)
                } else {
                    msg.to_string()
                });
            }
            Ok(())
        }
    }

    pub async fn pair_node(&self, addr: String, code: String) -> Result<NodeInfo, String> {
        let _ = self.controller_status().await;
        match ipc_call::<_, IpcResponse>(&self.controller_ipc, &IpcRequest::PairNode { addr, code })
            .await
        {
            Ok(IpcResponse::Paired { node }) => Ok(node),
            Ok(IpcResponse::Error { message, .. }) => Err(message),
            Ok(_) => Err("Unexpected controller response".into()),
            Err(err) => Err(err.to_string()),
        }
    }

    pub async fn unpair_node(&self, id: &NodeId) -> Result<(), String> {
        let _ = self.controller_status().await;
        match ipc_call::<_, IpcResponse>(
            &self.controller_ipc,
            &IpcRequest::UnpairNode {
                node: id.to_string(),
            },
        )
        .await
        {
            Ok(IpcResponse::Ack) => Ok(()),
            Ok(IpcResponse::Error { message, .. }) => Err(message),
            Ok(_) => Err("Unexpected controller response".into()),
            Err(err) => Err(err.to_string()),
        }
    }

    pub async fn query_node(
        &self,
        id: &NodeId,
        include_metrics: bool,
    ) -> Result<NodeReading, String> {
        let request = IpcRequest::ForwardControl {
            node: id.to_string(),
            request: ControlRequest::GetNodeInfo { include_metrics },
        };
        match timeout(
            Duration::from_secs(if include_metrics { 5 } else { 10 }),
            ipc_call(&self.controller_ipc, &request),
        )
        .await
        {
            Ok(Ok(IpcResponse::Control {
                response: ControlResponse::NodeInfo { info, load, link },
            })) if &info.id == id => Ok(NodeReading { info, load, link }),
            Ok(Ok(
                IpcResponse::Error { message, .. }
                | IpcResponse::Control {
                    response: ControlResponse::Error { message, .. },
                },
            )) => Err(message),
            Ok(Err(err)) => Err(err.to_string()),
            Ok(Ok(_)) => Err("Unexpected node response".into()),
            Err(_) => Err("Node status request timed out".into()),
        }
    }

    pub async fn set_emergency_stop(
        &self,
        action: EmergencyAction,
        local_running: bool,
    ) -> Result<(), String> {
        let active = action == EmergencyAction::StopAll;
        // Don't make the local kill switch wait for the controller's network round trips.
        let controller = async {
            if action == EmergencyAction::ResumeLocal {
                return Ok(());
            }
            let _ = self.controller_status().await;
            match ipc_call(
                &self.controller_ipc,
                &IpcRequest::SetEmergencyStop { active },
            )
            .await
            {
                Ok(IpcResponse::Ack) => Ok(()),
                Ok(IpcResponse::Error { message, .. }) => Err(message),
                Ok(_) => Err("Unexpected controller response".to_string()),
                Err(err) => Err(err.to_string()),
            }
        };
        let local = async {
            if action == EmergencyAction::ResumeController {
                return Ok(());
            }
            match ipc_call(&self.node_ipc, &NodeIpcRequest::SetKillSwitch { active }).await {
                Ok(NodeIpcResponse::Ack) => Ok(()),
                Ok(NodeIpcResponse::Error { message, .. }) => Err(message),
                Ok(_) => Err("Unexpected local node response".to_string()),
                Err(err) if local_running => Err(err.to_string()),
                Err(_) => Ok(()),
            }
        };
        let (controller, local) = tokio::join!(controller, local);
        controller.and(local)
    }

    pub async fn start_embedded_node(&self, permission: PermissionLevel) -> Result<(), String> {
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
            permission,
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
            Ok(_) => Err("Unexpected local node response".into()),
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
            Ok(_) => Err("Unexpected local node response".into()),
            Err(err) => Err(err.to_string()),
        }
    }
    pub fn shutdown_all(&self) {
        if let Some(cancel) = self
            .embedded_controller
            .lock()
            .expect("embedded controller lock")
            .take()
        {
            cancel.cancel();
        }
        self.stop_embedded_node();
        #[cfg(windows)]
        self.stop_worker();
    }
}

impl Drop for DesktopBackend {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmesh_protocol::{Arch, NodeStatus, OsKind};
    use std::io::Cursor;

    #[cfg(unix)]
    #[test]
    fn slow_node_does_not_hold_back_healthy_node_samples() {
        use crate::monitor::{Monitor, Plan, Reachability};
        use deskmesh_transport::serve_ipc;

        fn host(id: &str) -> NodeInfo {
            NodeInfo {
                id: NodeId::new(id),
                name: id.into(),
                os: OsKind::Linux,
                arch: Arch::X86_64,
                status: NodeStatus::Online,
                permission: PermissionLevel::ReadOnly,
                resolution: None,
                address: Some("127.0.0.1:48120".into()),
                elevated: None,
                gui_available: None,
                shell: None,
            }
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("c.sock");
            let mut backend = DesktopBackend::new();
            backend.controller_ipc = path.to_string_lossy().into_owned();
            let socket = backend.controller_ipc.clone();
            let cancel = CancellationToken::new();
            let stop = cancel.clone();
            let server = tokio::spawn(async move {
                let gate = stop.clone();
                serve_ipc(&socket, stop, move |req: IpcRequest| {
                    let gate = gate.clone();
                    async move {
                        let IpcRequest::ForwardControl {
                            node,
                            request:
                                ControlRequest::GetNodeInfo {
                                    include_metrics: true,
                                },
                        } = req
                        else {
                            panic!("expected a sample request")
                        };
                        if node == "slow" {
                            gate.cancelled().await;
                        }
                        IpcResponse::Control {
                            response: ControlResponse::NodeInfo {
                                info: host(&node),
                                load: None,
                                link: None,
                            },
                        }
                    }
                })
                .await
            });
            let mut monitor = Monitor::default();
            let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
            timeout(Duration::from_secs(3), async {
                while !path.exists() {
                    tokio::task::yield_now().await;
                }
                monitor.configure(
                    Plan::new(
                        &[host("slow"), host("fast")],
                        Some(Duration::from_millis(350)),
                    ),
                    false,
                    &runtime,
                    Arc::new(backend),
                    move |event| tx.send(event).is_ok(),
                );
                for _ in 0..2 {
                    assert!(monitor.apply(events.recv().await.unwrap()));
                    assert!(monitor.status(&host("fast")) == Reachability::Online);
                    assert!(monitor.status(&host("slow")) == Reachability::Unknown);
                }
            })
            .await
            .expect("two fast samples before the blocked peer replies");
            drop(monitor);
            cancel.cancel();
            server.await.unwrap().unwrap();
        });
    }

    #[test]
    fn resuming_one_service_never_resets_the_other_service() {
        let mut state = DesktopSnapshot::default();
        assert_eq!(state.resume_action(), None);
        state.controller.emergency_stopped = true;
        assert_eq!(
            state.resume_action(),
            Some(EmergencyAction::ResumeController)
        );
        assert!(state.fully_stopped());
        state.node.running = true;
        assert!(!state.fully_stopped());
        state.node.kill_switch_active = true;
        assert_eq!(state.resume_action(), Some(EmergencyAction::ResumeAll));
        assert!(state.fully_stopped());
        state.controller.emergency_stopped = false;
        assert_eq!(state.resume_action(), Some(EmergencyAction::ResumeLocal));
        assert!(!state.fully_stopped());
    }

    #[test]
    fn nearby_excludes_paired_peers_and_this_node_but_not_other_default_ids() {
        let peer = |id: &str, fp: &str| DiscoveredPeer {
            id: NodeId::new(id),
            name: id.into(),
            os: OsKind::Linux,
            arch: Arch::X86_64,
            short_fingerprint: fp.into(),
            protocol_version: "1".into(),
            addr: "127.0.0.1:48120".parse().unwrap(),
            addresses: Vec::new(),
        };
        let info = |id: &str| NodeInfo {
            id: NodeId::new(id),
            name: id.into(),
            os: OsKind::Linux,
            arch: Arch::X86_64,
            status: NodeStatus::Online,
            permission: PermissionLevel::TestMode,
            address: None,
            resolution: None,
            elevated: None,
            gui_available: None,
            shell: None,
        };
        let mut snapshot = DesktopSnapshot::default();
        snapshot.node.info = Some(info("node-local"));
        snapshot.node.fingerprint_short = "local".into();
        snapshot.controller.paired = vec![info("paired")];
        snapshot.controller.discovered = vec![
            peer("paired", "trusted"),
            peer("node-local", "local"),
            peer("node-local", "remote"),
        ];
        let nearby = snapshot.nearby().collect::<Vec<_>>();
        assert_eq!(nearby.len(), 1);
        assert_eq!(nearby[0].short_fingerprint, "remote");
    }

    #[test]
    fn activity_distinguishes_stop_from_resume() {
        let mut bytes = Vec::new();
        for summary in ["activated", "cleared", "other detail"] {
            let event = AuditEntry {
                timestamp_unix_secs: 0,
                action: "set_emergency_stop".into(),
                node: None,
                ok: true,
                summary: summary.into(),
            };
            serde_json::to_writer(&mut bytes, &event).unwrap();
            bytes.push(b'\n');
        }
        let events = read_activity(Cursor::new(bytes)).unwrap();
        assert_eq!(events[0].action, "set_emergency_stop");
        assert_eq!(events[0].detail, "other detail");
        assert_eq!(events[1].action, "resume_control");
        assert_eq!(events[1].detail, "");
        assert_eq!(events[2].action, "emergency_stop");
        assert_eq!(events[2].detail, "");
    }

    #[test]
    fn activity_ignores_partial_writes_and_limits_history_newest_first() {
        let mut bytes = Vec::new();
        for index in 0..150 {
            let event = AuditEntry {
                timestamp_unix_secs: index,
                action: "exec_command".into(),
                node: Some("test".into()),
                ok: index % 2 == 0,
                summary: format!("echo {index} (exit 0)"),
            };
            serde_json::to_writer(&mut bytes, &event).unwrap();
            bytes.push(b'\n');
        }
        bytes.extend(b"{\"action\":");
        let events = read_activity(Cursor::new(bytes)).unwrap();
        assert_eq!(events.len(), ACTIVITY_LIMIT);
        assert_eq!(events[0].timestamp, 149);
        assert_eq!(events.last().unwrap().timestamp, 50);
        assert!(!events[0].ok);
        assert_eq!(events[0].detail, "echo 149 (exit 0)");
    }

    #[test]
    fn resource_usage_formats_cpu_and_memory() {
        let empty = AppResourceUsage::default();
        assert_eq!(empty.format_cpu(), "—");
        assert_eq!(empty.format_memory(), "0 KB");

        let kb = AppResourceUsage {
            cpu_tenths_percent: Some(0),
            memory_bytes: 512 * 1024,
            process_count: 1,
        };
        assert_eq!(kb.format_cpu(), "0.0%");
        assert_eq!(kb.format_memory(), "512 KB");

        let mb = AppResourceUsage {
            cpu_tenths_percent: Some(143),
            memory_bytes: 48 * 1024 * 1024 + 512 * 1024,
            process_count: 2,
        };
        assert_eq!(mb.format_cpu(), "14.3%");
        assert_eq!(mb.format_memory(), "48.5 MB");

        let gb = AppResourceUsage {
            cpu_tenths_percent: Some(1000),
            memory_bytes: 3 * 1024 * 1024 * 1024 / 2,
            process_count: 3,
        };
        assert_eq!(gb.format_cpu(), "100.0%");
        assert_eq!(gb.format_memory(), "1.50 GB");
    }

    #[test]
    fn resource_sampler_tracks_self_pid_and_warms_cpu() {
        let pid = std::process::id();
        let mut sampler = AppResourceSampler::new();
        let first = sampler.sample_with_min_interval(&[pid, pid], Duration::ZERO);
        assert_eq!(first.process_count, 1);
        assert!(first.memory_bytes > 0);
        assert_eq!(first.cpu_tenths_percent, None);

        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL + Duration::from_millis(50));
        let second = sampler.sample_with_min_interval(&[pid], Duration::ZERO);
        assert_eq!(second.process_count, 1);
        assert!(second.memory_bytes > 0);
        assert!(second.cpu_tenths_percent.is_some());
    }

    #[test]
    fn dual_stack_connection_addresses_include_ipv4_when_listening_on_v6_any() {
        let node = NodeSnapshot {
            info: Some(NodeInfo {
                id: NodeId::new("node-self"),
                name: "self".into(),
                os: OsKind::current(),
                arch: Arch::current(),
                status: NodeStatus::Online,
                permission: PermissionLevel::TestMode,
                resolution: None,
                address: Some("[::]:48120".into()),
                elevated: None,
                gui_available: None,
                shell: None,
            }),
            ..NodeSnapshot::default()
        };
        let has_lan_v4 = if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .any(|iface| {
                iface.is_oper_up()
                    && !iface.is_loopback()
                    && matches!(iface.ip(), std::net::IpAddr::V4(v4) if !v4.is_link_local() && !v4.is_unspecified())
            });
        let addrs = node.connection_addresses();
        if has_lan_v4 {
            assert!(addrs.iter().any(|(_, addr)| addr.is_ipv4()));
        }
        assert!(
            addrs
                .iter()
                .all(|(_, addr)| deskmesh_discovery::is_usable_peer_addr(addr))
        );
        let unique: HashSet<_> = addrs.iter().map(|(_, addr)| *addr).collect();
        assert_eq!(unique.len(), addrs.len());
    }
}
