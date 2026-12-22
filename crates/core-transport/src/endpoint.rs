use crate::framing::{
    ALPN_CONTROL, ALPN_PAIRING, StreamKind, read_frame, read_stream_kind, write_frame,
    write_stream_kind,
};
use crate::tls::{build_client_config, build_server_config, extract_alpn, extract_peer_fingerprint};
use crate::transfer::{handle_incoming_file_transfer, pull_file_stream, push_file_stream};
use crate::TransportError;
use deskmesh_crypto::{
    ControllerPairer, NodeCertificate, NodePairer, PairChallenge, PairComplete, PairConfirm,
    PairInit, PairingTicket, PeerIdentity, TrustStore, TrustedPeer, unix_now_secs,
};
use deskmesh_protocol::{
    ControlRequest, ControlResponse, FileTransferAck, NodeInfo, PairingCode, PermissionLevel,
};
use quinn::{Connection, Endpoint, VarInt};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

const CLOSE_OK: u32 = 0;
const CLOSE_FORBIDDEN: u32 = 403;
const CLOSE_PAIRING_ERROR: u32 = 401;

/// Callback invoked by `QuicNodeServer` for control RPCs other than `Ping` and `GetNodeInfo`.
pub type ControlHandler =
    Arc<dyn Fn(ControlRequest) -> ControlResponse + Send + Sync + 'static>;

/// Single-port QUIC server running on a DeskMesh Node.
///
/// Serves both strict pinned-fingerprint mTLS (`deskmesh/1`) and one-time SPAKE2 pairing
/// (`deskmesh-pair/1`) on the same UDP socket.
pub struct QuicNodeServer {
    endpoint: Endpoint,
    local_addr: SocketAddr,
    node_info: Arc<RwLock<NodeInfo>>,
    node_identity: PeerIdentity,
    trust_store: Arc<RwLock<Box<dyn TrustStore>>>,
    verifier_store: Arc<dyn TrustStore>,
    pairing_ticket: Arc<Mutex<Option<PairingTicket>>>,
    pairing_enabled: Arc<AtomicBool>,
    kill_switch_flag: Arc<AtomicBool>,
    handler: ControlHandler,
}

impl QuicNodeServer {
    /// Bind a new `QuicNodeServer` to `bind_addr` (pass `127.0.0.1:0` in tests).
    pub fn bind(
        bind_addr: SocketAddr,
        cert: &NodeCertificate,
        node_info: NodeInfo,
        trust_store: Arc<RwLock<Box<dyn TrustStore>>>,
        verifier_store: Arc<dyn TrustStore>,
    ) -> Result<Self, TransportError> {
        let pairing_enabled = Arc::new(AtomicBool::new(false));
        let server_config = build_server_config(cert, verifier_store.clone(), pairing_enabled.clone())?;
        let endpoint = Endpoint::server(server_config, bind_addr)
            .map_err(|err| TransportError::Bind(err.to_string()))?;
        let local_addr = endpoint
            .local_addr()
            .map_err(|err| TransportError::Bind(err.to_string()))?;

        let node_identity = PeerIdentity {
            node_id: node_info.id.clone(),
            display_name: node_info.name.clone(),
            fingerprint: cert.fingerprint.clone(),
            os: node_info.os,
            arch: node_info.arch,
        };

        let handler: ControlHandler = Arc::new(|_| ControlResponse::Error {
            code: "not_implemented".to_string(),
            message: "request handler not wired in M1".to_string(),
        });

        Ok(Self {
            endpoint,
            local_addr,
            node_info: Arc::new(RwLock::new(node_info)),
            node_identity,
            trust_store,
            verifier_store,
            pairing_ticket: Arc::new(Mutex::new(None)),
            pairing_enabled,
            kill_switch_flag: Arc::new(AtomicBool::new(false)),
            handler,
        })
    }

    /// Share an external atomic kill-switch flag (e.g. from `NodeService::kill_switch`).
    pub fn with_kill_switch_flag(mut self, flag: Arc<AtomicBool>) -> Self {
        self.kill_switch_flag = flag;
        self
    }

