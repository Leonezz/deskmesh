use deskmesh_protocol::{Arch, NodeId, OsKind};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use thiserror::Error;

/// DNS-SD / mDNS service type advertised by DeskMesh nodes on the local network.
pub const MDNS_SERVICE_TYPE: &str = "_deskmesh._tcp.local.";

/// Default UDP port planned for QUIC transport.
pub const DEFAULT_QUIC_PORT: u16 = 48120;

/// Errors raised by LAN discovery backends.
#[derive(Debug, Error)]
pub enum DiscoveryError {
    #[error("discovery backend unavailable: {0}")]
    Unavailable(String),
    #[error("invalid peer announcement: {0}")]
    InvalidAnnouncement(String),
}

/// A peer discovered on the LAN via mDNS or entered manually (e.g., Tailscale IP).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredPeer {
    pub id: NodeId,
    pub name: String,
    pub os: OsKind,
    pub arch: Arch,
    pub short_fingerprint: String,
    pub protocol_version: String,
    pub addr: SocketAddr,
}

/// Events emitted by a `DiscoveryBackend`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryEvent {
    PeerFound(DiscoveredPeer),
    PeerLost(NodeId),
}

/// Platform-agnostic interface for advertising and browsing DeskMesh peers.
pub trait DiscoveryBackend: Send + Sync {
    fn advertise(&self, peer: &DiscoveredPeer) -> Result<(), DiscoveryError>;
    fn stop_advertising(&self) -> Result<(), DiscoveryError>;
    fn poll_events(&self) -> Result<Vec<DiscoveryEvent>, DiscoveryError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_type_matches_spec() {
        assert_eq!(MDNS_SERVICE_TYPE, "_deskmesh._tcp.local.");
    }
}
