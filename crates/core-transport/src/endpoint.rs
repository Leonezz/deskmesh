use crate::framing::{
    ALPN_CONTROL, ALPN_PAIRING, StreamKind, read_frame, read_stream_kind, write_frame,
    write_stream_kind,
};
use crate::tls::{
    build_client_config, build_server_config, extract_alpn, extract_peer_fingerprint,
};
use crate::transfer::{handle_incoming_file_transfer, pull_file_stream, push_file_stream};
use crate::{TransportConfig, TransportError};
use async_trait::async_trait;
use deskmesh_crypto::{
    ControllerPairer, NodeCertificate, NodePairer, PairingFrame, PairingTicket, PeerIdentity,
    TrustStore, TrustedPeer, unix_now_secs,
};
use deskmesh_protocol::{
    ControlRequest, ControlResponse, FileTransferAck, LinkStats, NodeInfo, PairingCode,
    TransferDirection,
};
use parking_lot::Mutex;
use quinn::{Connection, Endpoint, EndpointConfig, IdleTimeout, ServerConfig, VarInt};
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const CLOSE_OK: u32 = 0;
const CLOSE_FORBIDDEN: u32 = 403;
const CLOSE_PAIRING_ERROR: u32 = 401;
const MAX_CONCURRENT_STREAMS_PER_CONN: usize = 64;
const UDP_BUFFER_SIZES: [usize; 4] = [4 * 1024 * 1024, 2 * 1024 * 1024, 1024 * 1024, 512 * 1024];

fn build_quinn_transport_config(
    cfg: &TransportConfig,
) -> Result<Arc<quinn::TransportConfig>, TransportError> {
    let mut transport = quinn::TransportConfig::default();
    if cfg.keepalive_secs > 0 {
        transport.keep_alive_interval(Some(Duration::from_secs(cfg.keepalive_secs)));
    }
    if cfg.idle_timeout_secs > 0 {
        let timeout = IdleTimeout::try_from(Duration::from_secs(cfg.idle_timeout_secs))
            .map_err(|err| TransportError::Bind(format!("invalid idle timeout: {err}")))?;
        transport.max_idle_timeout(Some(timeout));
    }
    transport.stream_receive_window(VarInt::from_u32(4 * 1024 * 1024));
    transport.receive_window(VarInt::from_u32(16 * 1024 * 1024));
    transport.send_window(16 * 1024 * 1024);
    transport.initial_rtt(Duration::from_millis(25));
    // Avoid macOS sendmsg_x partial-batch/ENOBUFS silent drops and Linux Wi-Fi GSO micro-bursts.
    transport.enable_segmentation_offload(false);
    Ok(Arc::new(transport))
}

/// Application-layer RPC and file-transfer authorization handler plugged into `QuicNodeServer`.
///
/// Keeping policy and dispatch behind this trait keeps `deskmesh-transport` purely focused on
/// framing, mTLS, multiplexing, and backpressure.
#[async_trait]
pub trait NodeRequestHandler: Send + Sync + 'static {
    async fn handle_control(&self, req: ControlRequest) -> ControlResponse;

    async fn authorize_file_transfer(
        &self,
        _direction: TransferDirection,
        _remote_path: &str,
    ) -> Result<(), String> {
        Ok(())
    }

    fn resolve_transfer_path(&self, remote_path: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(remote_path)
    }
}

struct UnconfiguredHandler;

#[async_trait]
impl NodeRequestHandler for UnconfiguredHandler {
    async fn handle_control(&self, req: ControlRequest) -> ControlResponse {
        match req {
            ControlRequest::Ping => ControlResponse::Pong,
            _ => ControlResponse::Error {
                code: "not_implemented".to_string(),
                message: "node request handler not configured".to_string(),
            },
        }
    }
}