    /// Update the live `PermissionLevel` advertised and enforced by this server.
    pub async fn set_permission(&self, level: PermissionLevel) {
        self.node_info.write().await.permission = level;
    }

    /// Replace the fallback handler for control RPC requests.
    pub fn with_handler(mut self, handler: ControlHandler) -> Self {
        self.handler = handler;
        self
    }

    /// Actual local UDP address bound by the QUIC server.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Activate a one-time 6-digit pairing ticket, allowing `deskmesh-pair/1` handshakes.
    pub fn set_pairing_ticket(&self, ticket: PairingTicket) {
        if let Ok(mut guard) = self.pairing_ticket.lock() {
            *guard = Some(ticket);
            self.pairing_enabled.store(true, Ordering::SeqCst);
        }
    }

    /// Disable any active pairing ticket so untrusted clients are rejected during TLS handshake.
    pub fn clear_pairing_ticket(&self) {
        if let Ok(mut guard) = self.pairing_ticket.lock() {
            *guard = None;
            self.pairing_enabled.store(false, Ordering::SeqCst);
        }
    }

    /// Gracefully shut down the QUIC endpoint.
    pub fn close(&self) {
        self.endpoint.close(VarInt::from_u32(CLOSE_OK), b"shutdown");
    }

    /// Accept incoming connections until the endpoint is closed.
    pub async fn run(&self) {
        while let Some(incoming) = self.endpoint.accept().await {
            let node_info = self.node_info.clone();
            let node_identity = self.node_identity.clone();
            let trust_store = self.trust_store.clone();
            let verifier_store = self.verifier_store.clone();
            let pairing_ticket = self.pairing_ticket.clone();
            let pairing_enabled = self.pairing_enabled.clone();
            let kill_switch_flag = self.kill_switch_flag.clone();
            let handler = self.handler.clone();

            tokio::spawn(async move {
                let conn = match incoming.await {
                    Ok(conn) => conn,
                    Err(err) => {
                        debug!(error = %err, "incoming QUIC handshake rejected");
                        return;
                    }
                };

                let peer_fp = match extract_peer_fingerprint(&conn) {
                    Ok(fp) => fp,
                    Err(err) => {
                        warn!(error = %err, "closing connection without peer certificate");
                        conn.close(VarInt::from_u32(CLOSE_FORBIDDEN), b"missing cert");
                        return;
                    }
                };

                match extract_alpn(&conn).as_deref() {
                    Some(ALPN_PAIRING) => {
                        handle_pairing_connection(
                            conn,
                            peer_fp,
                            node_identity,
                            trust_store,
                            pairing_ticket,
                            pairing_enabled,
                        )
                        .await;
                    }
                    Some(ALPN_CONTROL) => {
                        let trusted = verifier_store.contains(&peer_fp).unwrap_or(false);
                        if !trusted {
                            warn!(fp = %peer_fp.short(), "rejecting untrusted peer on control ALPN");
                            conn.close(VarInt::from_u32(CLOSE_FORBIDDEN), b"untrusted peer");
                            return;
                        }
                        handle_control_connection(conn, node_info, kill_switch_flag, handler).await;
                    }
                    other => {
                        warn!(alpn = ?other, "closing connection with unknown ALPN");
                        conn.close(VarInt::from_u32(CLOSE_FORBIDDEN), b"unknown alpn");
                    }
                }
            });
        }
    }
}

