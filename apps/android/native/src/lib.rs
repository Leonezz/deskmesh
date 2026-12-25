//! Android uses DeskMesh's authenticated transport with global accessibility
//! UI control, staging-dir file transfers, shell execution, and APK install.
//! The APK owns the session lifetime.
use async_trait::async_trait;
use deskmesh_crypto::{
    FileTrustStore, NodeCertificate, PairingTicket, PeerIdentity, TrustStore,
    generate_pairing_code, unix_now_secs,
};
use deskmesh_protocol::{
    AndroidOperation, Arch, ControlRequest, ControlResponse, NodeId, NodeInfo, NodeStatus, OsKind,
    PROTOCOL_VERSION, PermissionLevel, TransferDirection,
};
use deskmesh_transport::{NodeRequestHandler, QuicNodeServer, TransportConfig};
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "android")]
mod bridge;

/// Blocking platform operations are serialized outside the QUIC event loop.
pub trait AndroidUi: Send + Sync + 'static {
    fn dispatch(&self, request: ControlRequest) -> Result<ControlResponse, String>;
}

struct AndroidHandler {
    info: NodeInfo,
    staging_dir: PathBuf,
    paused: Arc<AtomicBool>,
    ui: Arc<dyn AndroidUi>,
    available: Arc<Semaphore>,
}

fn error(code: &str, message: &str) -> ControlResponse {
    ControlResponse::Error {
        code: code.into(),
        message: message.into(),
    }
}

#[async_trait]
impl NodeRequestHandler for AndroidHandler {
    fn resolve_transfer_path(&self, remote_path: &str) -> PathBuf {
        let candidate = Path::new(remote_path);
        if candidate.is_absolute() {
            return candidate.to_path_buf();
        }
        let mut relative = PathBuf::new();
        for component in candidate.components() {
            if let Component::Normal(part) = component {
                relative.push(part);
            }
        }
        if relative.as_os_str().is_empty() {
            self.staging_dir.join("upload.bin")
        } else {
            self.staging_dir.join(relative)
        }
    }

    async fn authorize_file_transfer(
        &self,
        direction: TransferDirection,
        _remote_path: &str,
    ) -> Result<(), String> {
        if self.paused.load(Ordering::Acquire) {
            return Err("Remote control is paused".into());
        }
        if direction == TransferDirection::Push && self.info.permission == PermissionLevel::ReadOnly
        {
            return Err("This Android session is read-only".into());
        }
        Ok(())
    }

    async fn handle_control(&self, request: ControlRequest) -> ControlResponse {
        use ControlRequest::*;
        let paused = self.paused.load(Ordering::Acquire);
        match &request {
            Ping => return ControlResponse::Pong,
            GetNodeInfo { .. } => {
                let mut info = self.info.clone();
                if paused {
                    info.status = NodeStatus::Paused;
                }
                return ControlResponse::NodeInfo {
                    info,
                    load: None,
                    link: None,
                };
            }
            TriggerKillSwitch | ResetKillSwitch => {
                // Only affects the controller pause. Local Stop closes the endpoint.
                self.paused
                    .store(matches!(request, TriggerKillSwitch), Ordering::Release);
                return ControlResponse::Ack;
            }
            _ if paused => return error("paused", "Remote control is paused"),
            ScreenObserve { .. }
            | Android {
                operation:
                    AndroidOperation::Status
                    | AndroidOperation::Diagnostics
                    | AndroidOperation::ListApps { .. },
            } => {}
            UiAction { .. }
            | ExecCommand { .. }
            | Android {
                operation:
                    AndroidOperation::LaunchApp { .. }
                    | AndroidOperation::StopApp { .. }
                    | AndroidOperation::RestartApp { .. }
                    | AndroidOperation::InstallApk { .. },
            } => {
                if self.info.permission == PermissionLevel::ReadOnly {
                    return error("read_only", "This Android session is read-only");
                }
            }
            _ => return error("unsupported", "Operation unavailable on Android"),
        }
        let Ok(permit) = self.available.clone().try_acquire_owned() else {
            return error("busy", "Wait for the previous Android operation to finish");
        };
        let ui = self.ui.clone();
        let paused = self.paused.clone();
        let response = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if paused.load(Ordering::Acquire) {
                return Ok(error("paused", "Remote control is paused"));
            }
            ui.dispatch(request)
        })
        .await;
        match response {
            Ok(Ok(response)) if !self.paused.load(Ordering::Acquire) => response,
            Ok(Ok(_)) => error("paused", "Remote control is paused"),
            Ok(Err(message)) => error("android_error", &message),
            Err(_) => error("android_error", "Android UI worker stopped"),
        }
    }
}

