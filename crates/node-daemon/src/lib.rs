use deskmesh_crypto::{
    FileTrustStore, NodeCertificate, PairingTicket, TrustStore, generate_pairing_code,
    unix_now_secs,
};
use deskmesh_discovery::{DiscoveredPeer, DiscoveryBackend, MdnsDiscovery};
use deskmesh_protocol::{
    Arch, NodeId, NodeInfo, NodeStatus, OsKind, PROTOCOL_VERSION, PairingCode, PermissionLevel,
};
use deskmesh_transport::QuicNodeServer;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use thiserror::Error;
use tokio::sync::RwLock;
use tracing::{info, warn};

/// Expand `~/.deskmesh/...` to the current user's home directory.
pub fn default_node_data_dir() -> PathBuf {
    let base = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join(".deskmesh").join("node")
}

/// Errors produced by `NodeService`.
#[derive(Debug, Error)]
pub enum NodeError {
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("transport error: {0}")]
    Transport(String),
}

/// Runtime configuration for a DeskMesh Node daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeConfig {
    pub node_id: NodeId,
    pub display_name: String,
    pub permission: PermissionLevel,
    pub listen_port: u16,
    pub enable_mdns: bool,
    pub data_dir: PathBuf,
}

impl Default for NodeConfig {
    fn default() -> Self {
        Self {
            node_id: NodeId::new("node-local"),
            display_name: "deskmesh-node".to_string(),
            permission: PermissionLevel::TestMode,
            listen_port: deskmesh_discovery::DEFAULT_QUIC_PORT,
            enable_mdns: true,
            data_dir: default_node_data_dir(),
        }
    }
}

/// Thread-safe emergency stop flag shared between the daemon, IPC, and GPUI shell.
#[derive(Debug, Clone, Default)]
pub struct KillSwitch {
    triggered: Arc<AtomicBool>,
}

impl KillSwitch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn trigger(&self) {
        self.triggered.store(true, Ordering::SeqCst);
    }

    pub fn reset(&self) {
        self.triggered.store(false, Ordering::SeqCst);
    }

    pub fn is_triggered(&self) -> bool {
        self.triggered.load(Ordering::SeqCst)
    }
}

/// Skeleton runtime holding Node configuration and emergency stop state.
#[derive(Debug, Clone)]
pub struct NodeRuntime {
    config: NodeConfig,
    kill_switch: KillSwitch,
}

impl NodeRuntime {
    pub fn new(config: NodeConfig) -> Self {
        Self {
            config,
            kill_switch: KillSwitch::new(),
        }
    }

    pub fn config(&self) -> &NodeConfig {
        &self.config
    }

    pub fn set_permission(&mut self, level: PermissionLevel) {
        self.config.permission = level;
    }

    pub fn kill_switch(&self) -> &KillSwitch {
        &self.kill_switch
    }
}

/// Live Node daemon combining Ed25519 identity, `FileTrustStore`, `QuicNodeServer`, and mDNS.
pub struct NodeService {
    config: NodeConfig,
    cert: NodeCertificate,
    trust_store: FileTrustStore,
    server: Arc<QuicNodeServer>,
    kill_switch: KillSwitch,
    mdns: Option<MdnsDiscovery>,
}

impl NodeService {
    /// Initialize identity, load trusted peers, bind QUIC server, and optionally start mDNS.
    pub fn start(config: NodeConfig) -> Result<Self, NodeError> {
        let cert = NodeCertificate::load_or_generate(&config.data_dir, &config.node_id)
            .map_err(|err| NodeError::Crypto(err.to_string()))?;
        let trust_path = config.data_dir.join("trusted_peers.json");
        let trust_store = FileTrustStore::load(trust_path)
            .map_err(|err| NodeError::Crypto(err.to_string()))?;

        let bind_addr: SocketAddr = format!("0.0.0.0:{}", config.listen_port)
            .parse()
            .expect("valid bind address");

        let info = NodeInfo {
            id: config.node_id.clone(),
            name: config.display_name.clone(),
            os: OsKind::current(),
            arch: Arch::current(),
            status: NodeStatus::Online,
            permission: config.permission,
            resolution: None,
            address: Some(bind_addr.to_string()),
        };

        let writer_store: Arc<RwLock<Box<dyn TrustStore>>> =
            Arc::new(RwLock::new(Box::new(trust_store.clone())));
        let verifier_store: Arc<dyn TrustStore> = Arc::new(trust_store.clone());

        let server = Arc::new(
            QuicNodeServer::bind(bind_addr, &cert, info.clone(), writer_store, verifier_store)
                .map_err(|err| NodeError::Transport(err.to_string()))?,
        );

        let mdns = if config.enable_mdns {
            match MdnsDiscovery::new() {
                Ok(discovery) => {
                    let announced = DiscoveredPeer {
                        id: config.node_id.clone(),
                        name: config.display_name.clone(),
                        os: OsKind::current(),
                        arch: Arch::current(),
                        short_fingerprint: cert.fingerprint.short().to_string(),
                        protocol_version: PROTOCOL_VERSION.to_string(),
                        addr: server.local_addr(),
                    };
                    if let Err(err) = discovery.advertise(&announced) {
                        warn!(error = %err, "mDNS advertise failed; continuing without multicast");
                    }
                    Some(discovery)
                }
                Err(err) => {
                    warn!(error = %err, "mDNS unavailable; continuing without multicast");
                    None
                }
            }
        } else {
            None
        };

        Ok(Self {
            config,
            cert,
            trust_store,
            server,
            kill_switch: KillSwitch::new(),
            mdns,
        })
    }

    pub fn config(&self) -> &NodeConfig {
        &self.config
    }

    pub fn certificate(&self) -> &NodeCertificate {
        &self.cert
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.server.local_addr()
    }

    pub fn trust_store(&self) -> &FileTrustStore {
        &self.trust_store
    }

    pub fn kill_switch(&self) -> &KillSwitch {
        &self.kill_switch
    }

    pub fn server(&self) -> Arc<QuicNodeServer> {
        self.server.clone()
    }

    /// Generate and activate a fresh 6-digit SPAKE2 pairing code.
    pub fn open_pairing_code(&self) -> PairingCode {
        let code = generate_pairing_code();
        self.server
            .set_pairing_ticket(PairingTicket::new(code.clone(), unix_now_secs()));
        info!(node_id = %self.config.node_id, code = %code, "activated 6-digit pairing code");
        code
    }

    /// Run the QUIC server accept loop until closed.
    pub async fn run(&self) {
        self.server.run().await;
    }

    /// Stop advertising and shut down the QUIC server.
    pub fn shutdown(&self) {
        if let Some(mdns) = &self.mdns {
            let _ = mdns.stop_advertising();
        }
        self.server.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_switch_triggers_and_resets_across_clones() {
        let ks = KillSwitch::new();
        let cloned = ks.clone();

        assert!(!ks.is_triggered());
        ks.trigger();
        assert!(cloned.is_triggered());
        cloned.reset();
        assert!(!ks.is_triggered());
    }
}
