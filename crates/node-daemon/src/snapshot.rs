use async_trait::async_trait;
use deskmesh_protocol::PermissionLevel;
use parking_lot::RwLock;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use thiserror::Error;
use tokio::process::Command;

/// Errors raised when invoking VM snapshot rollback providers.
#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("kill switch active; snapshot rollback suspended")]
    SuspendedByKillSwitch,
    #[error("invalid snapshot parameter: {0}")]
    InvalidInput(String),
    #[error("unknown snapshot provider '{0}' (supported: parallels, hyperv, proxmox)")]
    UnknownProvider(String),
    #[error("snapshot command failed: {0}")]
    CommandFailed(String),
}

fn validate_param(label: &str, value: &str) -> Result<(), SnapshotError> {
    if value.trim().is_empty() {
        return Err(SnapshotError::InvalidInput(format!(
            "{label} must not be empty"
        )));
    }
    if value.chars().any(|c| c == '\0' || c == '\r' || c == '\n') {
        return Err(SnapshotError::InvalidInput(format!(
            "{label} contains forbidden control characters"
        )));
    }
    Ok(())
}

/// Command specification constructed safely without string-interpolated shell arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotCommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Provider abstraction for rolling back a test VM to a clean snapshot.
#[async_trait]
pub trait SnapshotProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn build_command(
        &self,
        target: &str,
        snapshot: &str,
    ) -> Result<SnapshotCommandSpec, SnapshotError>;

    async fn rollback(&self, target: &str, snapshot: &str) -> Result<String, SnapshotError> {
        let spec = self.build_command(target, snapshot)?;
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let out = cmd
            .output()
            .await
            .map_err(|err| SnapshotError::CommandFailed(format!("{}: {err}", spec.program)))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(SnapshotError::CommandFailed(format!(
                "{} exited {:?}: {stderr}",
                spec.program,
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

    fn build_command(
        &self,
        target: &str,
        snapshot: &str,
    ) -> Result<SnapshotCommandSpec, SnapshotError> {
        validate_param("target", target)?;
        validate_param("snapshot", snapshot)?;
        Ok(SnapshotCommandSpec {
            program: "prlctl".to_string(),
            args: vec![
                "snapshot-switch".to_string(),
                target.to_string(),
                "--id".to_string(),
                snapshot.to_string(),
            ],
            env: Vec::new(),
        })
    }
}

/// Windows Hyper-V (`Restore-VMSnapshot`) snapshot rollback adapter.
///
/// Passes `target` and `snapshot` via environment variables rather than interpolating them into
/// the PowerShell command string, eliminating command injection vulnerabilities.
pub struct HyperVProvider;

impl SnapshotProvider for HyperVProvider {
    fn name(&self) -> &'static str {
        "hyperv"
    }

    fn build_command(
        &self,
        target: &str,
        snapshot: &str,
    ) -> Result<SnapshotCommandSpec, SnapshotError> {
        validate_param("target", target)?;
        validate_param("snapshot", snapshot)?;
        Ok(SnapshotCommandSpec {
            program: "powershell".to_string(),
            args: vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                "Restore-VMSnapshot -VMName $env:DM_VM_TARGET -Name $env:DM_VM_SNAPSHOT -Confirm:$false".to_string(),
            ],
            env: vec![
                ("DM_VM_TARGET".to_string(), target.to_string()),
                ("DM_VM_SNAPSHOT".to_string(), snapshot.to_string()),
            ],
        })
    }
}

/// Proxmox VE (`qm rollback`) snapshot rollback adapter.
pub struct ProxmoxProvider;

impl SnapshotProvider for ProxmoxProvider {
    fn name(&self) -> &'static str {
        "proxmox"
    }

    fn build_command(
        &self,
        target: &str,
        snapshot: &str,
    ) -> Result<SnapshotCommandSpec, SnapshotError> {
        validate_param("target", target)?;
        validate_param("snapshot", snapshot)?;
        Ok(SnapshotCommandSpec {
            program: "qm".to_string(),
            args: vec![
                "rollback".to_string(),
                target.to_string(),
                snapshot.to_string(),
            ],
            env: Vec::new(),
        })
    }
}

/// Dispatches snapshot rollbacks while enforcing shared `PermissionLevel` and `KillSwitch`.
pub struct SnapshotManager {
    permission: Arc<RwLock<PermissionLevel>>,
    kill_switch: Arc<AtomicBool>,
}

impl SnapshotManager {
    pub fn new(permission: PermissionLevel, kill_switch: Arc<AtomicBool>) -> Self {
        Self::with_shared_permission(Arc::new(RwLock::new(permission)), kill_switch)
    }

    pub fn with_shared_permission(
        permission: Arc<RwLock<PermissionLevel>>,
        kill_switch: Arc<AtomicBool>,
    ) -> Self {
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

    pub async fn rollback(
        &self,
        provider: &str,
        target: &str,
        snapshot: &str,
    ) -> Result<String, SnapshotError> {
        if self.kill_switch.load(Ordering::SeqCst) {
            return Err(SnapshotError::SuspendedByKillSwitch);
        }
        if *self.permission.read() == PermissionLevel::ReadOnly {
            return Err(SnapshotError::PermissionDenied(
                "ReadOnly node cannot trigger VM snapshot rollback".to_string(),
            ));
        }
        let adapter = Self::resolve_provider(provider)?;
        adapter.rollback(target, snapshot).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_command_builders_are_safe_and_match_hypervisor_clis() {
        let p = SnapshotManager::resolve_provider("parallels").unwrap();
        let p_cmd = p.build_command("win11-arm", "clean").unwrap();
        assert_eq!(p_cmd.program, "prlctl");
        assert_eq!(
            p_cmd.args,
            vec!["snapshot-switch", "win11-arm", "--id", "clean"]
        );

        let h = SnapshotManager::resolve_provider("hyper-v").unwrap();
        let evil_target = "win'; Remove-Item -Recurse C:\\ #";
        let h_cmd = h.build_command(evil_target, "clean").unwrap();
        assert_eq!(h_cmd.program, "powershell");
        // The command string must remain constant and never embed user input.
        assert!(!h_cmd.args[3].contains("Remove-Item"));
        assert!(h_cmd.args[3].contains("$env:DM_VM_TARGET"));
        assert_eq!(
            h_cmd.env[0],
            ("DM_VM_TARGET".to_string(), evil_target.to_string())
        );

        let q = SnapshotManager::resolve_provider("proxmox").unwrap();
        let q_cmd = q.build_command("102", "baseline").unwrap();
        assert_eq!(q_cmd.program, "qm");
        assert_eq!(q_cmd.args, vec!["rollback", "102", "baseline"]);

        assert!(SnapshotManager::resolve_provider("virtualbox").is_err());
        assert!(h.build_command("bad\nname", "clean").is_err());
    }

    #[tokio::test]
    async fn snapshot_manager_guards_readonly_and_kill_switch() {
        let ks = Arc::new(AtomicBool::new(false));
        let ro = SnapshotManager::new(PermissionLevel::ReadOnly, ks.clone());
        assert!(matches!(
            ro.rollback("parallels", "vm", "snap").await,
            Err(SnapshotError::PermissionDenied(_))
        ));

        ks.store(true, Ordering::SeqCst);
        let full = SnapshotManager::new(PermissionLevel::FullControl, ks);
        assert!(matches!(
            full.rollback("parallels", "vm", "snap").await,
            Err(SnapshotError::SuspendedByKillSwitch)
        ));
    }
}