pub struct AndroidNode {
    server: Arc<QuicNodeServer>,
    trust: Arc<FileTrustStore>,
    identity: PeerIdentity,
    paused: Arc<AtomicBool>,
    cancel: CancellationToken,
}

impl AndroidNode {
    /// Must be called in a Tokio runtime. The directory is app-private and excluded from backups.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        directory: &Path,
        staging_dir: &Path,
        node_id: NodeId,
        name: String,
        resolution: String,
        read_only: bool,
        config: TransportConfig,
        ui: Arc<dyn AndroidUi>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let _ = std::fs::create_dir_all(staging_dir);
        let cert = NodeCertificate::load_or_generate(directory, &node_id)?;
        let trust = Arc::new(FileTrustStore::load(directory.join("trusted_peers.json"))?);
        let identity = PeerIdentity {
            node_id: node_id.clone(),
            display_name: name.clone(),
            fingerprint: cert.fingerprint.clone(),
            os: OsKind::Android,
            arch: Arch::current(),
        };
        let paused = Arc::new(AtomicBool::new(false));
        let info = NodeInfo {
            id: node_id,
            name,
            os: identity.os,
            arch: identity.arch,
            status: NodeStatus::Online,
            permission: if read_only {
                PermissionLevel::ReadOnly
            } else {
                PermissionLevel::TestMode
            },
            resolution: Some(resolution),
            address: None,
            // The node runs inside the app. When Shizuku is connected, shell
            // and install commands execute with ADB shell (UID 2000) privileges.
            elevated: Some(false),
            gui_available: Some(true),
            shell: Some("sh".into()),
        };
        let handler = AndroidHandler {
            info,
            staging_dir: staging_dir.to_path_buf(),
            paused: paused.clone(),
            ui,
            available: Arc::new(Semaphore::new(1)),
        };
        let server = Arc::new(
            QuicNodeServer::bind(&config, &cert, identity.clone(), trust.clone())?
                .with_handler(Arc::new(handler)),
        );
        let cancel = CancellationToken::new();
        let listener = server.clone();
        let shutdown = cancel.clone();
        tokio::spawn(async move { listener.run(shutdown).await });
        Ok(Self {
            server,
            trust,
            identity,
            paused,
            cancel,
        })
    }

    /// This method is only reachable from the local TV controls, never via RPC.
    pub fn local_status(&self, pair: bool) -> Value {
        let now = unix_now_secs();
        if pair {
            self.server
                .set_pairing_ticket(PairingTicket::new(generate_pairing_code(), now));
        }
        let ticket = self.server.active_pairing_ticket(now);
        json!({
            "port": self.server.local_addr().port(),
            "txt": {
                "id": self.identity.node_id, "name": self.identity.display_name,
                "os": self.identity.os, "arch": self.identity.arch,
                "fp": self.identity.fingerprint.short(), "ver": PROTOCOL_VERSION,
            },
            "controllers": self.trust.list_peers().unwrap_or_default().len(),
            "paused": self.paused.load(Ordering::Acquire),
            "code": ticket.as_ref().map(|(code, _)| code.as_str()),
            "remaining": ticket.map_or(0, |(_, expires)| expires.saturating_sub(now)),
        })
    }
}

impl Drop for AndroidNode {
    fn drop(&mut self) {
        self.paused.store(true, Ordering::Release);
        self.server.clear_pairing_ticket();
        self.server.close();
        self.cancel.cancel();
    }
}
