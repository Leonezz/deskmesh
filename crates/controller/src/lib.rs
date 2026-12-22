use deskmesh_discovery::DiscoveredPeer;
use deskmesh_protocol::{NodeId, NodeInfo, NodeStatus};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Runtime configuration for a DeskMesh Controller daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerConfig {
    pub ipc_path: String,
    pub enable_mdns: bool,
}

impl Default for ControllerConfig {
    fn default() -> Self {
        Self {
            ipc_path: default_ipc_path(),
            enable_mdns: true,
        }
    }
}

fn default_ipc_path() -> String {
    if cfg!(windows) {
        r"\\.\pipe\deskmesh-controller".to_string()
    } else {
        "~/.deskmesh/controller.sock".to_string()
    }
}

/// In-memory registry tracking paired nodes and unauthenticated LAN discoveries.
#[derive(Debug, Default, Clone)]
pub struct NodeRegistry {
    paired: BTreeMap<String, NodeInfo>,
    discovered: BTreeMap<String, DiscoveredPeer>,
    emergency_stopped: bool,
}

impl NodeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert_paired(&mut self, mut info: NodeInfo) {
        if self.emergency_stopped && info.status == NodeStatus::Online {
            info.status = NodeStatus::Paused;
        }
        self.paired.insert(info.id.as_str().to_string(), info);
    }

    pub fn upsert_discovered(&mut self, peer: DiscoveredPeer) {
        self.discovered.insert(peer.id.as_str().to_string(), peer);
    }

    pub fn remove_discovered(&mut self, node_id: &NodeId) {
        self.discovered.remove(node_id.as_str());
    }

    pub fn list_paired(&self) -> Vec<NodeInfo> {
        self.paired.values().cloned().collect()
    }

    pub fn list_discovered(&self) -> Vec<DiscoveredPeer> {
        self.discovered.values().cloned().collect()
    }

    pub fn is_emergency_stopped(&self) -> bool {
        self.emergency_stopped
    }

    pub fn set_emergency_stop(&mut self, active: bool) {
        self.emergency_stopped = active;
        for node in self.paired.values_mut() {
            if active && node.status == NodeStatus::Online {
                node.status = NodeStatus::Paused;
            } else if !active && node.status == NodeStatus::Paused {
                node.status = NodeStatus::Online;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmesh_protocol::{Arch, OsKind, PermissionLevel};

    #[test]
    fn registry_tracks_nodes_and_emergency_stop() {
        let mut registry = NodeRegistry::new();
        registry.upsert_paired(NodeInfo {
            id: NodeId::new("win-01"),
            name: "win-test".to_string(),
            os: OsKind::Windows,
            arch: Arch::X86_64,
            status: NodeStatus::Online,
            permission: PermissionLevel::TestMode,
            resolution: Some("1920x1080".to_string()),
            address: None,
        });

        assert_eq!(registry.list_paired().len(), 1);
        registry.set_emergency_stop(true);
        assert!(registry.is_emergency_stopped());
        assert_eq!(registry.list_paired()[0].status, NodeStatus::Paused);

        registry.set_emergency_stop(false);
        assert!(!registry.is_emergency_stopped());
        assert_eq!(registry.list_paired()[0].status, NodeStatus::Online);
    }
}