fn tune_udp_socket_buffers(socket: &Socket) {
    if socket.send_buffer_size().unwrap_or(0) < UDP_BUFFER_SIZES[0] {
        for size in UDP_BUFFER_SIZES {
            if socket.set_send_buffer_size(size).is_ok() {
                break;
            }
        }
    }
    if socket.recv_buffer_size().unwrap_or(0) < UDP_BUFFER_SIZES[0] {
        for size in UDP_BUFFER_SIZES {
            if socket.set_recv_buffer_size(size).is_ok() {
                break;
            }
        }
    }
}

fn bind_udp_socket(addr: SocketAddr, only_v6: bool) -> std::io::Result<std::net::UdpSocket> {
    let domain = if addr.is_ipv6() {
        Domain::IPV6
    } else {
        Domain::IPV4
    };
    let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    if addr.is_ipv6() && only_v6 {
        socket.set_only_v6(true)?;
    }
    tune_udp_socket_buffers(&socket);
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    Ok(socket.into())
}

fn is_family_unavailable(err: &std::io::Error) -> bool {
    if matches!(
        err.kind(),
        std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::Unsupported
    ) {
        return true;
    }
    match err.raw_os_error() {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        Some(97) => true, // EAFNOSUPPORT
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd"
        ))]
        Some(47) => true, // EAFNOSUPPORT
        #[cfg(windows)]
        Some(10047) => true, // WSAEAFNOSUPPORT
        _ => false,
    }
}

fn wrap_server_endpoint(
    server_config: ServerConfig,
    socket: std::net::UdpSocket,
) -> Result<Endpoint, TransportError> {
    let runtime = quinn::default_runtime()
        .ok_or_else(|| TransportError::Bind("no async runtime found".to_string()))?;
    Endpoint::new(
        EndpointConfig::default(),
        Some(server_config),
        socket,
        runtime,
    )
    .map_err(|err| TransportError::Bind(err.to_string()))
}

fn wrap_client_endpoint(socket: std::net::UdpSocket) -> Result<Endpoint, TransportError> {
    let runtime = quinn::default_runtime()
        .ok_or_else(|| TransportError::Bind("no async runtime found".to_string()))?;
    Endpoint::new(EndpointConfig::default(), None, socket, runtime)
        .map_err(|err| TransportError::Bind(err.to_string()))
}

/// Dual-stack single-port QUIC server running on a DeskMesh Node.
///
/// When bound to `[::]:<port>`, binds separate native IPv4 (`0.0.0.0:<port>`) and IPv6-only
/// (`[::]:<port>`, `IPV6_V6ONLY = true`) UDP endpoints on the same port to avoid `::ffff:`
/// mapped-address quirks on macOS/BSD while accepting IPv4, global/ULA IPv6, and scoped `fe80::`.
/// Serves both strict pinned-fingerprint mTLS (`deskmesh/1`) and one-time SPAKE2 pairing
/// (`deskmesh-pair/1`).
pub struct QuicNodeServer {
    endpoints: Vec<Endpoint>,
    local_addr: SocketAddr,
    node_identity: PeerIdentity,
    trust_store: Arc<dyn TrustStore>,
    pairing_ticket: Arc<Mutex<Option<PairingTicket>>>,
    pairing_enabled: Arc<AtomicBool>,
    handler: Arc<dyn NodeRequestHandler>,
}

