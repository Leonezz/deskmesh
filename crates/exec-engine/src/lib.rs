use async_trait::async_trait;
use base64::Engine as _;
pub use deskmesh_protocol::ProcessStatus;
use deskmesh_protocol::{ManagedProcessInfo, PermissionLevel, ShellKind};
use parking_lot::{Mutex, RwLock};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io::Read;
#[cfg(windows)]
use std::io::Write;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::Mutex as AsyncMutex;

/// Default maximum captured output bytes per stream before head+tail truncation.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 32 * 1024;

/// Default synchronous command timeout (60 seconds).
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;

/// Default bounded output ring buffer size per background process (1 MiB).
pub const DEFAULT_PROCESS_LOG_BYTES: usize = 1024 * 1024;

/// Maximum number of managed process entries retained in memory.
pub const MAX_RETAINED_PROCESSES: usize = 64;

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
    #[serde(default)]
    pub use_pty: bool,
    #[serde(default)]
    pub shell: ShellKind,
    #[serde(default)]
    pub detached: bool,
    #[serde(default)]
    pub args: Vec<String>,
}

/// Default shell interpreter name reported in `NodeInfo`.
pub fn default_shell_name() -> &'static str {
    if cfg!(windows) { "powershell" } else { "sh" }
}

/// Wrap a PowerShell script with UTF-8 encodings and suppressed CLIXML progress streams,
/// then encode it as UTF-16LE Base64 for `powershell -EncodedCommand`.
pub fn encode_powershell_encoded_command(script: &str) -> String {
    let wrapped = format!(
        "$ProgressPreference = 'SilentlyContinue'\n\
         try {{ [Console]::InputEncoding = [System.Text.Encoding]::UTF8; [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 }} catch {{}}\n\
         $OutputEncoding = [System.Text.Encoding]::UTF8\n\
         $PSDefaultParameterValues['*:Encoding'] = 'utf8'\n\
         {script}"
    );
    let mut utf16le = Vec::with_capacity(wrapped.len() * 2);
    for unit in wrapped.encode_utf16() {
        utf16le.extend_from_slice(&unit.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(utf16le)
}

#[cfg(unix)]
fn probe_login_shell_path() -> Option<String> {
    use std::process::Command as StdCommand;

    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/bin/sh".to_string());
    let mut child = StdCommand::new(shell)
        .args(["-lic", "printf '%s' \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut out = String::new();
                if let Some(mut stdout) = child.stdout.take() {
                    let _ = stdout.read_to_string(&mut out);
                }
                let trimmed = out.trim();
                return (!trimmed.is_empty()).then(|| trimmed.to_string());
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return None,
        }
    }
}

#[cfg(unix)]
fn append_unique_path_dir(parts: &mut Vec<String>, dir: &str) {
    if !dir.is_empty() && !parts.iter().any(|existing| existing == dir) {
        parts.push(dir.to_string());
    }
}

/// Resolve and cache the enriched user `PATH` (crucial for macOS GUI `.app` launches).
pub fn hydrated_path_env() -> Option<String> {
    static CACHED: OnceLock<Option<String>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            #[cfg(unix)]
            {
                let current = std::env::var("PATH").unwrap_or_default();
                let mut parts: Vec<String> = current
                    .split(':')
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect();

                let needs_probe = !parts.iter().any(|p| p == "/opt/homebrew/bin")
                    || !parts.iter().any(|p| p.ends_with("/.local/bin"));
                if needs_probe && let Some(login_path) = probe_login_shell_path() {
                    for entry in login_path.split(':') {
                        append_unique_path_dir(&mut parts, entry);
                    }
                }

                let mut fallback_dirs = vec![
                    "/opt/homebrew/bin".to_string(),
                    "/opt/homebrew/sbin".to_string(),
                    "/usr/local/bin".to_string(),
                    "/usr/local/sbin".to_string(),
                ];
                if let Ok(home) = std::env::var("HOME")
                    && !home.is_empty()
                {
                    fallback_dirs.push(format!("{home}/.local/bin"));
                    fallback_dirs.push(format!("{home}/.cargo/bin"));
                }
                for dir in fallback_dirs {
                    if std::path::Path::new(&dir).is_dir() {
                        append_unique_path_dir(&mut parts, &dir);
                    }
                }

                (!parts.is_empty()).then(|| parts.join(":"))
            }
            #[cfg(not(unix))]
            {
                None
            }
        })
        .clone()
}

