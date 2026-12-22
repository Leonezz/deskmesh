use deskmesh_protocol::PermissionLevel;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;

/// Default maximum captured output bytes per stream before head+tail truncation.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 32 * 1024;

/// Default synchronous command timeout (60 seconds).
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;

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
    #[error("kill switch is active; command execution is suspended")]
    SuspendedByKillSwitch,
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
    fn poll(
        &self,
        process_id: &ProcessId,
        since_offset: usize,
    ) -> Result<(ProcessStatus, String, usize), ExecError>;
    fn kill(&self, process_id: &ProcessId, force: bool) -> Result<bool, ExecError>;
}

/// Enforce `PermissionLevel` and `KillSwitch` before running any shell command.
pub fn check_command_allowed(
    command: &str,
    permission: PermissionLevel,
    kill_switch_active: bool,
) -> Result<(), ExecError> {
    if kill_switch_active {
        return Err(ExecError::SuspendedByKillSwitch);
    }
    match permission {
        PermissionLevel::ReadOnly => Err(ExecError::PermissionDenied(
            "ReadOnly node does not allow command execution".to_string(),
        )),
        PermissionLevel::TestMode => {
            let lowered = command.to_ascii_lowercase();
            const BLOCKED: &[&str] = &[
                "rm -rf /",
                "rm -fr /",
                "mkfs.",
                "dd if=/dev/zero of=/dev/",
                "shutdown ",
                "reboot",
                "format c:",
                "del /s /q c:\\",
            ];
            for pattern in BLOCKED {
                if lowered.contains(pattern) {
                    return Err(ExecError::PermissionDenied(format!(
                        "command blocked by TestMode safety rule ('{pattern}')"
                    )));
                }
            }
            Ok(())
        }
        PermissionLevel::FullControl => Ok(()),
    }
}

/// Truncate long text using head+tail preservation when exceeding `max_bytes`.
pub fn truncate_head_tail(input: String, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input, false);
    }
    let half = max_bytes / 2;
    let mut head_end = half.min(input.len());
    while head_end > 0 && !input.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = input.len().saturating_sub(half);
    while tail_start < input.len() && !input.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    let omitted = tail_start.saturating_sub(head_end);
    let out = format!(
        "{}\n... [truncated {omitted} bytes] ...\n{}",
        &input[..head_end],
        &input[tail_start..]
    );
    (out, true)
}

fn build_shell_command(req: &ExecRequest) -> Command {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("powershell");
        let utf8_wrapped = format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; {}",
            req.command
        );
        c.args(["-NoProfile", "-NonInteractive", "-Command", &utf8_wrapped]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", &req.command]);
        c
    };

    if let Some(cwd) = &req.cwd {
        cmd.current_dir(cwd);
    }
    for (k, v) in &req.env {
        cmd.env(k, v);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd
}

struct ManagedProcess {
    child: Child,
    output: Arc<Mutex<Vec<u8>>>,
    status: ProcessStatus,
}

/// Cross-platform local execution engine with timeout, truncation, and background process tracking.
pub struct LocalExecEngine {
    max_output_bytes: usize,
    next_id: AtomicU64,
    processes: Mutex<BTreeMap<String, ManagedProcess>>,
    permission: Mutex<PermissionLevel>,
    kill_switch: Arc<AtomicBool>,
}

impl LocalExecEngine {
    pub fn new(permission: PermissionLevel, kill_switch: Arc<AtomicBool>) -> Self {
        Self {
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            next_id: AtomicU64::new(1),
            processes: Mutex::new(BTreeMap::new()),
            permission: Mutex::new(permission),
            kill_switch,
        }
    }

    pub fn with_max_output_bytes(mut self, max_bytes: usize) -> Self {
        self.max_output_bytes = max_bytes.max(128);
        self
    }

    pub fn set_permission(&self, level: PermissionLevel) {
        if let Ok(mut guard) = self.permission.lock() {
            *guard = level;
        }
    }

    fn current_permission(&self) -> PermissionLevel {
        self.permission
            .lock()
            .map(|g| *g)
            .unwrap_or(PermissionLevel::ReadOnly)
    }

    /// Execute a command inside a cross-platform pseudo-terminal (PTY / ConPTY) via `portable-pty`.
    pub fn exec_pty(&self, req: &ExecRequest) -> Result<ExecOutput, ExecError> {
        check_command_allowed(
            &req.command,
            self.current_permission(),
            self.kill_switch.load(Ordering::SeqCst),
        )?;

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 32,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| ExecError::Failed(format!("openpty: {err}")))?;

