use deskmesh_protocol::{NodeId, PermissionLevel};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Runtime configuration for a DeskMesh Node daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeConfig {
    pub node_id: NodeId,
    pub display_name: String,
    pub permission: PermissionLevel,
    pub listen_port: u16,
    pub enable_mdns: bool,
}

impl Default for NodeConfig {
    fn default() -> Self {
        Self {
            node_id: NodeId::new("node-local"),
            display_name: "deskmesh-node".to_string(),
            permission: PermissionLevel::TestMode,
            listen_port: deskmesh_discovery::DEFAULT_QUIC_PORT,
            enable_mdns: true,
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
