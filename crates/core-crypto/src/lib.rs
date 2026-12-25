pub mod identity;
pub mod pairing;
pub mod trust_store;

use deskmesh_protocol::{Arch, NodeId, OsKind};
use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;

pub use identity::{NodeCertificate, fingerprint_from_cert_der};
pub use pairing::{
    ControllerPairer, DEFAULT_MAX_PAIRING_ATTEMPTS, DEFAULT_PAIRING_TTL_SECS, NodePairer,
    PairChallenge, PairComplete, PairConfirm, PairInit, PairingFrame, PairingTicket,
    generate_pairing_code, unix_now_secs,
};
pub use trust_store::{FileTrustStore, InMemoryTrustStore};

/// Errors raised during identity, pairing, or trust store operations.
#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("peer not found in trust store: {0}")]
    PeerNotFound(NodeId),
    #[error("key generation failed: {0}")]
    KeyGeneration(String),
    #[error("certificate error: {0}")]
    Certificate(String),
    #[error("pairing failed: {0}")]
    PairingFailed(String),
    #[error("trust store I/O failure: {0}")]
    Io(String),
}

/// SHA-256 fingerprint of a node's long-term X.509 certificate (lowercase hex).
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

/// Thread-safe persistence contract for trusted peer identities.
///
/// Uses interior mutability (`&self`) so a single `Arc<dyn TrustStore>` can be shared
/// directly between TLS certificate verifiers and pairing handlers.
pub trait TrustStore: Send + Sync {
    fn list_peers(&self) -> Result<Vec<TrustedPeer>, CryptoError>;
    fn save_peer(&self, peer: TrustedPeer) -> Result<(), CryptoError>;
    fn remove_peer(&self, node_id: &NodeId) -> Result<(), CryptoError>;
    fn contains(&self, fingerprint: &Fingerprint) -> Result<bool, CryptoError>;
    fn get_by_fingerprint(
        &self,
        fingerprint: &Fingerprint,
    ) -> Result<Option<TrustedPeer>, CryptoError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmesh_protocol::PairingCode;

    fn test_identity(id: &str, name: &str, os: OsKind, fp: &str) -> PeerIdentity {
        PeerIdentity {
            node_id: NodeId::new(id),
            display_name: name.to_string(),
            fingerprint: Fingerprint::new(fp),
            os,
            arch: Arch::X86_64,
        }
    }

    #[test]
    fn fingerprint_normalizes_and_formats_short_prefix() {
        let fp = Fingerprint::new("A1B2C3D4E5F67890");
        assert_eq!(fp.to_string(), "a1b2c3d4e5f67890");
        assert_eq!(fp.short(), "a1b2c3d4e5f6");

        let tiny = Fingerprint::new("ABCD");
        assert_eq!(tiny.short(), "abcd");
    }

    #[test]
    fn ed25519_cert_persists_and_preserves_fingerprint() {
        let dir = tempfile::tempdir().expect("tempdir");
        let node_id = NodeId::new("node-win-01");

        let first = NodeCertificate::load_or_generate(dir.path(), &node_id).expect("generate cert");
        let reloaded =
            NodeCertificate::load_or_generate(dir.path(), &node_id).expect("reload cert");

        assert_eq!(first.cert_der, reloaded.cert_der);
        assert_eq!(first.fingerprint, reloaded.fingerprint);
        assert_eq!(first.fingerprint.to_string().len(), 64);
    }

    #[test]
    fn file_trust_store_atomic_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("trusted_peers.json");
        let store = FileTrustStore::load(&path).expect("load empty store");

        let peer = TrustedPeer {
            node_id: NodeId::new("win-01"),
            display_name: "win-test".to_string(),
            fingerprint: Fingerprint::new("deadbeef01234567"),
            os: OsKind::Windows,
            arch: Arch::X86_64,
            paired_at_unix_secs: 1_700_000_000,
        };

        store.save_peer(peer.clone()).expect("save peer");
        assert!(store.contains(&peer.fingerprint).expect("contains"));

        let reloaded = FileTrustStore::load(&path).expect("reload store");
        assert_eq!(reloaded.list_peers().expect("list"), vec![peer.clone()]);

