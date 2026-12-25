use crate::{CryptoError, Fingerprint, TrustStore, TrustedPeer};
use deskmesh_protocol::{NodeId, atomic_write};
use parking_lot::RwLock;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// In-memory thread-safe `TrustStore` suitable for tests and runtime sharing with TLS verifiers.
#[derive(Debug, Default, Clone)]
pub struct InMemoryTrustStore {
    peers: Arc<RwLock<Vec<TrustedPeer>>>,
}

impl InMemoryTrustStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_peers(peers: Vec<TrustedPeer>) -> Self {
        Self {
            peers: Arc::new(RwLock::new(peers)),
        }
    }
}

fn dedup_peers(peers: Vec<TrustedPeer>) -> (Vec<TrustedPeer>, bool) {
    let mut result: Vec<TrustedPeer> = Vec::with_capacity(peers.len());
    let mut changed = false;
    for peer in peers {
        if let Some(pos) = result
            .iter()
            .position(|e| e.node_id == peer.node_id || e.fingerprint == peer.fingerprint)
        {
            changed = true;
            let mut winner = peer;
            let mut idx = 0;
            while idx < result.len() {
                if result[idx].node_id == winner.node_id
                    || result[idx].fingerprint == winner.fingerprint
                {
                    let existing = result.remove(idx);
                    if existing.paired_at_unix_secs > winner.paired_at_unix_secs {
                        winner = existing;
                    }
                } else {
                    idx += 1;
                }
            }
            let insert_at = pos.min(result.len());
            result.insert(insert_at, winner);
        } else {
            result.push(peer);
        }
    }
    (result, changed)
}

impl TrustStore for InMemoryTrustStore {
    fn list_peers(&self) -> Result<Vec<TrustedPeer>, CryptoError> {
        Ok(self.peers.read().clone())
    }

    fn save_peer(&self, peer: TrustedPeer) -> Result<(), CryptoError> {
        let mut guard = self.peers.write();
        guard.retain(|existing| {
            existing.node_id != peer.node_id && existing.fingerprint != peer.fingerprint
        });
        guard.push(peer);
        Ok(())
    }

    fn remove_peer(&self, node_id: &NodeId) -> Result<(), CryptoError> {
        let mut guard = self.peers.write();
        let before = guard.len();
        guard.retain(|existing| &existing.node_id != node_id);
        if guard.len() == before {
            return Err(CryptoError::PeerNotFound(node_id.clone()));
        }
        Ok(())
    }

    fn contains(&self, fingerprint: &Fingerprint) -> Result<bool, CryptoError> {
        Ok(self
            .peers
            .read()
            .iter()
            .any(|p| &p.fingerprint == fingerprint))
    }

    fn get_by_fingerprint(
        &self,
        fingerprint: &Fingerprint,
    ) -> Result<Option<TrustedPeer>, CryptoError> {
        Ok(self
            .peers
            .read()
            .iter()
            .find(|p| &p.fingerprint == fingerprint)
            .cloned())
    }
}

/// JSON-file-backed `TrustStore` persisting `trusted_peers.json` atomically.
#[derive(Debug, Clone)]
pub struct FileTrustStore {
    path: PathBuf,
    inner: InMemoryTrustStore,
}

impl FileTrustStore {
    /// Load an existing `trusted_peers.json` or initialize an empty store targeting `path`.
    pub fn load(path: impl Into<PathBuf>) -> Result<Self, CryptoError> {
        let path = path.into();
        let (peers, changed) = if path.exists() {
            let content = fs::read_to_string(&path)
                .map_err(|err| CryptoError::Io(format!("read {}: {err}", path.display())))?;
            let parsed = serde_json::from_str::<Vec<TrustedPeer>>(&content)
                .map_err(|err| CryptoError::Io(format!("parse {}: {err}", path.display())))?;
            dedup_peers(parsed)
        } else {
            (Vec::new(), false)
        };

        let store = Self {
            path,
            inner: InMemoryTrustStore::from_peers(peers),
        };
        if changed {
            let guard = store.inner.peers.read();
            store.flush(&guard)?;
        }
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn flush(&self, peers: &[TrustedPeer]) -> Result<(), CryptoError> {
        let encoded = serde_json::to_vec_pretty(peers)
            .map_err(|err| CryptoError::Io(format!("serialize trust store: {err}")))?;
        atomic_write(&self.path, &encoded, true)
            .map_err(|err| CryptoError::Io(format!("write {}: {err}", self.path.display())))
    }
}

impl TrustStore for FileTrustStore {
    fn list_peers(&self) -> Result<Vec<TrustedPeer>, CryptoError> {
        self.inner.list_peers()
    }

    fn save_peer(&self, peer: TrustedPeer) -> Result<(), CryptoError> {
        let mut guard = self.inner.peers.write();
        guard.retain(|existing| {
            existing.node_id != peer.node_id && existing.fingerprint != peer.fingerprint
        });
        guard.push(peer);
        self.flush(&guard)
    }

    fn remove_peer(&self, node_id: &NodeId) -> Result<(), CryptoError> {
        let mut guard = self.inner.peers.write();
        let before = guard.len();
        guard.retain(|existing| &existing.node_id != node_id);
        if guard.len() == before {
            return Err(CryptoError::PeerNotFound(node_id.clone()));
        }
        self.flush(&guard)
    }

    fn contains(&self, fingerprint: &Fingerprint) -> Result<bool, CryptoError> {
        self.inner.contains(fingerprint)
    }

    fn get_by_fingerprint(
        &self,
        fingerprint: &Fingerprint,
    ) -> Result<Option<TrustedPeer>, CryptoError> {
        self.inner.get_by_fingerprint(fingerprint)
    }
}
