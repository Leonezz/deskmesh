pub mod fs_util;
pub mod paths;

pub use fs_util::atomic_write;
pub use paths::DeskMeshPaths;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;
use thiserror::Error;

/// Protocol version advertised in mDNS TXT records and control handshakes.
pub const PROTOCOL_VERSION: &str = "0.3.4";

/// Errors produced when validating or parsing core protocol values.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("pairing code must be exactly 6 ASCII digits, got '{0}'")]
    InvalidPairingCode(String),
}

/// Stable identifier for a DeskMesh node or controller.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub String);

impl NodeId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Operating system family of a DeskMesh node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OsKind {
    MacOs,
    Windows,
    Linux,
    Android,
}

impl OsKind {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "android") {
            Self::Android
        } else {
            Self::Linux
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::MacOs => "macOS",
            Self::Windows => "Windows",
            Self::Linux => "Linux",
            Self::Android => "Android",
        }
    }
}

/// CPU architecture of a DeskMesh node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Arch {
    Arm64,
    X86_64,
}

impl Arch {
    pub fn current() -> Self {
        if cfg!(target_arch = "aarch64") {
            Self::Arm64
        } else {
            Self::X86_64
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Arm64 => "arm64",
            Self::X86_64 => "x86_64",
        }
    }
}

/// Permission tier enforced locally by each Node daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionLevel {
    ReadOnly,
    TestMode,
    FullControl,
}

impl PermissionLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "ReadOnly",
            Self::TestMode => "TestMode",
            Self::FullControl => "FullControl",
        }
    }
}

/// Runtime reachability state of a paired node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeStatus {
    Online,
    Offline,
    Paused,
}

impl NodeStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Online => "Online",
            Self::Offline => "Offline",
            Self::Paused => "Paused",
        }
    }
}

/// Shell interpreter selection for command execution and background processes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellKind {
    #[default]
    Auto,
    Pwsh,
    Powershell,
    Cmd,
    Sh,
    Bash,
    Direct,
}

/// Summary metadata describing a DeskMesh node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeInfo {
    pub id: NodeId,
    pub name: String,
    pub os: OsKind,
    pub arch: Arch,
    pub status: NodeStatus,
    pub permission: PermissionLevel,
    pub resolution: Option<String>,
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elevated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gui_available: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
}

/// Aggregate host measurements. CPU needs two observations, so a cold sample has no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeLoad {
    pub cpu_tenths_percent: Option<u16>,
    pub used_memory_bytes: u64,
    pub total_memory_bytes: u64,
    pub uptime_secs: u64,
}

/// QUIC counters observed by the controller, including protocol overhead.
/// The session and monotonic elapsed time make rate calculations independent of wall clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkStats {
    pub session_id: u64,
    pub elapsed_ms: u64,
    pub tx_bytes: u64,
    pub rx_bytes: u64,
    pub rtt_us: u64,
}

/// Validated 6-digit ASCII numeric pairing code used for SPAKE2 bootstrap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PairingCode(String);

impl PairingCode {
    pub fn new(raw: impl Into<String>) -> Result<Self, ProtocolError> {
        let value = raw.into();
        if value.len() == 6 && value.bytes().all(|b| b.is_ascii_digit()) {
            Ok(Self(value))
        } else {
            Err(ProtocolError::InvalidPairingCode(value))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for PairingCode {
    type Error = ProtocolError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<PairingCode> for String {
    fn from(code: PairingCode) -> Self {
        code.0
    }
}

impl fmt::Display for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Direction of a QUIC data-plane file transfer stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransferDirection {
    Push,
    Pull,
}

/// Metadata header sent before raw bytes on a `FileTransfer` QUIC stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransferHeader {
    pub transfer_id: String,
    pub direction: TransferDirection,
    pub remote_path: String,
    pub total_bytes: u64,
    pub sha256_hex: Option<String>,
    pub overwrite: bool,
}

/// Server prelude sent in response to a `Pull` request before raw file bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PullStreamStart {
    Ready(FileTransferHeader),
    Error { message: String },
}

/// Trailer frame carrying integrity metadata after streaming file bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransferTrailer {
    pub total_bytes: u64,
    pub sha256_hex: String,
}

/// Acknowledgement returned at the end of a `FileTransfer` stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransferAck {
    pub ok: bool,
    pub bytes_transferred: u64,
    pub sha256_hex: String,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

/// Screen observation mode shared across GUI engine, RPC, and IPC boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObserveMode {
    Image,
    Tree,
    TreeAndImage,
}