impl QuicNodeServer {
    /// Bind a new `QuicNodeServer` using `config` and a single shared `TrustStore`.
    pub fn bind(
        config: &TransportConfig,
        cert: &NodeCertificate,
        node_identity: PeerIdentity,
        trust_store: Arc<dyn TrustStore>,
    ) -> Result<Self, TransportError> {
        let pairing_enabled = Arc::new(AtomicBool::new(false));
        let mut server_config =
            build_server_config(cert, trust_store.clone(), pairing_enabled.clone())?;
        server_config.transport_config(build_quinn_transport_config(config)?);

        let (endpoints, local_addr) = if config.bind_addr.is_ipv6()
            && config.bind_addr.ip().is_unspecified()
        {
            let requested_port = config.bind_addr.port();
            let max_attempts = if requested_port == 0 { 5 } else { 1 };
            let mut bound: Option<(Vec<Endpoint>, SocketAddr)> = None;
            let mut last_err = None;

            for attempt in 0..max_attempts {
                let v4_target = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), requested_port);
                match bind_udp_socket(v4_target, false) {
                    Ok(v4_sock) => {
                        let actual_port = v4_sock
                            .local_addr()
                            .map_err(|err| TransportError::Bind(err.to_string()))?
                            .port();
                        let v6_target =
                            SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), actual_port);
                        match bind_udp_socket(v6_target, true) {
                            Ok(v6_sock) => {
                                let v4_ep = wrap_server_endpoint(server_config.clone(), v4_sock)?;
                                let v6_ep = wrap_server_endpoint(server_config.clone(), v6_sock)?;
                                bound = Some((vec![v4_ep, v6_ep], v6_target));
                                break;
                            }
                            Err(err)
                                if requested_port == 0
                                    && err.kind() == std::io::ErrorKind::AddrInUse
                                    && attempt + 1 < max_attempts =>
                            {
                                last_err = Some(err);
                                continue;
                            }
                            Err(err) if is_family_unavailable(&err) => {
                                let v4_ep = wrap_server_endpoint(server_config.clone(), v4_sock)?;
                                bound = Some((
                                    vec![v4_ep],
                                    SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), actual_port),
                                ));
                                break;
                            }
                            Err(err) => {
                                return Err(TransportError::Bind(format!(
                                    "bind IPv6 {v6_target}: {err}"
                                )));
                            }
                        }
                    }
                    Err(err) if is_family_unavailable(&err) => {
                        let v6_sock =
                            bind_udp_socket(config.bind_addr, true).map_err(|v6_err| {
                                TransportError::Bind(format!(
                                    "bind IPv6 {}: {v6_err}",
                                    config.bind_addr
                                ))
                            })?;
                        let actual_port = v6_sock
                            .local_addr()
                            .map_err(|v6_err| TransportError::Bind(v6_err.to_string()))?
                            .port();
                        let v6_ep = wrap_server_endpoint(server_config.clone(), v6_sock)?;
                        bound = Some((
                            vec![v6_ep],
                            SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), actual_port),
                        ));
                        break;
                    }
                    Err(err) => {
                        return Err(TransportError::Bind(format!(
                            "bind IPv4 {v4_target}: {err}"
                        )));
                    }
                }
            }

            bound.ok_or_else(|| {
                TransportError::Bind(format!(
                    "failed to bind matching dual-stack ephemeral port: {}",
                    last_err
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "unknown error".to_string())
                ))
            })?
        } else {
            let sock = bind_udp_socket(config.bind_addr, config.bind_addr.is_ipv6())
                .map_err(|err| TransportError::Bind(err.to_string()))?;
            let actual_addr = sock
                .local_addr()
                .map_err(|err| TransportError::Bind(err.to_string()))?;
            let ep = wrap_server_endpoint(server_config, sock)?;
            (vec![ep], actual_addr)
        };

        Ok(Self {
            endpoints,
            local_addr,
            node_identity,
            trust_store,
            pairing_ticket: Arc::new(Mutex::new(None)),
            pairing_enabled,
            handler: Arc::new(UnconfiguredHandler),
        })
    }

    /// Install the application-layer `NodeRequestHandler`.
    pub fn with_handler(mut self, handler: Arc<dyn NodeRequestHandler>) -> Self {
        self.handler = handler;
        self
    }

    /// Actual local UDP address bound by the QUIC server.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Activate a one-time 6-digit pairing ticket, allowing `deskmesh-pair/1` handshakes.
    pub fn set_pairing_ticket(&self, ticket: PairingTicket) {
        let mut guard = self.pairing_ticket.lock();
        *guard = Some(ticket);
        self.pairing_enabled.store(true, Ordering::SeqCst);
    }

    /// Return the currently active pairing code and expiration timestamp, if any.
    pub fn active_pairing_ticket(&self, now_unix_secs: u64) -> Option<(PairingCode, u64)> {
        let mut guard = self.pairing_ticket.lock();
        if let Some(ticket) = guard.as_ref() {
            if ticket.is_active(now_unix_secs) {
                return Some((ticket.code.clone(), ticket.expires_at_unix_secs));
            }
            *guard = None;
            self.pairing_enabled.store(false, Ordering::SeqCst);
        }
        None
    }

    /// Disable any active pairing ticket so untrusted clients are rejected during TLS handshake.
    pub fn clear_pairing_ticket(&self) {
        let mut guard = self.pairing_ticket.lock();
        *guard = None;
        self.pairing_enabled.store(false, Ordering::SeqCst);
    }

    /// Gracefully shut down all underlying QUIC endpoints.
    pub fn close(&self) {
        for ep in &self.endpoints {
            ep.close(VarInt::from_u32(CLOSE_OK), b"shutdown");
        }
    }

    /// Accept incoming connections across all bound endpoints until cancelled or closed.
    pub async fn run(&self, cancel: CancellationToken) {
        let mut tasks = Vec::with_capacity(self.endpoints.len());
        for ep in &self.endpoints {
            let endpoint = ep.clone();
            let cancel = cancel.clone();
            let node_identity = self.node_identity.clone();
            let trust_store = self.trust_store.clone();
            let pairing_ticket = self.pairing_ticket.clone();
            let pairing_enabled = self.pairing_enabled.clone();
            let handler = self.handler.clone();
            tasks.push(tokio::spawn(async move {
                loop {
                    let incoming = tokio::select! {
                        _ = cancel.cancelled() => {
                            endpoint.close(VarInt::from_u32(CLOSE_OK), b"shutdown");
                            break;
                        }
                        next = endpoint.accept() => {
                            match next {
                                Some(inc) => inc,
                                None => break,
                            }
                        }
                    };

                    let node_identity = node_identity.clone();
                    let trust_store = trust_store.clone();
                    let pairing_ticket = pairing_ticket.clone();
                    let pairing_enabled = pairing_enabled.clone();
                    let handler = handler.clone();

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
                                let trusted = trust_store.contains(&peer_fp).unwrap_or(false);
                                if !trusted {
                                    warn!(fp = %peer_fp.short(), "rejecting untrusted peer on control ALPN");
                                    conn.close(VarInt::from_u32(CLOSE_FORBIDDEN), b"untrusted peer");
                                    return;
                                }
                                handle_control_connection(conn, handler).await;
                            }
                            other => {
                                warn!(alpn = ?other, "closing connection with unknown ALPN");
                                conn.close(VarInt::from_u32(CLOSE_FORBIDDEN), b"unknown alpn");
                            }
                        }
                    });
                }
            }));
        }
        for task in tasks {
            let _ = task.await;
        }
    }
}

