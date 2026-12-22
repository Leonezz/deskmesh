use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use thiserror::Error;

/// Identifier for a managed background process on a DeskMesh node.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProcessId(pub String);

impl fmt::Display for ProcessId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Request to execute a shell command synchronously or launch a managed process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecRequest {
    pub command: String,
    pub cwd: Option<String>,
    pub timeout_secs: Option<u64>,
    pub env: BTreeMap<String, String>,
}

/// Output captured from a synchronous command execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

/// Lifecycle state of a background process started via `process_start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessStatus {
    Running,
    Exited { code: i32 },
    Killed,
}

/// Errors produced by command or PTY execution backends.
#[derive(Debug, Error)]
pub enum ExecError {
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("process not found: {0}")]
    ProcessNotFound(ProcessId),
    #[error("execution timed out after {0}s")]
    TimedOut(u64),
    #[error("execution failed: {0}")]
    Failed(String),
}

/// Cross-platform interface for running commands and managing background processes.
pub trait ExecEngine: Send + Sync {
    fn exec_sync(&self, request: ExecRequest) -> Result<ExecOutput, ExecError>;
    fn start(&self, request: ExecRequest) -> Result<ProcessId, ExecError>;
    fn poll(&self, process_id: &ProcessId, since_offset: usize) -> Result<(ProcessStatus, String, usize), ExecError>;
    fn kill(&self, process_id: &ProcessId, force: bool) -> Result<bool, ExecError>;
}