/// Normalized `[0.0, 1.0]` rectangle independent of DPI scaling.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl NormalizedRect {
    pub fn is_valid(&self) -> bool {
        (0.0..=1.0).contains(&self.x)
            && (0.0..=1.0).contains(&self.y)
            && self.width >= 0.0
            && self.height >= 0.0
            && self.x + self.width <= 1.0001
            && self.y + self.height <= 1.0001
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }
}

/// Interactive accessibility/UI element exposed with a Set-of-Mark ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiElement {
    pub id: u32,
    pub role: String,
    pub label: String,
    pub rect: NormalizedRect,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub focused: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub selected: bool,
}

/// Snapshot returned by `screen_observe`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenObservation {
    pub width: u32,
    pub height: u32,
    pub image_base64: Option<String>,
    pub elements: Vec<UiElement>,
    pub fallback_to_vision: bool,
}

/// UI action dispatched by `ui_action`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum UiAction {
    Click {
        element_id: Option<u32>,
        x: Option<f32>,
        y: Option<f32>,
    },
    TypeText {
        text: String,
        use_clipboard: bool,
    },
    Hotkey {
        keys: Vec<String>,
    },
    Drag {
        from_x: f32,
        from_y: f32,
        to_x: f32,
        to_y: f32,
    },
}

/// Android device management operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AndroidOperation {
    Status,
    ListApps {
        #[serde(default)]
        include_system: bool,
    },
    LaunchApp {
        package: String,
    },
    StopApp {
        package: String,
    },
    RestartApp {
        package: String,
    },
    InstallApk {
        path: String,
    },
    Diagnostics,
}

/// Summary of an installed package reported by an Android node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidAppInfo {
    pub package: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_name: Option<String>,
    #[serde(default)]
    pub system: bool,
    #[serde(default)]
    pub launchable: bool,
}

/// Lifecycle state of a managed background process on a DeskMesh node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessStatus {
    Running,
    Exited { code: i32 },
    Killed,
}

/// Snapshot describing a tracked background process managed by a Node daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedProcessInfo {
    pub process_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub command: String,
    pub status: ProcessStatus,
    #[serde(default)]
    pub detached: bool,
}

/// Health check severity shown in the Node view, local IPC, and diagnostics CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Warning,
    ActionRequired,
}

/// Optional one-click remediation action offered alongside a platform health check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckFixAction {
    RequestMacScreenRecording,
    RequestMacAccessibility,
    AuthorizeWaylandPortal,
    EnableLinuxAccessibility,
    RelaunchElevatedWindows,
    InstallBackgroundService,
}

/// Single platform environment readiness check item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformCheckItem {
    pub title: String,
    pub detail: String,
    pub status: CheckStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_action: Option<CheckFixAction>,
}

/// Peer discovered on the LAN via mDNS or entered manually (e.g., Tailscale IP).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredPeer {
    pub id: NodeId,
    pub name: String,
    pub os: OsKind,
    pub arch: Arch,
    pub short_fingerprint: String,
    pub protocol_version: String,
    pub addr: SocketAddr,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<SocketAddr>,
}

