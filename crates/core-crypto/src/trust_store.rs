use crate::{CryptoError, Fingerprint, TrustStore, TrustedPeer};
use deskmesh_protocol::NodeId;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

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

impl TrustStore for InMemoryTrustStore {
    fn list_peers(&self) -> Result<Vec<TrustedPeer>, CryptoError> {
        let guard = self
            .peers
            .read()
            .map_err(|_| CryptoError::Io("trust store read lock poisoned".to_string()))?;
        Ok(guard.clone())
    }

    fn save_peer(&mut self, peer: TrustedPeer) -> Result<(), CryptoError> {
        let mut guard = self
            .peers
            .write()
            .map_err(|_| CryptoError::Io("trust store write lock poisoned".to_string()))?;
        guard.retain(|existing| existing.node_id != peer.node_id);
        guard.push(peer);
        Ok(())
    }

    fn remove_peer(&mut self, node_id: &NodeId) -> Result<(), CryptoError> {
        let mut guard = self
            .peers
            .write()
            .map_err(|_| CryptoError::Io("trust store write lock poisoned".to_string()))?;
        let before = guard.len();
        guard.retain(|existing| &existing.node_id != node_id);
        if guard.len() == before {
            return Err(CryptoError::PeerNotFound(node_id.clone()));
        }
        Ok(())
    }

    fn contains(&self, fingerprint: &Fingerprint) -> Result<bool, CryptoError> {
        let guard = self
            .peers
            .read()
            .map_err(|_| CryptoError::Io("trust store read lock poisoned".to_string()))?;
        Ok(guard.iter().any(|p| &p.fingerprint == fingerprint))
    }

    fn get_by_fingerprint(
        &self,
        fingerprint: &Fingerprint,
    ) -> Result<Option<TrustedPeer>, CryptoError> {
        let guard = self
            .peers
            .read()
            .map_err(|_| CryptoError::Io("trust store read lock poisoned".to_string()))?;
        Ok(guard.iter().find(|p| &p.fingerprint == fingerprint).cloned())
    }
}

/// JSON-file-backed `TrustStore` persisting `trusted_peers.json` atomically.
#[derive(Debug, Clone)]
pub struct FileTrustStore {
    path: PathBuf,
    inner: Arc<RwLock<Vec<TrustedPeer>>>,
}

impl FileTrustStore {
    /// Load an existing `trusted_peers.json` or initialize an empty store targeting `path`.
    pub fn load(path: impl Into<PathBuf>) -> Result<Self, CryptoError> {
        let path = path.into();
        let peers = if path.exists() {
            let content = fs::read_to_string(&path)
                .map_err(|err| CryptoError::Io(format!("read {}: {err}", path.display())))?;
            serde_json::from_str::<Vec<TrustedPeer>>(&content)
                .map_err(|err| CryptoError::Io(format!("parse {}: {err}", path.display())))?
        } else {
            Vec::new()
        };

        Ok(Self {
            path,
            inner: Arc::new(RwLock::new(peers)),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn flush(&self, peers: &[TrustedPeer]) -> Result<(), CryptoError> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|err| {
                    CryptoError::Io(format!("create dir {}: {err}", parent.display()))
                })?;
            }
        }
        let encoded = serde_json::to_vec_pretty(peers)
            .map_err(|err| CryptoError::Io(format!("serialize trust store: {err}")))?;
        let tmp_path = self.path.with_extension("json.tmp");
        fs::write(&tmp_path, encoded)
            .map_err(|err| CryptoError::Io(format!("write {}: {err}", tmp_path.display())))?;
        fs::rename(&tmp_path, &self.path)
            .map_err(|err| CryptoError::Io(format!("rename to {}: {err}", self.path.display())))?;
        Ok(())
    }
}

impl TrustStore for FileTrustStore {
    fn list_peers(&self) -> Result<Vec<TrustedPeer>, CryptoError> {
        let guard = self
            .inner
            .read()
            .map_err(|_| CryptoError::Io("trust store read lock poisoned".to_string()))?;
        Ok(guard.clone())
    }

    fn save_peer(&mut self, peer: TrustedPeer) -> Result<(), CryptoError> {
        let mut guard = self
            .inner
            .write()
            .map_err(|_| CryptoError::Io("trust store write lock poisoned".to_string()))?;
        guard.retain(|existing| existing.node_id != peer.node_id);
        guard.push(peer);
        self.flush(&guard)
    }

    fn remove_peer(&mut self, node_id: &NodeId) -> Result<(), CryptoError> {
        let mut guard = self
            .inner
            .write()
            .map_err(|_| CryptoError::Io("trust store write lock poisoned".to_string()))?;
        let before = guard.len();
        guard.retain(|existing| &existing.node_id != node_id);
        if guard.len() == before {
            return Err(CryptoError::PeerNotFound(node_id.clone()));
        }
        self.flush(&guard)
    }

    fn contains(&self, fingerprint: &Fingerprint) -> Result<bool, CryptoError> {
        let guard = self
            .inner
            .read()
            .map_err(|_| CryptoError::Io("trust store read lock poisoned".to_string()))?;
        Ok(guard.iter().any(|p| &p.fingerprint == fingerprint))
    }

    fn get_by_fingerprint(
        &self,
        fingerprint: &Fingerprint,
    ) -> Result<Option<TrustedPeer>, CryptoError> {
        let guard = self
            .inner
            .read()
            .map_err(|_| CryptoError::Io("trust store read lock poisoned".to_string()))?;
        Ok(guard.iter().find(|p| &p.fingerprint == fingerprint).cloned())
    }
}