async fn handle_pairing_connection(
    conn: Connection,
    actual_controller_fp: deskmesh_crypto::Fingerprint,
    node_identity: PeerIdentity,
    trust_store: Arc<RwLock<Box<dyn TrustStore>>>,
    pairing_ticket: Arc<Mutex<Option<PairingTicket>>>,
    pairing_enabled: Arc<AtomicBool>,
) {
    let (mut send, mut recv) = match conn.accept_bi().await {
        Ok(streams) => streams,
        Err(err) => {
            debug!(error = %err, "pairing stream open failed");
            return;
        }
    };

    if !matches!(read_stream_kind(&mut recv).await, Ok(StreamKind::Pairing)) {
        conn.close(VarInt::from_u32(CLOSE_PAIRING_ERROR), b"expected pairing stream");
        return;
    }

    let init: PairInit = match read_frame(&mut recv).await {
        Ok(msg) => msg,
        Err(err) => {
            warn!(error = %err, "invalid PairInit frame");
            conn.close(VarInt::from_u32(CLOSE_PAIRING_ERROR), b"invalid PairInit");
            return;
        }
    };

    let now = unix_now_secs();
    let respond_result = {
        let mut guard = match pairing_ticket.lock() {
            Ok(g) => g,
            Err(_) => {
                conn.close(VarInt::from_u32(CLOSE_PAIRING_ERROR), b"ticket lock error");
                return;
            }
        };
        match guard.as_mut() {
            Some(ticket) => {
                let res = NodePairer::respond(
                    ticket,
                    &node_identity,
                    init,
                    &actual_controller_fp,
                    now,
                );
                if !ticket.is_active(now) {
                    *guard = None;
                    pairing_enabled.store(false, Ordering::SeqCst);
                }
                res
            }
            None => Err(deskmesh_crypto::CryptoError::PairingFailed(
                "no active pairing ticket".to_string(),
            )),
        }
    };

    let (pairer, challenge) = match respond_result {
        Ok(pair) => pair,
        Err(err) => {
            let _ = write_frame(
                &mut send,
                &PairComplete {
                    accepted: false,
                    mac_b: Vec::new(),
                    error: Some(err.to_string()),
                },
            )
            .await;
            let _ = send.finish();
            conn.close(VarInt::from_u32(CLOSE_PAIRING_ERROR), b"pairing rejected");
            return;
        }
    };

    if write_frame(&mut send, &challenge).await.is_err() {
        return;
    }

    let confirm: PairConfirm = match read_frame(&mut recv).await {
        Ok(msg) => msg,
        Err(_) => return,
    };

    match pairer.verify_confirm(confirm) {
        Ok((complete, trusted_peer)) => {
            if let Err(err) = trust_store.write().await.save_peer(trusted_peer.clone()) {
                warn!(error = %err, "failed to persist newly paired peer");
                let _ = write_frame(
                    &mut send,
                    &PairComplete {
                        accepted: false,
                        mac_b: Vec::new(),
                        error: Some(err.to_string()),
                    },
                )
                .await;
                let _ = send.finish();
                return;
            }

            if let Ok(mut guard) = pairing_ticket.lock() {
                if let Some(ticket) = guard.as_mut() {
                    ticket.mark_used();
                }
                *guard = None;
                pairing_enabled.store(false, Ordering::SeqCst);
            }

            let _ = write_frame(&mut send, &complete).await;
            let _ = send.finish();
            let _ = send.stopped().await;
            info!(
                peer_id = %trusted_peer.node_id,
                fp = %trusted_peer.fingerprint.short(),
                "paired new controller"
            );
            conn.close(VarInt::from_u32(CLOSE_OK), b"paired");
        }
        Err(err) => {
            let _ = write_frame(
                &mut send,
                &PairComplete {
                    accepted: false,
                    mac_b: Vec::new(),
                    error: Some(err.to_string()),
                },
            )
            .await;
            let _ = send.finish();
            let _ = send.stopped().await;
            conn.close(VarInt::from_u32(CLOSE_PAIRING_ERROR), b"bad confirmation");
        }
    }
}

