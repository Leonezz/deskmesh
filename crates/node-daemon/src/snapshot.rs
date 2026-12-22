use deskmesh_protocol::PermissionLevel;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use thiserror::Error;

/// Errors raised when invoking VM snapshot rollback providers.
#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("kill switch active; snapshot rollback suspended")]
    SuspendedByKillSwitch,
    #[error("unknown snapshot provider '{0}' (supported: parallels, hyperv, proxmox)")]
    UnknownProvider(String),
    #[error("snapshot command failed: {0}")]
    CommandFailed(String),
}

/// Provider abstraction for rolling back a test VM to a clean snapshot.
pub trait SnapshotProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn build_args(&self, target: &str, snapshot: &str) -> (String, Vec<String>);

    fn rollback(&self, target: &str, snapshot: &str) -> Result<String, SnapshotError> {
        let (bin, args) = self.build_args(target, snapshot);
        let out = Command::new(&bin)
            .args(&args)
            .output()
            .map_err(|err| SnapshotError::CommandFailed(format!("{bin}: {err}")))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(SnapshotError::CommandFailed(format!(
                "{bin} exited {:?}: {stderr}",
                out.status.code()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

/// Parallels Desktop (`prlctl`) snapshot rollback adapter.
pub struct ParallelsProvider;

impl SnapshotProvider for ParallelsProvider {
    fn name(&self) -> &'static str {
        "parallels"
    }

    fn build_args(&self, target: &str, snapshot: &str) -> (String, Vec<String>) {
        (
            "prlctl".to_string(),
            vec![
                "snapshot-switch".to_string(),
                target.to_string(),
                "--id".to_string(),
                snapshot.to_string(),
            ],
        )
    }
}

/// Windows Hyper-V (`Restore-VMSnapshot`) snapshot rollback adapter.
pub struct HyperVProvider;

impl SnapshotProvider for HyperVProvider {
    fn name(&self) -> &'static str {
        "hyperv"
    }

    fn build_args(&self, target: &str, snapshot: &str) -> (String, Vec<String>) {
        (
            "powershell".to_string(),
            vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                format!("Restore-VMSnapshot -VMName '{target}' -Name '{snapshot}' -Confirm:$false"),
            ],
        )
    }
}

/// Proxmox VE (`qm rollback`) snapshot rollback adapter.
pub struct ProxmoxProvider;

impl SnapshotProvider for ProxmoxProvider {
    fn name(&self) -> &'static str {
        "proxmox"
    }

    fn build_args(&self, target: &str, snapshot: &str) -> (String, Vec<String>) {
        (
            "qm".to_string(),
            vec!["rollback".to_string(), target.to_string(), snapshot.to_string()],
        )
    }
}

/// Dispatches snapshot rollbacks while enforcing `PermissionLevel` and `KillSwitch`.
pub struct SnapshotManager {
    permission: PermissionLevel,
    kill_switch: Arc<AtomicBool>,
}

impl SnapshotManager {
    pub fn new(permission: PermissionLevel, kill_switch: Arc<AtomicBool>) -> Self {
        Self {
            permission,
            kill_switch,
        }
    }

    pub fn resolve_provider(provider: &str) -> Result<Box<dyn SnapshotProvider>, SnapshotError> {
        match provider.to_ascii_lowercase().as_str() {
            "parallels" | "prlctl" => Ok(Box::new(ParallelsProvider)),
            "hyperv" | "hyper-v" => Ok(Box::new(HyperVProvider)),
            "proxmox" | "qm" => Ok(Box::new(ProxmoxProvider)),
            other => Err(SnapshotError::UnknownProvider(other.to_string())),
        }
    }

    pub fn rollback(
        &self,
        provider: &str,
        target: &str,
        snapshot: &str,
    ) -> Result<String, SnapshotError> {
        if self.kill_switch.load(Ordering::SeqCst) {
            return Err(SnapshotError::SuspendedByKillSwitch);
        }
        if self.permission == PermissionLevel::ReadOnly {
            return Err(SnapshotError::PermissionDenied(
                "ReadOnly node cannot trigger VM snapshot rollback".to_string(),
            ));
        }
        let adapter = Self::resolve_provider(provider)?;
        adapter.rollback(target, snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_command_builders_match_hypervisor_clis() {
        let p = SnapshotManager::resolve_provider("parallels").unwrap();
        assert_eq!(
            p.build_args("win11-arm", "clean"),
            (
                "prlctl".to_string(),
                vec![
                    "snapshot-switch".to_string(),
                    "win11-arm".to_string(),
                    "--id".to_string(),
                    "clean".to_string()
                ]
            )
        );

        let h = SnapshotManager::resolve_provider("hyper-v").unwrap();
        assert_eq!(h.build_args("win-test", "clean").0, "powershell");

        let q = SnapshotManager::resolve_provider("proxmox").unwrap();
        assert_eq!(
            q.build_args("102", "baseline"),
            (
                "qm".to_string(),
                vec!["rollback".to_string(), "102".to_string(), "baseline".to_string()]
            )
        );

        assert!(SnapshotManager::resolve_provider("virtualbox").is_err());
    }

    #[test]
    fn snapshot_manager_guards_readonly_and_kill_switch() {
        let ks = Arc::new(AtomicBool::new(false));
        let ro = SnapshotManager::new(PermissionLevel::ReadOnly, ks.clone());
        assert!(matches!(
            ro.rollback("parallels", "vm", "snap"),
            Err(SnapshotError::PermissionDenied(_))
        ));

        ks.store(true, Ordering::SeqCst);
        let full = SnapshotManager::new(PermissionLevel::FullControl, ks);
        assert!(matches!(
            full.rollback("parallels", "vm", "snap"),
            Err(SnapshotError::SuspendedByKillSwitch)
        ));
    }
}