async fn send_pairing_error(send: &mut quinn::SendStream, reason: String) {
    let _ = write_frame(send, &PairingFrame::Error { reason }).await;
    let _ = send.finish();
}

async fn handle_pairing_connection(
    conn: Connection,
    actual_controller_fp: deskmesh_crypto::Fingerprint,
    node_identity: PeerIdentity,
    trust_store: Arc<dyn TrustStore>,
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
        conn.close(
            VarInt::from_u32(CLOSE_PAIRING_ERROR),
            b"expected pairing stream",
        );
        return;
    }

    let init = match read_frame::<_, PairingFrame>(&mut recv).await {
        Ok(PairingFrame::Init(msg)) => msg,
        Ok(other) => {
            send_pairing_error(&mut send, format!("expected PairInit, got {other:?}")).await;
            conn.close(VarInt::from_u32(CLOSE_PAIRING_ERROR), b"unexpected frame");
            return;
        }
        Err(err) => {
            warn!(error = %err, "invalid PairInit frame");
            conn.close(VarInt::from_u32(CLOSE_PAIRING_ERROR), b"invalid PairInit");
            return;
        }
    };

    let now = unix_now_secs();
    let respond_result = {
        let mut guard = pairing_ticket.lock();
        match guard.as_mut() {
            Some(ticket) => {
                let res =
                    NodePairer::respond(ticket, &node_identity, init, &actual_controller_fp, now);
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
            send_pairing_error(&mut send, err.to_string()).await;
            let _ = send.stopped().await;
            conn.close(VarInt::from_u32(CLOSE_PAIRING_ERROR), b"pairing rejected");
            return;
        }
    };

    if write_frame(&mut send, &PairingFrame::Challenge(challenge))
        .await
        .is_err()
    {
        return;
    }

    let confirm = match read_frame::<_, PairingFrame>(&mut recv).await {
        Ok(PairingFrame::Confirm(msg)) => msg,
        _ => return,
    };

    match pairer.verify_confirm(confirm) {
        Ok((complete, trusted_peer)) => {
            if let Err(err) = trust_store.save_peer(trusted_peer.clone()) {
                warn!(error = %err, "failed to persist newly paired peer");
                send_pairing_error(&mut send, err.to_string()).await;
                let _ = send.stopped().await;
                return;
            }

            {
                let mut guard = pairing_ticket.lock();
                if let Some(ticket) = guard.as_mut() {
                    ticket.mark_used();
                }
                *guard = None;
                pairing_enabled.store(false, Ordering::SeqCst);
            }

            let _ = write_frame(&mut send, &PairingFrame::Complete(complete)).await;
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
            send_pairing_error(&mut send, err.to_string()).await;
            let _ = send.stopped().await;
            conn.close(VarInt::from_u32(CLOSE_PAIRING_ERROR), b"bad confirmation");
        }
    }
}