        let mut cmd = if cfg!(windows) {
            let mut c = CommandBuilder::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command", &req.command]);
            c
        } else {
            let mut c = CommandBuilder::new("sh");
            c.args(["-c", &req.command]);
            c
        };
        if let Some(cwd) = &req.cwd {
            cmd.cwd(cwd);
        }
        for (k, v) in &req.env {
            cmd.env(k, v);
        }

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|err| ExecError::Failed(format!("pty spawn: {err}")))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| ExecError::Failed(format!("pty reader: {err}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|err| ExecError::Failed(format!("pty writer: {err}")))?;
        drop(writer);

        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        let status = child
            .wait()
            .map_err(|err| ExecError::Failed(format!("pty wait: {err}")))?;

        let raw = String::from_utf8_lossy(&buf).into_owned();
        let (stdout, truncated) = truncate_head_tail(raw, self.max_output_bytes);
        Ok(ExecOutput {
            exit_code: status.exit_code() as i32,
            stdout,
            stderr: String::new(),
            truncated,
        })
    }
}

impl ExecEngine for LocalExecEngine {
    fn exec_sync(&self, request: ExecRequest) -> Result<ExecOutput, ExecError> {
        check_command_allowed(
            &request.command,
            self.current_permission(),
            self.kill_switch.load(Ordering::SeqCst),
        )?;

        let timeout = Duration::from_secs(request.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS));
        let mut child = build_shell_command(&request)
            .spawn()
            .map_err(|err| ExecError::Failed(format!("spawn failed: {err}")))?;

        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();

