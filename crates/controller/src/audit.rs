use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Single append-only audit log entry capturing an IPC/MCP action and outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub timestamp_unix_secs: u64,
    pub action: String,
    pub node: Option<String>,
    pub ok: bool,
    pub summary: String,
}

/// JSONL-backed append-only audit log (`audit_log.jsonl`) with Markdown replay export.
#[derive(Debug, Clone)]
pub struct AuditLog {
    path: PathBuf,
}

impl AuditLog {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&self, entry: &AuditEntry) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let line = serde_json::to_string(entry).unwrap_or_else(|_| "{}".to_string());
        writeln!(file, "{line}")
    }

    pub fn record(&self, action: impl Into<String>, node: Option<String>, ok: bool, summary: impl Into<String>) {
        let timestamp_unix_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let entry = AuditEntry {
            timestamp_unix_secs,
            action: action.into(),
            node,
            ok,
            summary: summary.into(),
        };
        let _ = self.append(&entry);
    }

    pub fn read_all(&self) -> std::io::Result<Vec<AuditEntry>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let content = fs::read_to_string(&self.path)?;
        let entries = content
            .lines()
            .filter_map(|line| serde_json::from_str::<AuditEntry>(line).ok())
            .collect();
        Ok(entries)
    }

    /// Render the audit timeline as a Markdown test replay report.
    pub fn export_markdown_report(&self) -> std::io::Result<String> {
        let entries = self.read_all()?;
        let mut out = String::from("# DeskMesh Audit Replay Report\n\n");
        if entries.is_empty() {
            out.push_str("_No recorded actions yet._\n");
            return Ok(out);
        }
        out.push_str("| Timestamp | Action | Node | Result | Summary |\n");
        out.push_str("| :--- | :--- | :--- | :--- | :--- |\n");
        for e in entries {
            let status = if e.ok { "OK" } else { "ERROR" };
            let node = e.node.unwrap_or_else(|| "-".to_string());
            let clean_summary = e.summary.replace('|', "\\|").replace('\n', " ");
            out.push_str(&format!(
                "| {} | `{}` | `{}` | {} | {} |\n",
                e.timestamp_unix_secs, e.action, node, status, clean_summary
            ));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_log_appends_and_exports_markdown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = AuditLog::new(dir.path().join("audit_log.jsonl"));

        log.record("push_file", Some("win-test".to_string()), true, "app.msi 2048 bytes");
        log.record("exec_command", Some("win-test".to_string()), false, "exit 1 | stderr");

        let all = log.read_all().expect("read audit log");
        assert_eq!(all.len(), 2);

        let report = log.export_markdown_report().expect("export markdown");
        assert!(report.contains("# DeskMesh Audit Replay Report"));
        assert!(report.contains("`push_file`"));
        assert!(report.contains("`exec_command`"));
        assert!(report.contains("ERROR"));
    }
}