async fn handle_control_connection(
    conn: Connection,
    node_info: Arc<RwLock<NodeInfo>>,
    kill_switch_flag: Arc<AtomicBool>,
    handler: ControlHandler,
) {
    loop {
        let (mut send, mut recv) = match conn.accept_bi().await {
            Ok(streams) => streams,
            Err(_) => break,
        };

        let kind = match read_stream_kind(&mut recv).await {
            Ok(kind) => kind,
            Err(_) => continue,
        };

        match kind {
            StreamKind::Control => {
                let req: ControlRequest = match read_frame(&mut recv).await {
                    Ok(msg) => msg,
                    Err(err) => {
                        warn!(error = %err, "failed to decode control request");
                        continue;
                    }
                };

                let response = match req {
                    ControlRequest::Ping => ControlResponse::Pong,
                    ControlRequest::GetNodeInfo => ControlResponse::NodeInfo {
                        info: node_info.read().await.clone(),
                    },
                    ControlRequest::SetPermission { level } => {
                        node_info.write().await.permission = level;
                        ControlResponse::Ack
                    }
                    ControlRequest::TriggerKillSwitch => {
                        kill_switch_flag.store(true, Ordering::SeqCst);
                        ControlResponse::Ack
                    }
                    ControlRequest::ResetKillSwitch => {
                        kill_switch_flag.store(false, Ordering::SeqCst);
                        ControlResponse::Ack
                    }
                    other => handler(other),
                };

                let _ = write_frame(&mut send, &response).await;
                let _ = send.finish();
            }
            StreamKind::FileTransfer => {
                let perm = node_info.read().await.permission;
                let stopped = kill_switch_flag.load(Ordering::SeqCst);
                handle_incoming_file_transfer(&mut send, &mut recv, perm, stopped).await;
            }
            StreamKind::Pairing => {
                conn.close(VarInt::from_u32(CLOSE_FORBIDDEN), b"unexpected pairing stream");
                break;
            }
        }
    }
}

/// Active pinned-mTLS control session between a Controller and a paired Node.
#[derive(Clone)]
pub struct ControlSession {
    connection: Connection,
    peer_fingerprint: deskmesh_crypto::Fingerprint,
}

impl ControlSession {
    pub fn peer_fingerprint(&self) -> &deskmesh_crypto::Fingerprint {
        &self.peer_fingerprint
    }

    pub fn remote_address(&self) -> SocketAddr {
        self.connection.remote_address()
    }

    /// Send a single `ControlRequest` over a fresh multiplexed QUIC stream and await its response.
    pub async fn request(&self, req: &ControlRequest) -> Result<ControlResponse, TransportError> {
        let (mut send, mut recv) = self
            .connection
            .open_bi()
            .await
            .map_err(|err| TransportError::Disconnected(err.to_string()))?;

        write_stream_kind(&mut send, StreamKind::Control).await?;
        write_frame(&mut send, req).await?;
        send.finish()
            .map_err(|err| TransportError::Stream(format!("finish control stream: {err}")))?;

        read_frame(&mut recv).await
    }

    /// Send a heartbeat `Ping` and verify a `Pong` response.
    pub async fn ping(&self) -> Result<(), TransportError> {
        match self.request(&ControlRequest::Ping).await? {
            ControlResponse::Pong => Ok(()),
            other => Err(TransportError::Protocol(format!(
                "expected Pong, got {other:?}"
            ))),
        }
    }

    /// Query the node's live metadata (`NodeInfo`).
    pub async fn get_node_info(&self) -> Result<NodeInfo, TransportError> {
        match self.request(&ControlRequest::GetNodeInfo).await? {
            ControlResponse::NodeInfo { info } => Ok(info),
            other => Err(TransportError::Protocol(format!(
                "expected NodeInfo, got {other:?}"
            ))),
        }
    }

    /// Periodically send `Ping` heartbeats until the connection drops or `shutdown` triggers.
    pub async fn heartbeat_loop(&self, interval: Duration) -> Result<(), TransportError> {
        let mut ticker = tokio::time::interval(interval);
        loop {
            ticker.tick().await;
            self.ping().await?;
        }
    }

    /// Stream a local file directly to the remote Node over `StreamKind::FileTransfer`.
    pub async fn push_file(
        &self,
        local_path: &Path,
        remote_path: &str,
        overwrite: bool,
    ) -> Result<FileTransferAck, TransportError> {
        push_file_stream(&self.connection, local_path, remote_path, overwrite).await
    }

    /// Stream a remote file directly to local disk over `StreamKind::FileTransfer`.
    pub async fn pull_file(
        &self,
        remote_path: &str,
        local_path: &Path,
        overwrite: bool,
    ) -> Result<FileTransferAck, TransportError> {
        pull_file_stream(&self.connection, remote_path, local_path, overwrite).await
    }

    pub fn close(&self) {
        self.connection.close(VarInt::from_u32(CLOSE_OK), b"bye");
    }
}

