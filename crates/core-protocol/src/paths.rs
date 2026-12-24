use directories::BaseDirs;
use std::path::PathBuf;

/// Unified cross-platform filesystem and local IPC path layout for DeskMesh.
pub struct DeskMeshPaths;

impl DeskMeshPaths {
    fn home_dir() -> PathBuf {
        BaseDirs::new()
            .map(|b| b.home_dir().to_path_buf())
            .or_else(|| {
                std::env::var("HOME")
                    .or_else(|_| std::env::var("USERPROFILE"))
                    .ok()
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| PathBuf::from("."))
    }

    /// Root DeskMesh data directory (`~/.deskmesh`).
    pub fn data_root() -> PathBuf {
        Self::home_dir().join(".deskmesh")
    }

    /// Default data directory for Controller identity, trust store, and audit log.
    pub fn controller_data_dir() -> PathBuf {
        Self::data_root().join("controller")
    }

    /// Default data directory for Node identity and trust store.
    pub fn node_data_dir() -> PathBuf {
        Self::data_root().join("node")
    }

    /// Data directory used by a privileged system-wide Node service (`C:\ProgramData\DeskMesh\node` on Windows).
    pub fn system_service_node_data_dir() -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            let root = std::env::var("ProgramData")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| r"C:\ProgramData".to_string());
            PathBuf::from(root).join("DeskMesh").join("node")
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self::node_data_dir()
        }
    }

    /// Default location for persisted Linux Wayland `xdg-desktop-portal` restore tokens.
    pub fn wayland_restore_token_path() -> PathBuf {
        Self::data_root().join("wayland_portal_token")
    }

    /// Directory holding local Unix domain sockets (prefers `$XDG_RUNTIME_DIR/deskmesh` on Linux).
    pub fn runtime_dir() -> PathBuf {
        #[cfg(target_os = "linux")]
        if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR")
            && !xdg.is_empty()
        {
            return PathBuf::from(xdg).join("deskmesh");
        }
        Self::data_root()
    }

    /// Default local IPC endpoint for the Controller daemon.
    pub fn controller_ipc_path() -> String {
        if cfg!(windows) {
            r"\\.\pipe\deskmesh-controller".to_string()
        } else {
            Self::runtime_dir()
                .join("controller.sock")
                .to_string_lossy()
                .into_owned()
        }
    }

    /// Default local IPC endpoint for the Node daemon.
    pub fn node_ipc_path() -> String {
        if cfg!(windows) {
            r"\\.\pipe\deskmesh-node".to_string()
        } else {
            Self::runtime_dir()
                .join("node.sock")
                .to_string_lossy()
                .into_owned()
        }
    }

    /// Default local IPC endpoint for the split-privilege Desktop Worker.
    pub fn worker_ipc_path() -> String {
        if cfg!(windows) {
            r"\\.\pipe\deskmesh-worker".to_string()
        } else {
            Self::runtime_dir()
                .join("worker.sock")
                .to_string_lossy()
                .into_owned()
        }
    }

    /// Expand a leading `~/` prefix to the current user's home directory.
    pub fn expand_tilde(raw: &str) -> String {
        if let Some(rest) = raw.strip_prefix("~/") {
            return Self::home_dir().join(rest).to_string_lossy().into_owned();
        }
        raw.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_tilde_leaves_absolute_paths_untouched() {
        assert_eq!(
            DeskMeshPaths::expand_tilde("/tmp/deskmesh.sock"),
            "/tmp/deskmesh.sock"
        );
        let expanded = DeskMeshPaths::expand_tilde("~/.deskmesh/test.sock");
        assert!(!expanded.starts_with("~/"));
        assert!(expanded.ends_with("test.sock"));
    }

    #[test]
    fn default_ipc_paths_are_distinct() {
        let ctrl = DeskMeshPaths::controller_ipc_path();
        let node = DeskMeshPaths::node_ipc_path();
        let worker = DeskMeshPaths::worker_ipc_path();
        assert_ne!(ctrl, node);
        assert_ne!(ctrl, worker);
        assert_ne!(node, worker);
    }
}