/// Output captured from a synchronous command execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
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

/// Cross-platform async interface for running commands and managing background processes.
#[async_trait]
pub trait ExecEngine: Send + Sync {
    async fn exec_sync(&self, request: ExecRequest) -> Result<ExecOutput, ExecError>;
    async fn start(&self, request: ExecRequest) -> Result<(ProcessId, Option<u32>), ExecError>;
    async fn list(&self) -> Vec<ManagedProcessInfo>;
    async fn poll(
        &self,
        process_id: &ProcessId,
        since_offset: usize,
    ) -> Result<(ProcessStatus, String, usize), ExecError>;
    async fn kill(&self, process_id: &ProcessId, force: bool) -> Result<bool, ExecError>;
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

/// Bounded ring buffer preserving logical byte offsets for incremental `process_poll`.
struct RingLogBuffer {
    base_offset: usize,
    max_bytes: usize,
    buf: VecDeque<u8>,
}

impl RingLogBuffer {
    fn new(max_bytes: usize) -> Self {
        Self {
            base_offset: 0,
            max_bytes: max_bytes.max(128),
            buf: VecDeque::new(),
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if bytes.len() >= self.max_bytes {
            let skip = bytes.len() - self.max_bytes;
            self.base_offset = self
                .base_offset
                .saturating_add(self.buf.len())
                .saturating_add(skip);
            self.buf.clear();
            self.buf.extend(&bytes[skip..]);
            return;
        }
        self.buf.extend(bytes);
        if self.buf.len() > self.max_bytes {
            let excess = self.buf.len() - self.max_bytes;
            self.buf.drain(..excess);
            self.base_offset = self.base_offset.saturating_add(excess);
        }
    }

    fn read_since(&self, since_offset: usize) -> (Vec<u8>, usize) {
        let end_offset = self.base_offset.saturating_add(self.buf.len());
        let rel_start = since_offset
            .saturating_sub(self.base_offset)
            .min(self.buf.len());
        let data: Vec<u8> = self.buf.iter().skip(rel_start).copied().collect();
        (data, end_offset)
    }
}

fn build_shell_command(req: &ExecRequest) -> Command {
    let mut cmd = if req.shell == ShellKind::Direct || !req.args.is_empty() {
        let mut c = Command::new(&req.command);
        c.args(&req.args);
        c
    } else {
        match req.shell {
            ShellKind::Pwsh => {
                let encoded = encode_powershell_encoded_command(&req.command);
                let mut c = Command::new("pwsh");
                c.args([
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-OutputFormat",
                    "Text",
                    "-EncodedCommand",
                    &encoded,
                ]);
                c
            }
            ShellKind::Powershell => {
                let encoded = encode_powershell_encoded_command(&req.command);
                let mut c = Command::new("powershell");
                c.args([
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-OutputFormat",
                    "Text",
                    "-EncodedCommand",
                    &encoded,
                ]);
                c
            }
            ShellKind::Cmd => {
                let mut c = Command::new("cmd");
                c.args(["/D", "/S", "/C", &req.command]);
                c
            }
            ShellKind::Bash => {
                let mut c = Command::new("bash");
                c.args(["-c", &req.command]);
                c
            }
            ShellKind::Sh => {
                let mut c = Command::new("sh");
                c.args(["-c", &req.command]);
                c
            }
            ShellKind::Auto => {
                if cfg!(windows) {
                    let encoded = encode_powershell_encoded_command(&req.command);
                    let mut c = Command::new("powershell");
                    c.args([
                        "-NoLogo",
                        "-NoProfile",
                        "-NonInteractive",
                        "-OutputFormat",
                        "Text",
                        "-EncodedCommand",
                        &encoded,
                    ]);
                    c
                } else {
                    let mut c = Command::new("sh");
                    c.args(["-c", &req.command]);
                    c
                }
            }
            ShellKind::Direct => unreachable!("handled above"),
        }
    };

    if let Some(cwd) = &req.cwd {
        cmd.current_dir(cwd);
    }
    if !req.env.contains_key("PATH")
        && let Some(path) = hydrated_path_env()
    {
        cmd.env("PATH", path);
    }
    for (k, v) in &req.env {
        cmd.env(k, v);
    }

    #[cfg(unix)]
    {
        cmd.process_group(0);
    }

    if req.detached {
        #[cfg(windows)]
        {
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(false);
    } else {
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
    }
    cmd
}

async fn terminate_child_tree(child: &mut Child, force: bool) {
    #[cfg(unix)]
    {
        if let Some(os_pid) = child.id() {
            let pgid = format!("-{os_pid}");
            if force {
                let _ = Command::new("/bin/kill")
                    .args(["-KILL", &pgid])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await;
            } else {
                let _ = Command::new("/bin/kill")
                    .args(["-TERM", &pgid])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await;
                if tokio::time::timeout(Duration::from_millis(300), child.wait())
                    .await
                    .is_ok()
                {
                    return;
                }
                let _ = Command::new("/bin/kill")
                    .args(["-KILL", &pgid])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await;
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
    }

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Some(os_pid) = child.id() {
            let pid_str = os_pid.to_string();
            let mut args = vec!["/PID", pid_str.as_str(), "/T"];
            if force {
                args.push("/F");
            }
            let _ = Command::new("taskkill")
                .args(&args)
                .creation_flags(CREATE_NO_WINDOW)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
            if !force {
                if tokio::time::timeout(Duration::from_millis(500), child.wait())
                    .await
                    .is_ok()
                {
                    return;
                }
                let _ = Command::new("taskkill")
                    .args(["/PID", pid_str.as_str(), "/T", "/F"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await;
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

/// Scan `buf[*scan_pos..]` for ANSI Device Status Report (`ESC[6n`) cursor-position queries,
/// returning how many new queries were seen while keeping a 3-byte overlap across read chunks.
#[cfg_attr(not(windows), allow(dead_code))]
fn scan_dsr_queries(buf: &[u8], scan_pos: &mut usize) -> usize {
    const DSR_QUERY: &[u8] = b"\x1b[6n";
    let mut hits = 0usize;
    while let Some(rel) = buf[*scan_pos..]
        .windows(DSR_QUERY.len())
        .position(|w| w == DSR_QUERY)
    {
        hits += 1;
        *scan_pos += rel + DSR_QUERY.len();
    }
    *scan_pos = (*scan_pos).max(buf.len().saturating_sub(DSR_QUERY.len() - 1));
    hits
}

fn run_pty_blocking(
    req: &ExecRequest,
    max_output_bytes: usize,
    timeout: Duration,
) -> Result<ExecOutput, ExecError> {
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 32,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|err| ExecError::Failed(format!("openpty: {err}")))?;

    let mut cmd = if req.shell == ShellKind::Direct || !req.args.is_empty() {
        let mut c = CommandBuilder::new(&req.command);
        c.args(&req.args);
        c
    } else {
        match req.shell {
            ShellKind::Pwsh => {
                let encoded = encode_powershell_encoded_command(&req.command);
                let mut c = CommandBuilder::new("pwsh");
                c.args([
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-OutputFormat",
                    "Text",
                    "-EncodedCommand",
                    &encoded,
                ]);
                c
            }
            ShellKind::Powershell => {
                let encoded = encode_powershell_encoded_command(&req.command);
                let mut c = CommandBuilder::new("powershell");
                c.args([
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-OutputFormat",
                    "Text",
                    "-EncodedCommand",
                    &encoded,
                ]);
                c
            }
            ShellKind::Cmd => {
                let mut c = CommandBuilder::new("cmd");
                c.args(["/D", "/S", "/C", &req.command]);
                c
            }
            ShellKind::Bash => {
                let mut c = CommandBuilder::new("bash");
                c.args(["-c", &req.command]);
                c
            }
            ShellKind::Sh => {
                let mut c = CommandBuilder::new("sh");
                c.args(["-c", &req.command]);
                c
            }
            ShellKind::Auto => {
                if cfg!(windows) {
                    let encoded = encode_powershell_encoded_command(&req.command);
                    let mut c = CommandBuilder::new("powershell");
                    c.args([
                        "-NoLogo",
                        "-NoProfile",
                        "-NonInteractive",
                        "-OutputFormat",
                        "Text",
                        "-EncodedCommand",
                        &encoded,
                    ]);
                    c
                } else {
                    let mut c = CommandBuilder::new("sh");
                    c.args(["-c", &req.command]);
                    c
                }
            }
            ShellKind::Direct => unreachable!("handled above"),
        }
    };
    if let Some(cwd) = &req.cwd {
        cmd.cwd(cwd);
    }
    if !req.env.contains_key("PATH")
        && let Some(path) = hydrated_path_env()
    {
        cmd.env("PATH", path);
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
    #[cfg(windows)]
    let mut writer = pair
        .master
        .take_writer()
        .map_err(|err| ExecError::Failed(format!("pty writer: {err}")))?;

    // Keep pair.master (and ConPTY's input handle on Windows) open until the child exits;
    // dropping the master writer early sends STATUS_CONTROL_C_EXIT to PowerShell under ConPTY.
    // Under portable-pty 0.9.0, ConPTY is created with PSEUDOCONSOLE_INHERIT_CURSOR and emits
    // ESC[6n waiting for an ESC[r;cR reply before unblocking startup/close.
    let reader_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        #[cfg(windows)]
        let mut scan_pos = 0usize;
        while let Ok(n) = reader.read(&mut chunk) {
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            #[cfg(windows)]
            {
                let hits = scan_dsr_queries(&buf, &mut scan_pos);
                for _ in 0..hits {
                    let _ = writer.write_all(b"\x1b[1;1R");
                }
                if hits > 0 {
                    let _ = writer.flush();
                }
            }
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child
            .try_wait()
            .map_err(|err| ExecError::Failed(format!("pty try_wait: {err}")))?
        {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                drop(pair.master);
                return Err(ExecError::TimedOut(timeout.as_secs()));
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    drop(pair.master);
    let buf = reader_handle.join().unwrap_or_default();

    let raw = String::from_utf8_lossy(&buf).into_owned();
    let (stdout, truncated) = truncate_head_tail(raw, max_output_bytes);
    Ok(ExecOutput {
        exit_code: status.exit_code() as i32,
        stdout,
        stderr: String::new(),
        truncated,
    })
}

struct ManagedProcess {
    child: Child,
    os_pid: Option<u32>,
    command: String,
    detached: bool,
    output: Arc<Mutex<RingLogBuffer>>,
    status: ProcessStatus,
    started_seq: u64,
}

/// Cross-platform async local execution engine with timeout, truncation, bounded ring logs,
/// and background process eviction.
pub struct LocalExecEngine {
    max_output_bytes: usize,
    max_process_log_bytes: usize,
    next_id: AtomicU64,
    processes: AsyncMutex<BTreeMap<String, ManagedProcess>>,
    permission: Arc<RwLock<PermissionLevel>>,
    kill_switch: Arc<AtomicBool>,
}

impl LocalExecEngine {
    pub fn new(permission: PermissionLevel, kill_switch: Arc<AtomicBool>) -> Self {
        Self::with_shared_permission(Arc::new(RwLock::new(permission)), kill_switch)
    }

    pub fn with_shared_permission(
        permission: Arc<RwLock<PermissionLevel>>,
        kill_switch: Arc<AtomicBool>,
    ) -> Self {
        Self {
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            max_process_log_bytes: DEFAULT_PROCESS_LOG_BYTES,
            next_id: AtomicU64::new(1),
            processes: AsyncMutex::new(BTreeMap::new()),
            permission,
            kill_switch,
        }
    }

    pub fn with_max_output_bytes(mut self, max_bytes: usize) -> Self {
        self.max_output_bytes = max_bytes.max(128);
        self
    }

    pub fn with_max_process_log_bytes(mut self, max_bytes: usize) -> Self {
        self.max_process_log_bytes = max_bytes.max(128);
        self
    }

    pub fn set_permission(&self, level: PermissionLevel) {
        *self.permission.write() = level;
    }

    fn current_permission(&self) -> PermissionLevel {
        *self.permission.read()
    }

    /// Execute a command inside a cross-platform pseudo-terminal (PTY / ConPTY) with timeout.
    pub async fn exec_pty(&self, req: ExecRequest) -> Result<ExecOutput, ExecError> {
        check_command_allowed(
            &req.command,
            self.current_permission(),
            self.kill_switch.load(Ordering::SeqCst),
        )?;
        let timeout = Duration::from_secs(req.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS));
        let max_bytes = self.max_output_bytes;

        tokio::task::spawn_blocking(move || run_pty_blocking(&req, max_bytes, timeout))
            .await
            .map_err(|err| ExecError::Failed(format!("pty task join: {err}")))?
    }

    fn prune_finished(table: &mut BTreeMap<String, ManagedProcess>) {
        if table.len() <= MAX_RETAINED_PROCESSES {
            return;
        }
        let mut finished: Vec<(u64, String)> = table
            .iter()
            .filter(|(_, entry)| !matches!(entry.status, ProcessStatus::Running))
            .map(|(id, entry)| (entry.started_seq, id.clone()))
            .collect();
        finished.sort_by_key(|(seq, _)| *seq);
        let to_remove = table.len().saturating_sub(MAX_RETAINED_PROCESSES);
        for (_, id) in finished.into_iter().take(to_remove) {
            table.remove(&id);
        }
    }
}

#[async_trait]
impl ExecEngine for LocalExecEngine {
    async fn exec_sync(&self, request: ExecRequest) -> Result<ExecOutput, ExecError> {
        if request.use_pty {
            return self.exec_pty(request).await;
        }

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

        let out_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stdout_pipe.take() {
                let _ = pipe.read_to_end(&mut buf).await;
            }
            buf
        });
        let err_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stderr_pipe.take() {
                let _ = pipe.read_to_end(&mut buf).await;
            }
            buf
        });

        let exit_code = match tokio::time::timeout(timeout, child.wait()).await {
            Ok(Ok(status)) => status.code().unwrap_or(-1),
            Ok(Err(err)) => return Err(ExecError::Failed(format!("wait failed: {err}"))),
            Err(_) => {
                terminate_child_tree(&mut child, true).await;
                let _ = out_task.await;
                let _ = err_task.await;
                return Err(ExecError::TimedOut(timeout.as_secs()));
            }
        };

        let raw_stdout = String::from_utf8_lossy(&out_task.await.unwrap_or_default()).into_owned();
        let raw_stderr = String::from_utf8_lossy(&err_task.await.unwrap_or_default()).into_owned();
        let (stdout, out_trunc) = truncate_head_tail(raw_stdout, self.max_output_bytes);
        let (stderr, err_trunc) = truncate_head_tail(raw_stderr, self.max_output_bytes);

        Ok(ExecOutput {
            exit_code,
            stdout,
            stderr,
            truncated: out_trunc || err_trunc,
        })
    }

    async fn start(&self, request: ExecRequest) -> Result<(ProcessId, Option<u32>), ExecError> {
        check_command_allowed(
            &request.command,
            self.current_permission(),
            self.kill_switch.load(Ordering::SeqCst),
        )?;

        let mut child = build_shell_command(&request)
            .spawn()
            .map_err(|err| ExecError::Failed(format!("spawn failed: {err}")))?;
        let os_pid = child.id();

        let output = Arc::new(Mutex::new(RingLogBuffer::new(self.max_process_log_bytes)));
        if !request.detached {
            if let Some(mut stdout) = child.stdout.take() {
                let buf = output.clone();
                tokio::spawn(async move {
                    let mut tmp = [0u8; 4096];
                    while let Ok(n) = stdout.read(&mut tmp).await {
                        if n == 0 {
                            break;
                        }
                        buf.lock().push(&tmp[..n]);
                    }
                });
            }
            if let Some(mut stderr) = child.stderr.take() {
                let buf = output.clone();
                tokio::spawn(async move {
                    let mut tmp = [0u8; 4096];
                    while let Ok(n) = stderr.read(&mut tmp).await {
                        if n == 0 {
                            break;
                        }
                        buf.lock().push(&tmp[..n]);
                    }
                });
            }
        }

        let seq = self.next_id.fetch_add(1, Ordering::SeqCst);
        let pid = ProcessId(format!("proc-{seq}"));
        let display_cmd = if request.args.is_empty() {
            request.command.clone()
        } else {
            format!("{} {}", request.command, request.args.join(" "))
        };
        let mut table = self.processes.lock().await;
        for entry in table.values_mut() {
            if matches!(entry.status, ProcessStatus::Running)
                && let Ok(Some(exit)) = entry.child.try_wait()
            {
                entry.status = ProcessStatus::Exited {
                    code: exit.code().unwrap_or(-1),
                };
            }
        }
        table.insert(
            pid.0.clone(),
            ManagedProcess {
                child,
                os_pid,
                command: display_cmd,
                detached: request.detached,
                output,
                status: ProcessStatus::Running,
                started_seq: seq,
            },
        );
        Self::prune_finished(&mut table);
        Ok((pid, os_pid))
    }

    async fn list(&self) -> Vec<ManagedProcessInfo> {
        let mut table = self.processes.lock().await;
        let mut items = Vec::with_capacity(table.len());
        for (id, entry) in table.iter_mut() {
            if matches!(entry.status, ProcessStatus::Running)
                && let Ok(Some(exit)) = entry.child.try_wait()
            {
                entry.status = ProcessStatus::Exited {
                    code: exit.code().unwrap_or(-1),
                };
            }
            items.push(ManagedProcessInfo {
                process_id: id.clone(),
                pid: entry.os_pid,
                command: entry.command.clone(),
                status: entry.status.clone(),
                detached: entry.detached,
            });
        }
        items
    }

    async fn poll(
        &self,
        process_id: &ProcessId,
        since_offset: usize,
    ) -> Result<(ProcessStatus, String, usize), ExecError> {
        let mut table = self.processes.lock().await;
        let proc_entry = table
            .get_mut(&process_id.0)
            .ok_or_else(|| ExecError::ProcessNotFound(process_id.clone()))?;

        if matches!(proc_entry.status, ProcessStatus::Running)
            && let Ok(Some(exit)) = proc_entry.child.try_wait()
        {
            proc_entry.status = ProcessStatus::Exited {
                code: exit.code().unwrap_or(-1),
            };
        }

        let (bytes, next_offset) = proc_entry.output.lock().read_since(since_offset);
        let chunk = String::from_utf8_lossy(&bytes).into_owned();
        Ok((proc_entry.status.clone(), chunk, next_offset))
    }

    async fn kill(&self, process_id: &ProcessId, force: bool) -> Result<bool, ExecError> {
        let mut table = self.processes.lock().await;
        let proc_entry = table
            .get_mut(&process_id.0)
            .ok_or_else(|| ExecError::ProcessNotFound(process_id.clone()))?;

        if !matches!(proc_entry.status, ProcessStatus::Running) {
            return Ok(false);
        }

        terminate_child_tree(&mut proc_entry.child, force).await;
        proc_entry.status = ProcessStatus::Killed;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_engine(permission: PermissionLevel) -> LocalExecEngine {
        LocalExecEngine::new(permission, Arc::new(AtomicBool::new(false)))
    }

    #[tokio::test]
    async fn sync_exec_captures_output_and_exit_code() {
        let engine = test_engine(PermissionLevel::TestMode);
        let out = engine
            .exec_sync(ExecRequest {
                command: "echo deskmesh-ok".to_string(),
                cwd: None,
                timeout_secs: Some(10),
                env: BTreeMap::new(),
                use_pty: false,
                shell: ShellKind::Auto,
                detached: false,
                args: Vec::new(),
            })
            .await
            .expect("exec sync");
        assert_eq!(out.exit_code, 0);
        assert!(out.stdout.contains("deskmesh-ok"));
        assert!(!out.truncated);
    }

    #[tokio::test]
    async fn pty_exec_captures_output() {
        let engine = test_engine(PermissionLevel::TestMode);
        let out = engine
            .exec_sync(ExecRequest {
                command: "echo pty-ok".to_string(),
                cwd: None,
                timeout_secs: Some(20),
                env: BTreeMap::new(),
                use_pty: true,
                shell: ShellKind::Auto,
                detached: false,
                args: Vec::new(),
            })
            .await
            .expect("exec pty");
        assert_eq!(out.exit_code, 0);
        assert!(out.stdout.contains("pty-ok"));
    }

    #[test]
    fn powershell_encoded_command_roundtrips_utf16le_with_utf8_prefix() {
        let encoded = encode_powershell_encoded_command("Write-Output '你好'");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .expect("valid base64");
        assert_eq!(bytes.len() % 2, 0);
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let decoded = String::from_utf16(&units).expect("valid utf-16");
        assert!(decoded.contains("$ProgressPreference = 'SilentlyContinue'"));
        assert!(decoded.contains("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8"));
        assert!(decoded.contains("$OutputEncoding = [System.Text.Encoding]::UTF8"));
        assert!(decoded.contains("Write-Output '你好'"));
    }

    #[test]
    fn dsr_query_scanner_handles_split_and_repeated_sequences() {
        let mut buf = Vec::new();
        let mut scan_pos = 0usize;

        buf.extend_from_slice(b"hello \x1b[6");
        assert_eq!(scan_dsr_queries(&buf, &mut scan_pos), 0);

        buf.extend_from_slice(b"n world \x1b[6n\x1b[6n");
        assert_eq!(scan_dsr_queries(&buf, &mut scan_pos), 3);

        buf.extend_from_slice(b" trailing");
        assert_eq!(scan_dsr_queries(&buf, &mut scan_pos), 0);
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
    fn ring_log_buffer_bounds_memory_and_keeps_offsets() {
        let mut ring = RingLogBuffer::new(128);
        ring.push(&[b'x'; 100]);
        let (first, off1) = ring.read_since(0);
        assert_eq!(first.len(), 100);
        assert_eq!(off1, 100);

        ring.push(&[b'y'; 80]);
        let (delta, off2) = ring.read_since(off1);
        assert_eq!(delta.len(), 80);
        assert_eq!(off2, 180);
        assert!(delta.iter().all(|&b| b == b'y'));

        let (all_retained, off3) = ring.read_since(0);
        assert_eq!(all_retained.len(), 128);
        assert_eq!(off3, 180);
    }

    #[test]
    fn permission_and_kill_switch_guard_commands() {
        assert!(check_command_allowed("echo hi", PermissionLevel::ReadOnly, false).is_err());
        assert!(check_command_allowed("rm -rf /", PermissionLevel::TestMode, false).is_err());
        assert!(check_command_allowed("echo hi", PermissionLevel::FullControl, true).is_err());
        assert!(check_command_allowed("echo hi", PermissionLevel::TestMode, false).is_ok());
    }

    #[tokio::test]
    async fn sync_exec_enforces_timeout() {
        let engine = test_engine(PermissionLevel::TestMode);
        let cmd = if cfg!(windows) {
            "Start-Sleep -Seconds 5"
        } else {
            "sleep 5"
        };
        let res = engine
            .exec_sync(ExecRequest {
                command: cmd.to_string(),
                cwd: None,
                timeout_secs: Some(1),
                env: BTreeMap::new(),
                use_pty: false,
                shell: ShellKind::Auto,
                detached: false,
                args: Vec::new(),
            })
            .await;
        assert!(matches!(res, Err(ExecError::TimedOut(1))));
    }

    #[tokio::test]
    async fn background_process_start_poll_and_kill() {
        let engine = test_engine(PermissionLevel::TestMode);
        let cmd = if cfg!(windows) {
            "[Console]::WriteLine('line1'); [Console]::Out.Flush(); Start-Sleep -Seconds 15"
        } else {
            "echo line1; sleep 5"
        };
        let (pid, os_pid) = engine
            .start(ExecRequest {
                command: cmd.to_string(),
                cwd: None,
                timeout_secs: None,
                env: BTreeMap::new(),
                use_pty: false,
                shell: ShellKind::Auto,
                detached: false,
                args: Vec::new(),
            })
            .await
            .expect("start background proc");
        assert!(os_pid.is_some());

        let listed = engine.list().await;
        assert!(
            listed
                .iter()
                .any(|p| p.process_id == pid.0 && p.pid == os_pid)
        );

        let mut collected = String::new();
        let mut offset = 0;
        for _ in 0..200 {
            let (_status, chunk, next) = engine.poll(&pid, offset).await.expect("poll");
            collected.push_str(&chunk);
            offset = next;
            if collected.contains("line1") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(collected.contains("line1"));
        assert!(engine.kill(&pid, true).await.expect("kill"));
        let (status, _, _) = engine.poll(&pid, offset).await.expect("poll after kill");
        assert_eq!(status, ProcessStatus::Killed);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn direct_exec_and_detached_list_work() {
        let engine = test_engine(PermissionLevel::TestMode);
        let out = engine
            .exec_sync(ExecRequest {
                command: "/bin/echo".to_string(),
                cwd: None,
                timeout_secs: Some(5),
                env: BTreeMap::new(),
                use_pty: false,
                shell: ShellKind::Direct,
                detached: false,
                args: vec!["direct-arg".to_string()],
            })
            .await
            .expect("direct exec");
        assert_eq!(out.exit_code, 0);
        assert!(out.stdout.contains("direct-arg"));

        let (proc_id, os_pid) = engine
            .start(ExecRequest {
                command: "sleep".to_string(),
                cwd: None,
                timeout_secs: None,
                env: BTreeMap::new(),
                use_pty: false,
                shell: ShellKind::Direct,
                detached: true,
                args: vec!["15".to_string()],
            })
            .await
            .expect("start detached");
        assert!(os_pid.is_some());
        let listed = engine.list().await;
        let entry = listed
            .iter()
            .find(|p| p.process_id == proc_id.0)
            .expect("detached entry in list");
        assert!(entry.detached);
        assert_eq!(entry.pid, os_pid);
        assert!(engine.kill(&proc_id, true).await.expect("kill detached"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn process_kill_terminates_entire_unix_process_group() {
        let engine = test_engine(PermissionLevel::TestMode);
        let (proc_id, _) = engine
            .start(ExecRequest {
                command: "sleep 30 & echo $!; wait".to_string(),
                cwd: None,
                timeout_secs: None,
                env: BTreeMap::new(),
                use_pty: false,
                shell: ShellKind::Sh,
                detached: false,
                args: Vec::new(),
            })
            .await
            .expect("start shell with child");

        let mut child_pid_str = String::new();
        let mut offset = 0;
        for _ in 0..100 {
            let (_status, chunk, next) = engine.poll(&proc_id, offset).await.expect("poll");
            child_pid_str.push_str(&chunk);
            offset = next;
            if child_pid_str.contains('\n') {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let child_pid: u32 = child_pid_str
            .trim()
            .parse()
            .expect("captured child sleep pid");

        assert!(engine.kill(&proc_id, true).await.expect("kill group"));
        tokio::time::sleep(Duration::from_millis(150)).await;

        let alive = Command::new("/bin/kill")
            .args(["-0", &child_pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(
            !alive,
            "sub-child pid {child_pid} must not survive process group kill"
        );
    }
}