/// Control-plane RPC request messages sent over `StreamKind::Control`.
///
/// Note: `PermissionLevel` changes are intentionally local-only (via `NodeIpcRequest`)
/// and are never exposed as a remote RPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlRequest {
    Ping,
    GetNodeInfo {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_metrics: bool,
    },
    TriggerKillSwitch,
    ResetKillSwitch,
    ExecCommand {
        command: String,
        cwd: Option<String>,
        timeout_secs: Option<u64>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shell: Option<ShellKind>,
    },
    ProcessStart {
        command: String,
        cwd: Option<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shell: Option<ShellKind>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        detached: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
    },
    ProcessList,
    ProcessPoll {
        process_id: String,
        #[serde(default)]
        since_offset: usize,
    },
    ProcessKill {
        process_id: String,
        #[serde(default)]
        force: bool,
    },
    ScreenObserve {
        mode: ObserveMode,
        max_width: Option<u32>,
    },
    UiAction {
        action: UiAction,
    },
    Android {
        operation: AndroidOperation,
    },
    RollbackSnapshot {
        provider: String,
        target: String,
        snapshot: String,
    },
}

/// Control-plane RPC response messages returned over `StreamKind::Control`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlResponse {
    Pong,
    NodeInfo {
        info: NodeInfo,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        load: Option<NodeLoad>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<LinkStats>,
    },
    Ack,
    CommandResult {
        exit_code: i32,
        stdout: String,
        stderr: String,
        truncated: bool,
    },
    ProcessStarted {
        process_id: String,
        status: ProcessStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        detached: bool,
    },
    ProcessListed {
        processes: Vec<ManagedProcessInfo>,
    },
    ProcessPolled {
        process_id: String,
        status: ProcessStatus,
        output_chunk: String,
        next_offset: usize,
    },
    ProcessKilled {
        process_id: String,
        terminated: bool,
    },
    Observation {
        observation: ScreenObservation,
    },
    UiActionDone {
        ok: bool,
        message: Option<String>,
    },
    AndroidStatus {
        api_level: u32,
        read_only: bool,
        shizuku: String,
        allowed_packages: Vec<String>,
        active_package: Option<String>,
        #[serde(default)]
        global_control: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        staging_dir: Option<String>,
    },
    AndroidApps {
        apps: Vec<AndroidAppInfo>,
    },
    AndroidApkInstalled {
        mode: String,
        detail: String,
    },
    AndroidDiagnostics {
        audio_device: Option<String>,
        available_memory_bytes: u64,
        total_memory_bytes: u64,
        uptime_secs: u64,
    },
    SnapshotRolledBack {
        provider: String,
        target: String,
        snapshot: String,
        output: String,
    },
    Error {
        code: String,
        message: String,
    },
}

/// Local IPC requests sent from CLI / MCP / GPUI to the local Controller daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcRequest {
    GetControllerStatus,
    ListNodes,
    ListDiscovered,
    AddManualPeer {
        peer: DiscoveredPeer,
    },
    PairNode {
        addr: String,
        code: String,
    },
    UnpairNode {
        node: String,
    },
    SetEmergencyStop {
        active: bool,
    },
    PushFile {
        node: String,
        local_path: String,
        remote_path: String,
        #[serde(default = "default_true")]
        overwrite: bool,
    },
    PullFile {
        node: String,
        remote_path: String,
        local_path: String,
        #[serde(default = "default_true")]
        overwrite: bool,
    },
    ForwardControl {
        node: String,
        request: ControlRequest,
    },
}

fn default_true() -> bool {
    true
}

/// Local IPC responses returned from the Controller daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcResponse {
    ControllerStatus {
        protocol_version: String,
        controller_id: NodeId,
        fingerprint_short: String,
        paired_count: usize,
        discovered_count: usize,
        emergency_stopped: bool,
        ipc_path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    Nodes {
        nodes: Vec<NodeInfo>,
    },
    Discovered {
        peers: Vec<DiscoveredPeer>,
    },
    Paired {
        node: NodeInfo,
    },
    FileTransferred {
        result: FileTransferAck,
    },
    Control {
        response: ControlResponse,
    },
    Ack,
    Error {
        code: String,
        message: String,
    },
}