async fn handle_control_connection(conn: Connection, handler: Arc<dyn NodeRequestHandler>) {
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_STREAMS_PER_CONN));

    loop {
        let (mut send, mut recv) = match conn.accept_bi().await {
            Ok(streams) => streams,
            Err(_) => break,
        };

        let Ok(permit) = semaphore.clone().acquire_owned().await else {
            break;
        };
        let handler = handler.clone();
        let conn_for_stream = conn.clone();

        tokio::spawn(async move {
            let _permit = permit;
            let kind = match read_stream_kind(&mut recv).await {
                Ok(kind) => kind,
                Err(_) => return,
            };

            match kind {
                StreamKind::Control => {
                    let req: ControlRequest = match read_frame(&mut recv).await {
                        Ok(msg) => msg,
                        Err(err) => {
                            warn!(error = %err, "failed to decode control request");
                            return;
                        }
                    };

                    let response = handler.handle_control(req).await;
                    let _ = write_frame(&mut send, &response).await;
                    let _ = send.finish();
                }
                StreamKind::FileTransfer => {
                    handle_incoming_file_transfer(&mut send, &mut recv, handler.as_ref()).await;
                }
                StreamKind::Pairing => {
                    conn_for_stream.close(
                        VarInt::from_u32(CLOSE_FORBIDDEN),
                        b"unexpected pairing stream",
                    );
                }
            }
        });
    }
}

/// Active pinned-mTLS control session between a Controller and a paired Node.
#[derive(Clone)]
pub struct ControlSession {
    connection: Connection,
    session_id: u64,
    started: Instant,
    peer_fingerprint: deskmesh_crypto::Fingerprint,
}

impl ControlSession {
    pub fn peer_fingerprint(&self) -> &deskmesh_crypto::Fingerprint {
        &self.peer_fingerprint
    }

    pub fn remote_address(&self) -> SocketAddr {
        self.connection.remote_address()
    }