        let out_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stdout_pipe.take() {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });
        let err_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stderr_pipe.take() {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });

        let start = Instant::now();
        let exit_code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(-1),
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(ExecError::TimedOut(timeout.as_secs()));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(err) => return Err(ExecError::Failed(format!("wait failed: {err}"))),
            }
        };

        let raw_stdout = String::from_utf8_lossy(&out_handle.join().unwrap_or_default()).into_owned();
        let raw_stderr = String::from_utf8_lossy(&err_handle.join().unwrap_or_default()).into_owned();
        let (stdout, out_trunc) = truncate_head_tail(raw_stdout, self.max_output_bytes);
        let (stderr, err_trunc) = truncate_head_tail(raw_stderr, self.max_output_bytes);

        Ok(ExecOutput {
            exit_code,
            stdout,
            stderr,
            truncated: out_trunc || err_trunc,
        })
    }

    fn start(&self, request: ExecRequest) -> Result<ProcessId, ExecError> {
        check_command_allowed(
            &request.command,
            self.current_permission(),
            self.kill_switch.load(Ordering::SeqCst),
        )?;

        let mut child = build_shell_command(&request)
            .spawn()
            .map_err(|err| ExecError::Failed(format!("spawn failed: {err}")))?;

        let output = Arc::new(Mutex::new(Vec::<u8>::new()));
        if let Some(mut stdout) = child.stdout.take() {
            let buf = output.clone();
            std::thread::spawn(move || {
                let mut tmp = [0u8; 4096];
                while let Ok(n) = stdout.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut guard) = buf.lock() {
                        let _ = guard.write_all(&tmp[..n]);
                    }
                }
            });
        }
        if let Some(mut stderr) = child.stderr.take() {
            let buf = output.clone();
            std::thread::spawn(move || {
                let mut tmp = [0u8; 4096];
                while let Ok(n) = stderr.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut guard) = buf.lock() {
                        let _ = guard.write_all(&tmp[..n]);
                    }
                }
            });
        }

        let seq = self.next_id.fetch_add(1, Ordering::SeqCst);
        let pid = ProcessId(format!("proc-{seq}"));
        let mut table = self
            .processes
            .lock()
            .map_err(|_| ExecError::Failed("process table lock poisoned".to_string()))?;
        table.insert(
            pid.0.clone(),
            ManagedProcess {
                child,
                output,
                status: ProcessStatus::Running,
            },
        );
        Ok(pid)
    }

    fn poll(
        &self,
        process_id: &ProcessId,
        since_offset: usize,
    ) -> Result<(ProcessStatus, String, usize), ExecError> {
        let mut table = self
            .processes
            .lock()
            .map_err(|_| ExecError::Failed("process table lock poisoned".to_string()))?;
        let proc_entry = table
            .get_mut(&process_id.0)
            .ok_or_else(|| ExecError::ProcessNotFound(process_id.clone()))?;

        if matches!(proc_entry.status, ProcessStatus::Running) {
            if let Ok(Some(exit)) = proc_entry.child.try_wait() {
                proc_entry.status = ProcessStatus::Exited {
                    code: exit.code().unwrap_or(-1),
                };
            }
        }

        let bytes = proc_entry
            .output
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let start = since_offset.min(bytes.len());
        let chunk = String::from_utf8_lossy(&bytes[start..]).into_owned();
        let next_offset = bytes.len();
        Ok((proc_entry.status.clone(), chunk, next_offset))
    }

    fn kill(&self, process_id: &ProcessId, _force: bool) -> Result<bool, ExecError> {
        let mut table = self
            .processes
            .lock()
            .map_err(|_| ExecError::Failed("process table lock poisoned".to_string()))?;
        let proc_entry = table
            .get_mut(&process_id.0)
            .ok_or_else(|| ExecError::ProcessNotFound(process_id.clone()))?;

        if matches!(proc_entry.status, ProcessStatus::Running) {
            let _ = proc_entry.child.kill();
            let _ = proc_entry.child.wait();
            proc_entry.status = ProcessStatus::Killed;
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_engine(permission: PermissionLevel) -> LocalExecEngine {
        LocalExecEngine::new(permission, Arc::new(AtomicBool::new(false)))
    }

    #[test]
    fn sync_exec_captures_output_and_exit_code() {
        let engine = test_engine(PermissionLevel::TestMode);
        let out = engine
            .exec_sync(ExecRequest {
                command: "echo deskmesh-ok".to_string(),
                cwd: None,
                timeout_secs: Some(10),
                env: BTreeMap::new(),
            })
            .expect("exec sync");
        assert_eq!(out.exit_code, 0);
        assert!(out.stdout.contains("deskmesh-ok"));
        assert!(!out.truncated);
    }

    #[test]
    fn head_tail_truncation_works_for_large_output() {
        let big = "A".repeat(2000);
        let (trimmed, truncated) = truncate_head_tail(big, 256);
        assert!(truncated);
        assert!(trimmed.contains("truncated"));
        assert!(trimmed.starts_with('A'));
        assert!(trimmed.ends_with('A'));
    }

    #[test]
    fn permission_and_kill_switch_guard_commands() {
        assert!(check_command_allowed("echo hi", PermissionLevel::ReadOnly, false).is_err());
        assert!(check_command_allowed("rm -rf /", PermissionLevel::TestMode, false).is_err());
        assert!(check_command_allowed("echo hi", PermissionLevel::FullControl, true).is_err());
        assert!(check_command_allowed("echo hi", PermissionLevel::TestMode, false).is_ok());
    }

    #[test]
    fn sync_exec_enforces_timeout() {
        let engine = test_engine(PermissionLevel::TestMode);
        let cmd = if cfg!(windows) {
            "Start-Sleep -Seconds 5"
        } else {
            "sleep 5"
        };
        let res = engine.exec_sync(ExecRequest {
            command: cmd.to_string(),
            cwd: None,
            timeout_secs: Some(1),
            env: BTreeMap::new(),
        });
        assert!(matches!(res, Err(ExecError::TimedOut(1))));
    }

    #[test]
    fn background_process_start_poll_and_kill() {
        let engine = test_engine(PermissionLevel::TestMode);
        let cmd = if cfg!(windows) {
            "Write-Output 'line1'; Start-Sleep -Seconds 5"
        } else {
            "echo line1; sleep 5"
        };
        let pid = engine
            .start(ExecRequest {
                command: cmd.to_string(),
                cwd: None,
                timeout_secs: None,
                env: BTreeMap::new(),
            })
            .expect("start background proc");

        let mut collected = String::new();
        let mut offset = 0;
        for _ in 0..25 {
            let (_status, chunk, next) = engine.poll(&pid, offset).expect("poll");
            collected.push_str(&chunk);
            offset = next;
            if collected.contains("line1") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(collected.contains("line1"));
        assert!(engine.kill(&pid, true).expect("kill"));
        let (status, _, _) = engine.poll(&pid, offset).expect("poll after kill");
        assert_eq!(status, ProcessStatus::Killed);
    }
}