/// Local IPC requests sent from CLI / GPUI to a co-located Node daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NodeIpcRequest {
    GetNodeStatus,
    RegeneratePairingCode,
    SetPermission { level: PermissionLevel },
    SetKillSwitch { active: bool },
    HealthCheck,
}

/// Local IPC responses returned from a co-located Node daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NodeIpcResponse {
    NodeStatus {
        info: NodeInfo,
        fingerprint_short: String,
        pairing_code: Option<String>,
        pairing_expires_at: Option<u64>,
        kill_switch_active: bool,
        paired_count: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    PairingCode {
        code: String,
        expires_at_unix_secs: u64,
    },
    Health {
        items: Vec<PlatformCheckItem>,
    },
    Ack,
    Error {
        code: String,
        message: String,
    },
}

/// Declarative specification for an aggregated MCP tool exposed to AI agents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub read_only: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_code_validates_six_ascii_digits() {
        let code = PairingCode::new("042819").expect("valid 6-digit code");
        assert_eq!(code.as_str(), "042819");

        assert!(PairingCode::new("12345").is_err());
        assert!(PairingCode::new("1234567").is_err());
        assert!(PairingCode::new("12ab56").is_err());
    }

    #[test]
    fn node_info_json_roundtrip() {
        let info = NodeInfo {
            id: NodeId::new("node-win-01"),
            name: "win-test".to_string(),
            os: OsKind::Windows,
            arch: Arch::X86_64,
            status: NodeStatus::Online,
            permission: PermissionLevel::TestMode,
            resolution: Some("1920x1080".to_string()),
            address: Some("192.168.1.42:48120".to_string()),
            elevated: None,
            gui_available: None,
            shell: None,
        };

        let encoded = serde_json::to_string(&info).expect("serialize NodeInfo");
        let decoded: NodeInfo = serde_json::from_str(&encoded).expect("deserialize NodeInfo");
        assert_eq!(decoded, info);
    }

    #[test]
    fn tv_focus_fields_are_optional_on_the_wire() {
        let legacy = serde_json::json!({
            "id": 7, "role": "Button", "label": "OK", "enabled": true,
            "rect": { "x": 0.1, "y": 0.2, "width": 0.2, "height": 0.1 }
        });
        let mut element: UiElement = serde_json::from_value(legacy).unwrap();
        assert!(!element.selected && !element.focused);
        let plain = serde_json::to_value(&element).unwrap();
        assert!(plain.get("focused").is_none() && plain.get("selected").is_none());
        element.focused = true;
        let focused = serde_json::to_value(&element).unwrap();
        assert_eq!(focused["focused"], true);
        assert_eq!(
            serde_json::from_value::<UiElement>(focused).unwrap(),
            element
        );
    }

    #[test]
    fn node_metrics_are_optional_for_legacy_peers() {
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum LegacyRequest {
            GetNodeInfo,
        }
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum LegacyResponse {
            NodeInfo { info: NodeInfo },
        }

        let plain = serde_json::json!({"type":"get_node_info"});
        let request = ControlRequest::GetNodeInfo {
            include_metrics: false,
        };
        assert_eq!(serde_json::to_value(&request).unwrap(), plain);
        assert_eq!(
            serde_json::from_value::<ControlRequest>(plain).unwrap(),
            request
        );
        let extended = serde_json::to_value(ControlRequest::GetNodeInfo {
            include_metrics: true,
        })
        .unwrap();
        assert!(serde_json::from_value::<LegacyRequest>(extended).is_ok());

        let basic = serde_json::json!({
            "type": "node_info",
            "info": { "id":"test", "name":"test", "os": OsKind::Linux, "arch": Arch::X86_64,
                      "status":NodeStatus::Online, "permission":PermissionLevel::ReadOnly,
                      "resolution":null, "address":null }
        });
        let mut response = serde_json::from_value::<ControlResponse>(basic.clone()).unwrap();
        assert_eq!(serde_json::to_value(&response).unwrap(), basic);
        let ControlResponse::NodeInfo { load, link, .. } = &mut response else {
            panic!()
        };
        assert!(load.is_none() && link.is_none());
        *load = Some(NodeLoad {
            cpu_tenths_percent: None,
            used_memory_bytes: 1,
            total_memory_bytes: 2,
            uptime_secs: 3,
        });
        let LegacyResponse::NodeInfo { info } =
            serde_json::from_value(serde_json::to_value(response).unwrap()).unwrap();
        assert_eq!(info.id, NodeId::new("test"));
    }

    #[test]
    fn control_and_ipc_messages_roundtrip() {
        let req = ControlRequest::ExecCommand {
            command: "whoami".to_string(),
            cwd: None,
            timeout_secs: Some(30),
            env: BTreeMap::new(),
            shell: None,
        };
        let encoded = serde_json::to_string(&req).expect("serialize request");
        let decoded: ControlRequest = serde_json::from_str(&encoded).expect("deserialize request");
        assert_eq!(decoded, req);

        let fwd = IpcRequest::ForwardControl {
            node: "win-test".to_string(),
            request: req,
        };
        let enc_fwd = serde_json::to_string(&fwd).expect("serialize forward");
        let dec_fwd: IpcRequest = serde_json::from_str(&enc_fwd).expect("deserialize forward");
        assert_eq!(dec_fwd, fwd);

        let node_req = NodeIpcRequest::SetPermission {
            level: PermissionLevel::ReadOnly,
        };
        let enc_node = serde_json::to_string(&node_req).expect("serialize node ipc");
        let dec_node: NodeIpcRequest =
            serde_json::from_str(&enc_node).expect("deserialize node ipc");
        assert_eq!(dec_node, node_req);
    }

    #[test]
    fn normalized_rect_center_and_bounds() {
        let ok = NormalizedRect {
            x: 0.2,
            y: 0.4,
            width: 0.4,
            height: 0.2,
        };
        assert!(ok.is_valid());
        assert!((ok.center().0 - 0.4).abs() < 0.001);
        assert!((ok.center().1 - 0.5).abs() < 0.001);
    }

    #[test]
    fn android_status_and_operations_stay_backward_compatible() {
        let legacy = serde_json::json!({
            "type": "android_status",
            "api_level": 34,
            "read_only": false,
            "shizuku": "disabled",
            "allowed_packages": ["org.jellyfin.androidtv"],
            "active_package": null
        });
        let decoded: ControlResponse = serde_json::from_value(legacy).unwrap();
        assert!(matches!(
            decoded,
            ControlResponse::AndroidStatus {
                global_control: false,
                staging_dir: None,
                ..
            }
        ));

        for op in [
            AndroidOperation::ListApps {
                include_system: true,
            },
            AndroidOperation::StopApp {
                package: "org.jellyfin.androidtv".into(),
            },
            AndroidOperation::InstallApk {
                path: "app-debug.apk".into(),
            },
        ] {
            let encoded = serde_json::to_string(&op).unwrap();
            let roundtrip: AndroidOperation = serde_json::from_str(&encoded).unwrap();
            assert_eq!(roundtrip, op);
        }

        let apps_resp = ControlResponse::AndroidApps {
            apps: vec![AndroidAppInfo {
                package: "com.example.app".into(),
                label: "Example".into(),
                version_name: Some("1.0.0".into()),
                system: false,
                launchable: true,
            }],
        };
        let encoded_apps = serde_json::to_string(&apps_resp).unwrap();
        assert_eq!(
            serde_json::from_str::<ControlResponse>(&encoded_apps).unwrap(),
            apps_resp
        );

        let installed = ControlResponse::AndroidApkInstalled {
            mode: "shizuku_silent".into(),
            detail: "Success".into(),
        };
        let encoded_installed = serde_json::to_string(&installed).unwrap();
        assert_eq!(
            serde_json::from_str::<ControlResponse>(&encoded_installed).unwrap(),
            installed
        );
    }
}