/// QUIC client helpers used by the DeskMesh Controller.
pub struct QuicControllerClient;

impl QuicControllerClient {
    /// Pair with a Node over `deskmesh-pair/1` using its 6-digit SPAKE2 code.
    pub async fn pair_with_node(
        addr: SocketAddr,
        code: &PairingCode,
        controller_cert: &NodeCertificate,
        controller_identity: &PeerIdentity,
        trust_store: &mut dyn TrustStore,
    ) -> Result<TrustedPeer, TransportError> {
        let mut endpoint = Endpoint::client("0.0.0.0:0".parse().expect("valid client bind"))
            .map_err(|err| TransportError::Bind(err.to_string()))?;
        let client_config = build_client_config(controller_cert, None, ALPN_PAIRING)?;
        endpoint.set_default_client_config(client_config);

        let conn = endpoint
            .connect(addr, "deskmesh.local")
            .map_err(|err| TransportError::Connect(err.to_string()))?
            .await
            .map_err(|err| TransportError::Connect(err.to_string()))?;

        let actual_node_fp = extract_peer_fingerprint(&conn)?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|err| TransportError::Stream(format!("open pairing stream: {err}")))?;

        let (mut pairer, init) = ControllerPairer::start(code, controller_identity);
        write_stream_kind(&mut send, StreamKind::Pairing).await?;
        write_frame(&mut send, &init).await?;

        let challenge: PairChallenge = read_frame(&mut recv).await?;
        let confirm = pairer
            .handle_challenge(challenge, &actual_node_fp)
            .map_err(|err| TransportError::Pairing(err.to_string()))?;
        write_frame(&mut send, &confirm).await?;
        let _ = send.finish();

        let complete: PairComplete = read_frame(&mut recv).await?;
        let trusted_node = pairer
            .verify_complete(complete)
            .map_err(|err| TransportError::Pairing(err.to_string()))?;

        trust_store
            .save_peer(trusted_node.clone())
            .map_err(|err| TransportError::Pairing(format!("persist peer: {err}")))?;

        conn.close(VarInt::from_u32(CLOSE_OK), b"paired");
        endpoint.wait_idle().await;
        Ok(trusted_node)
    }

    /// Connect to an already-paired Node using strict pinned-fingerprint mTLS (`deskmesh/1`).
    pub async fn connect_trusted(
        addr: SocketAddr,
        controller_cert: &NodeCertificate,
        trust_store: Arc<dyn TrustStore>,
    ) -> Result<ControlSession, TransportError> {
        let mut endpoint = Endpoint::client("0.0.0.0:0".parse().expect("valid client bind"))
            .map_err(|err| TransportError::Bind(err.to_string()))?;
        let client_config = build_client_config(controller_cert, Some(trust_store), ALPN_CONTROL)?;
        endpoint.set_default_client_config(client_config);

        let conn = endpoint
            .connect(addr, "deskmesh.local")
            .map_err(|err| TransportError::Connect(err.to_string()))?
            .await
            .map_err(|err| TransportError::Connect(err.to_string()))?;

        let peer_fingerprint = extract_peer_fingerprint(&conn)?;
        Ok(ControlSession {
            connection: conn,
            peer_fingerprint,
        })
    }

    /// Connect with exponential backoff retries until connected or `max_attempts` is exhausted.
    pub async fn connect_with_reconnect(
        addr: SocketAddr,
        controller_cert: &NodeCertificate,
        trust_store: Arc<dyn TrustStore>,
        max_attempts: usize,
        initial_backoff: Duration,
    ) -> Result<ControlSession, TransportError> {
        let mut delay = initial_backoff;
        let mut last_err = None;
        for attempt in 0..max_attempts.max(1) {
            match Self::connect_trusted(addr, controller_cert, trust_store.clone()).await {
                Ok(session) => return Ok(session),
                Err(err) => {
                    last_err = Some(err);
                    if attempt + 1 < max_attempts {
                        tokio::time::sleep(delay).await;
                        delay = (delay * 2).min(Duration::from_secs(15));
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| TransportError::Disconnected("no attempts made".to_string())))
    }
}
