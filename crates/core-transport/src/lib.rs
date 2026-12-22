use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use thiserror::Error;

/// First-byte prefix identifying the purpose of a multiplexed QUIC stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum StreamKind {
    Control = 0x01,
    FileTransfer = 0x02,
}

impl StreamKind {
    pub fn from_prefix(byte: u8) -> Option<Self> {
        match byte {
            0x01 => Some(Self::Control),
            0x02 => Some(Self::FileTransfer),
            _ => None,
        }
    }
}

/// Configuration for the QUIC + mTLS transport layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportConfig {
    pub bind_addr: SocketAddr,
    pub keepalive_secs: u64,
    pub idle_timeout_secs: u64,
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            bind_addr: "0.0.0.0:48120".parse().expect("valid default socket addr"),
            keepalive_secs: 10,
            idle_timeout_secs: 30,
        }
    }
}

/// Progress update emitted while streaming a file over `StreamKind::FileTransfer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransferProgress {
    pub transfer_id: String,
    pub bytes_transferred: u64,
    pub total_bytes: u64,
    pub completed: bool,
}

/// Errors produced by the QUIC transport layer.
#[derive(Debug, Error)]
pub enum TransportError {
    #[error("unknown stream kind prefix: 0x{0:02x}")]
    UnknownStreamPrefix(u8),
    #[error("connection closed: {0}")]
    Disconnected(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_kind_prefix_roundtrip() {
        assert_eq!(
            StreamKind::from_prefix(StreamKind::Control as u8),
            Some(StreamKind::Control)
        );
        assert_eq!(
            StreamKind::from_prefix(StreamKind::FileTransfer as u8),
            Some(StreamKind::FileTransfer)
        );
        assert_eq!(StreamKind::from_prefix(0xff), None);
    }
}
