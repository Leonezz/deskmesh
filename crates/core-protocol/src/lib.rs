use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;

/// Protocol version advertised in mDNS TXT records and control handshakes.
pub const PROTOCOL_VERSION: &str = "0.1.0";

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
}

impl OsKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::MacOs => "macOS",
            Self::Windows => "Windows",
            Self::Linux => "Linux",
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

/// Control-plane RPC request messages sent over `StreamKind::Control`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlRequest {
    Ping,
    GetNodeInfo,
    SetPermission {
        level: PermissionLevel,
    },
    TriggerKillSwitch,
    ResetKillSwitch,
    ExecCommand {
        command: String,
        cwd: Option<String>,
        timeout_secs: Option<u64>,
    },
}

/// Control-plane RPC response messages returned over `StreamKind::Control`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlResponse {
    Pong,
    NodeInfo {
        info: NodeInfo,
    },
    Ack,
    CommandResult {
        exit_code: i32,
        stdout: String,
        stderr: String,
        truncated: bool,
    },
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
        };

        let encoded = serde_json::to_string(&info).expect("serialize NodeInfo");
        let decoded: NodeInfo = serde_json::from_str(&encoded).expect("deserialize NodeInfo");
        assert_eq!(decoded, info);
    }

    #[test]
    fn control_messages_roundtrip() {
        let req = ControlRequest::ExecCommand {
            command: "whoami".to_string(),
            cwd: None,
            timeout_secs: Some(30),
        };
        let encoded = serde_json::to_string(&req).expect("serialize request");
        let decoded: ControlRequest = serde_json::from_str(&encoded).expect("deserialize request");
        assert_eq!(decoded, req);
    }
}
