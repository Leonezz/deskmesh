pub mod endpoint;
pub mod framing;
pub mod ipc;
pub mod tls;
pub mod transfer;

use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use thiserror::Error;

pub use endpoint::{ControlHandler, ControlSession, QuicControllerClient, QuicNodeServer};
pub use framing::{
    ALPN_CONTROL, ALPN_PAIRING, MAX_FRAME_BYTES, StreamKind, read_frame, read_stream_kind,
    write_frame, write_stream_kind,
};
pub use ipc::{default_controller_ipc_path, default_worker_ipc_path, expand_ipc_path, ipc_call, serve_ipc};
pub use tls::{build_client_config, build_server_config, extract_alpn, extract_peer_fingerprint};
pub use transfer::{handle_incoming_file_transfer, hash_file, pull_file_stream, push_file_stream};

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
    #[error("bind failed: {0}")]
    Bind(String),
    #[error("connect failed: {0}")]
    Connect(String),
    #[error("TLS error: {0}")]
    Tls(String),
    #[error("stream I/O error: {0}")]
    Stream(String),
    #[error("codec error: {0}")]
    Codec(String),
    #[error("pairing failed: {0}")]
    Pairing(String),
    #[error("protocol error: {0}")]
    Protocol(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_kind_prefix_roundtrip() {
        assert_eq!(
            StreamKind::from_prefix(StreamKind::Pairing as u8),
            Some(StreamKind::Pairing)
        );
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