    /// Return `true` if the underlying QUIC connection has not closed yet.
    pub fn is_open(&self) -> bool {
        self.connection.close_reason().is_none()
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

        let mut response = read_frame(&mut recv).await?;
        if let ControlResponse::NodeInfo { link, .. } = &mut response {
            // Never trust counters supplied by a remote peer. Only the local QUIC
            // connection knows how many bytes this controller actually exchanged.
            *link = matches!(
                req,
                ControlRequest::GetNodeInfo {
                    include_metrics: true
                }
            )
            .then(|| {
                let stats = self.connection.stats();
                LinkStats {
                    session_id: self.session_id,
                    elapsed_ms: self.started.elapsed().as_millis() as u64,
                    tx_bytes: stats.udp_tx.bytes,
                    rx_bytes: stats.udp_rx.bytes,
                    rtt_us: stats.path.rtt.as_micros() as u64,
                }
            });
        }
        Ok(response)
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
        match self
            .request(&ControlRequest::GetNodeInfo {
                include_metrics: false,
            })
            .await?
        {
            ControlResponse::NodeInfo { info, .. } => Ok(info),
            other => Err(TransportError::Protocol(format!(
                "expected NodeInfo, got {other:?}"
            ))),
        }
    }

    /// Periodically send `Ping` heartbeats until cancelled or the connection drops.
    pub async fn heartbeat_loop(
        &self,
        interval: Duration,
        cancel: CancellationToken,
    ) -> Result<(), TransportError> {
        let mut ticker = tokio::time::interval(interval);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                _ = ticker.tick() => {
                    self.ping().await?;
                }
            }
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

/// Reusable QUIC client endpoint supporting both IPv4 and IPv6 targets across multiple peers.
pub struct QuicClient {
    cert: NodeCertificate,
    transport_config: Arc<quinn::TransportConfig>,
    v4_endpoint: Mutex<Option<Endpoint>>,
    v6_endpoint: Mutex<Option<Endpoint>>,
}

impl QuicClient {
    pub fn new(cert: NodeCertificate, config: &TransportConfig) -> Result<Self, TransportError> {
        Ok(Self {
            cert,
            transport_config: build_quinn_transport_config(config)?,
            v4_endpoint: Mutex::new(None),
            v6_endpoint: Mutex::new(None),
        })
    }

    pub fn with_defaults(cert: NodeCertificate) -> Result<Self, TransportError> {
        Self::new(cert, &TransportConfig::default())
    }

    fn endpoint_for(&self, addr: SocketAddr) -> Result<Endpoint, TransportError> {
        let (slot, bind_addr) = if addr.is_ipv6() {
            (&self.v6_endpoint, "[::]:0")
        } else {
            (&self.v4_endpoint, "0.0.0.0:0")
        };

        let mut guard = slot.lock();
        if let Some(ep) = guard.as_ref() {
            return Ok(ep.clone());
        }
        let parsed: SocketAddr = bind_addr.parse().expect("valid ephemeral bind addr");
        let sock = bind_udp_socket(parsed, addr.is_ipv6())
            .map_err(|err| TransportError::Bind(err.to_string()))?;
        let ep = wrap_client_endpoint(sock)?;
        *guard = Some(ep.clone());
        Ok(ep)
    }

