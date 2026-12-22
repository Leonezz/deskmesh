use deskmesh_protocol::{Arch, NodeId, OsKind, PairingCode};
use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;

/// Errors raised during identity, pairing, or trust store operations.
#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("peer not found in trust store: {0}")]
    PeerNotFound(NodeId),
    #[error("trust store I/O failure: {0}")]
    Io(String),
}

/// SHA-256 fingerprint of a node's long-term public key / certificate.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Fingerprint(pub String);

impl Fingerprint {
    pub fn new(hex: impl Into<String>) -> Self {
        Self(hex.into().to_ascii_lowercase())
    }

    /// Returns a 12-character short prefix suitable for mDNS TXT records and UI badges.
    pub fn short(&self) -> &str {
        let end = self.0.len().min(12);
        &self.0[..end]
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Local identity metadata for a DeskMesh controller or node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerIdentity {
    pub node_id: NodeId,
    pub display_name: String,
    pub fingerprint: Fingerprint,
    pub os: OsKind,
    pub arch: Arch,
}

/// Persisted trust entry stored in `trusted_peers.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub node_id: NodeId,
    pub display_name: String,
    pub fingerprint: Fingerprint,
    pub os: OsKind,
    pub arch: Arch,
    pub paired_at_unix_secs: u64,
}

/// State machine representing an in-progress SPAKE2 6-digit pairing session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingState {
    Idle,
    AwaitingCode {
        code: PairingCode,
        expires_at_unix_secs: u64,
        attempts_remaining: u8,
    },
    Verified {
        peer_fingerprint: Fingerprint,
    },
    Failed {
        reason: String,
    },
}

/// Persistence contract for trusted peer identities.
pub trait TrustStore: Send + Sync {
    fn list_peers(&self) -> Result<Vec<TrustedPeer>, CryptoError>;
    fn save_peer(&mut self, peer: TrustedPeer) -> Result<(), CryptoError>;
    fn remove_peer(&mut self, node_id: &NodeId) -> Result<(), CryptoError>;
    fn contains(&self, fingerprint: &Fingerprint) -> Result<bool, CryptoError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_normalizes_and_formats_short_prefix() {
        let fp = Fingerprint::new("A1B2C3D4E5F67890");
        assert_eq!(fp.to_string(), "a1b2c3d4e5f67890");
        assert_eq!(fp.short(), "a1b2c3d4e5f6");

        let tiny = Fingerprint::new("ABCD");
        assert_eq!(tiny.short(), "abcd");
    }
}