        reloaded.remove_peer(&peer.node_id).expect("remove peer");
        assert!(!reloaded.contains(&peer.fingerprint).expect("not contains"));
    }

    #[test]
    fn trust_store_replaces_same_fingerprint_and_dedups_on_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("trusted_peers.json");
        let fp =
            Fingerprint::new("778a122301965c8fc39cc586a8fb9402d2386138b4f40fc367fcba7d268598b8");

        let older = TrustedPeer {
            node_id: NodeId::new("node-local"),
            display_name: "deskmesh-node".to_string(),
            fingerprint: fp.clone(),
            os: OsKind::Windows,
            arch: Arch::X86_64,
            paired_at_unix_secs: 1_700_000_001,
        };
        let newer = TrustedPeer {
            node_id: NodeId::new("node-deskmesh-node"),
            display_name: "deskmesh-node".to_string(),
            fingerprint: fp.clone(),
            os: OsKind::Windows,
            arch: Arch::X86_64,
            paired_at_unix_secs: 1_700_000_002,
        };

        // Pre-populate duplicate fingerprint entries on disk to verify load self-heals.
        std::fs::write(
            &path,
            serde_json::to_vec_pretty(&vec![older.clone(), newer.clone()]).expect("json"),
        )
        .expect("write duplicates");

        let store = FileTrustStore::load(&path).expect("load dedup");
        let peers = store.list_peers().expect("list");
        assert_eq!(peers, vec![newer.clone()]);

        // Re-reading from disk confirms the deduplicated file was persisted.
        let disk_peers: Vec<TrustedPeer> =
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("parse");
        assert_eq!(disk_peers, vec![newer]);

        // Saving a peer with the same fingerprint under a third ID replaces the old entry.
        let renamed = TrustedPeer {
            node_id: NodeId::new("node-win-renamed"),
            display_name: "win-renamed".to_string(),
            fingerprint: fp,
            os: OsKind::Windows,
            arch: Arch::X86_64,
            paired_at_unix_secs: 1_700_000_003,
        };
        store.save_peer(renamed.clone()).expect("save renamed");
        assert_eq!(store.list_peers().expect("list after save"), vec![renamed]);
    }

    #[test]
    fn spake2_pairing_happy_path() {
        let code = generate_pairing_code();
        let now = 1_700_000_000;
        let mut ticket = PairingTicket::new(code.clone(), now);

        let controller_id = test_identity("mac-01", "mac-dev", OsKind::MacOs, &"11".repeat(32));
        let node_id = test_identity("win-01", "win-test", OsKind::Windows, &"22".repeat(32));

        let (mut controller, init) = ControllerPairer::start(&code, &controller_id);
        let (node, challenge) = NodePairer::respond(
            &mut ticket,
            &node_id,
            init,
            &controller_id.fingerprint,
            now + 10,
        )
        .expect("node respond");
        let confirm = controller
            .handle_challenge(challenge, &node_id.fingerprint)
            .expect("controller handle challenge");
        let (complete, trusted_controller) = node.verify_confirm(confirm).expect("node verify");
        let trusted_node = controller
            .verify_complete(complete)
            .expect("controller verify complete");

        assert_eq!(trusted_controller.fingerprint, controller_id.fingerprint);
        assert_eq!(trusted_node.fingerprint, node_id.fingerprint);
    }

    #[test]
    fn spake2_wrong_code_fails_and_decrements_attempts() {
        let real_code = PairingCode::new("123456").expect("valid");
        let wrong_code = PairingCode::new("654321").expect("valid");
        let now = 1_700_000_000;
        let mut ticket = PairingTicket::new(real_code, now);

        let controller_id = test_identity("mac-01", "mac-dev", OsKind::MacOs, &"aa".repeat(32));
        let node_id = test_identity("win-01", "win-test", OsKind::Windows, &"bb".repeat(32));

        let (mut controller, init) = ControllerPairer::start(&wrong_code, &controller_id);
        let (node, challenge) =
            NodePairer::respond(&mut ticket, &node_id, init, &controller_id.fingerprint, now)
                .expect("node respond");
        assert_eq!(ticket.attempts_remaining, DEFAULT_MAX_PAIRING_ATTEMPTS - 1);

        let confirm = controller
            .handle_challenge(challenge, &node_id.fingerprint)
            .expect("controller computes MAC");
        assert!(node.verify_confirm(confirm).is_err());
    }

    #[test]
    fn spake2_mitm_cert_fingerprint_mismatch_is_rejected() {
        let code = PairingCode::new("482913").expect("valid");
        let now = 1_700_000_000;
        let mut ticket = PairingTicket::new(code.clone(), now);

        let controller_id = test_identity("mac-01", "mac-dev", OsKind::MacOs, &"11".repeat(32));
        let node_id = test_identity("linux-01", "linux-test", OsKind::Linux, &"22".repeat(32));
        let attacker_fp = Fingerprint::new("99".repeat(32));

        let (mut controller, init) = ControllerPairer::start(&code, &controller_id);
        let (node, challenge) =
            NodePairer::respond(&mut ticket, &node_id, init, &controller_id.fingerprint, now)
                .expect("node respond");
        assert!(
            controller
                .handle_challenge(challenge, &attacker_fp)
                .is_err()
        );
        drop(node);
    }

    #[test]
    fn spake2_expired_ticket_is_rejected() {
        let code = PairingCode::new("705218").expect("valid");
        let now = 1_700_000_000;
        let mut ticket = PairingTicket::new(code.clone(), now);

        let controller_id = test_identity("mac-01", "mac-dev", OsKind::MacOs, &"33".repeat(32));
        let node_id = test_identity("linux-01", "linux-test", OsKind::Linux, &"44".repeat(32));
        let (_, init) = ControllerPairer::start(&code, &controller_id);

        assert!(
            NodePairer::respond(
                &mut ticket,
                &node_id,
                init,
                &controller_id.fingerprint,
                now + DEFAULT_PAIRING_TTL_SECS + 1,
            )
            .is_err()
        );
    }
}