    /// Pair with a Node over `deskmesh-pair/1` using its 6-digit SPAKE2 code.
    pub async fn pair_with_node(
        &self,
        addr: SocketAddr,
        code: &PairingCode,
        controller_identity: &PeerIdentity,
        trust_store: &dyn TrustStore,
    ) -> Result<TrustedPeer, TransportError> {
        let endpoint = self.endpoint_for(addr)?;
        let mut client_config = build_client_config(&self.cert, None, ALPN_PAIRING)?;
        client_config.transport_config(self.transport_config.clone());

        let conn = endpoint
            .connect_with(client_config, addr, "deskmesh.local")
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
        write_frame(&mut send, &PairingFrame::Init(init)).await?;

        let challenge = match read_frame::<_, PairingFrame>(&mut recv).await? {
            PairingFrame::Challenge(msg) => msg,
            PairingFrame::Error { reason } => return Err(TransportError::Pairing(reason)),
            other => {
                return Err(TransportError::Pairing(format!(
                    "expected PairChallenge, got {other:?}"
                )));
            }
        };

        let confirm = pairer
            .handle_challenge(challenge, &actual_node_fp)
            .map_err(|err| TransportError::Pairing(err.to_string()))?;
        write_frame(&mut send, &PairingFrame::Confirm(confirm)).await?;
        let _ = send.finish();

        let complete = match read_frame::<_, PairingFrame>(&mut recv).await? {
            PairingFrame::Complete(msg) => msg,
            PairingFrame::Error { reason } => return Err(TransportError::Pairing(reason)),
            other => {
                return Err(TransportError::Pairing(format!(
                    "expected PairComplete, got {other:?}"
                )));
            }
        };
        let trusted_node = pairer
            .verify_complete(complete)
            .map_err(|err| TransportError::Pairing(err.to_string()))?;

        trust_store
            .save_peer(trusted_node.clone())
            .map_err(|err| TransportError::Pairing(format!("persist peer: {err}")))?;

        conn.close(VarInt::from_u32(CLOSE_OK), b"paired");
        Ok(trusted_node)
    }

    /// Connect to an already-paired Node using strict pinned-fingerprint mTLS (`deskmesh/1`).
    pub async fn connect_trusted(
        &self,
        addr: SocketAddr,
        trust_store: Arc<dyn TrustStore>,
    ) -> Result<ControlSession, TransportError> {
        let endpoint = self.endpoint_for(addr)?;
        let mut client_config = build_client_config(&self.cert, Some(trust_store), ALPN_CONTROL)?;
        client_config.transport_config(self.transport_config.clone());

        let conn = endpoint
            .connect_with(client_config, addr, "deskmesh.local")
            .map_err(|err| TransportError::Connect(err.to_string()))?
            .await
            .map_err(|err| TransportError::Connect(err.to_string()))?;

        let peer_fingerprint = extract_peer_fingerprint(&conn)?;
        Ok(ControlSession {
            connection: conn,
            session_id: rand::random(),
            started: Instant::now(),
            peer_fingerprint,
        })
    }

    /// Connect with exponential backoff retries until connected or `max_attempts` is exhausted.
    pub async fn connect_with_reconnect(
        &self,
        addr: SocketAddr,
        trust_store: Arc<dyn TrustStore>,
        max_attempts: usize,
        initial_backoff: Duration,
    ) -> Result<ControlSession, TransportError> {
        let mut delay = initial_backoff;
        let mut last_err = None;
        for attempt in 0..max_attempts.max(1) {
            match self.connect_trusted(addr, trust_store.clone()).await {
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
        Err(last_err
            .unwrap_or_else(|| TransportError::Disconnected("no attempts made".to_string())))
    }

    /// Close all underlying client endpoints.
    pub fn close(&self) {
        if let Some(ep) = self.v4_endpoint.lock().take() {
            ep.close(VarInt::from_u32(CLOSE_OK), b"shutdown");
        }
        if let Some(ep) = self.v6_endpoint.lock().take() {
            ep.close(VarInt::from_u32(CLOSE_OK), b"shutdown");
        }
    }
}

impl Drop for QuicClient {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use socket2::SockRef;

    #[test]
    fn bind_udp_socket_enlarges_send_and_recv_buffers() {
        let v4 = bind_udp_socket("127.0.0.1:0".parse().unwrap(), false).expect("bind v4");
        let v4_ref = SockRef::from(&v4);
        assert!(v4_ref.send_buffer_size().unwrap() >= 512 * 1024);
        assert!(v4_ref.recv_buffer_size().unwrap() >= 512 * 1024);

        if let Ok(v6) = bind_udp_socket("[::1]:0".parse().unwrap(), true) {
            let v6_ref = SockRef::from(&v6);
            assert!(v6_ref.send_buffer_size().unwrap() >= 512 * 1024);
            assert!(v6_ref.recv_buffer_size().unwrap() >= 512 * 1024);
        }
    }
}
