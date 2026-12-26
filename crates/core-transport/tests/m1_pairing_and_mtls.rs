use async_trait::async_trait;
use deskmesh_crypto::{
    InMemoryTrustStore, NodeCertificate, PairingTicket, PeerIdentity, TrustStore,
    generate_pairing_code, unix_now_secs,
};
use deskmesh_protocol::{
    Arch, ControlRequest, ControlResponse, LinkStats, NodeId, NodeInfo, NodeStatus, OsKind,
    PairingCode, PermissionLevel,
};
use deskmesh_transport::{NodeRequestHandler, QuicClient, QuicNodeServer, TransportConfig};
use std::sync::Arc;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct TestHandler {
    info: NodeInfo,
    gate: Option<(Arc<Notify>, Arc<Notify>)>,
}

#[async_trait]
impl NodeRequestHandler for TestHandler {
    async fn handle_control(&self, req: ControlRequest) -> ControlResponse {
        match req {
            ControlRequest::Ping => ControlResponse::Pong,
            ControlRequest::GetNodeInfo { .. } => ControlResponse::NodeInfo {
                info: self.info.clone(),
                load: None,
                // Simulate an older node with no load data and untrusted counters.
                link: Some(LinkStats {
                    session_id: 17,
                    elapsed_ms: u64::MAX,
                    tx_bytes: 0,
                    rx_bytes: 0,
                    rtt_us: u64::MAX,
                }),
            },
            ControlRequest::TriggerKillSwitch => ControlResponse::Ack,
            ControlRequest::ExecCommand { .. } => {
                if let Some((entered, release)) = &self.gate {
                    entered.notify_one();
                    release.notified().await;
                }
                ControlResponse::CommandResult {
                    exit_code: 0,
                    stdout: "ok".to_string(),
                    stderr: String::new(),
                    truncated: false,
                }
            }
            _ => ControlResponse::Error {
                code: "unsupported".to_string(),
                message: "unsupported in test".to_string(),
            },
        }
    }
}

fn sample_node_info(id: &str, name: &str) -> NodeInfo {
    NodeInfo {
        id: NodeId::new(id),
        name: name.to_string(),
        os: OsKind::Linux,
        arch: Arch::X86_64,
        status: NodeStatus::Online,
        permission: PermissionLevel::TestMode,
        resolution: Some("1920x1080".to_string()),
        address: None,
        elevated: None,
        gui_available: None,
        shell: None,
    }
}

fn node_identity_from(info: &NodeInfo, cert: &NodeCertificate) -> PeerIdentity {
    PeerIdentity {
        node_id: info.id.clone(),
        display_name: info.name.clone(),
        fingerprint: cert.fingerprint.clone(),
        os: info.os,
        arch: info.arch,
    }
}

fn spawn_node_server(
    node_cert: &NodeCertificate,
    node_info: NodeInfo,
    gate: Option<(Arc<Notify>, Arc<Notify>)>,
) -> (
    Arc<QuicNodeServer>,
    Arc<InMemoryTrustStore>,
    CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    let store = Arc::new(InMemoryTrustStore::new());
    let cfg = TransportConfig {
        bind_addr: "127.0.0.1:0".parse().expect("valid loopback addr"),
        ..TransportConfig::default()
    };
    let handler = Arc::new(TestHandler {
        info: node_info.clone(),
        gate,
    });
    let server = Arc::new(
        QuicNodeServer::bind(
            &cfg,
            node_cert,
            node_identity_from(&node_info, node_cert),
            store.clone(),
        )
        .expect("bind QUIC node server")
        .with_handler(handler),
    );
    let cancel = CancellationToken::new();
    let srv_cancel = cancel.clone();
    let srv = server.clone();
    let task = tokio::spawn(async move {
        srv.run(srv_cancel).await;
    });

    (server, store, cancel, task)
}

#[tokio::test]
async fn pairing_then_pinned_mtls_ping_and_node_info() {
    let node_cert = NodeCertificate::generate(&NodeId::new("linux-01")).expect("node cert");
    let ctrl_cert = NodeCertificate::generate(&NodeId::new("mac-01")).expect("ctrl cert");
    let node_info = sample_node_info("linux-01", "linux-test");
    let ctrl_identity = PeerIdentity {
        node_id: NodeId::new("mac-01"),
        display_name: "mac-dev".to_string(),
        fingerprint: ctrl_cert.fingerprint.clone(),
        os: OsKind::MacOs,
        arch: Arch::Arm64,
    };

    let (server, node_store, cancel, task) = spawn_node_server(&node_cert, node_info.clone(), None);
    let code = generate_pairing_code();
    server.set_pairing_ticket(PairingTicket::new(code.clone(), unix_now_secs()));

    let client = QuicClient::with_defaults(ctrl_cert).expect("quic client");
    let ctrl_store = Arc::new(InMemoryTrustStore::new());
    let paired_node = client
        .pair_with_node(
            server.local_addr(),
            &code,
            &ctrl_identity,
            ctrl_store.as_ref(),
        )
        .await
        .expect("SPAKE2 pairing should succeed");

    assert_eq!(paired_node.fingerprint, node_cert.fingerprint);
    assert!(
        ctrl_store
            .contains(&node_cert.fingerprint)
            .expect("ctrl store")
    );
    assert!(
        node_store
            .contains(&ctrl_identity.fingerprint)
            .expect("node store")
    );

    let session = client
        .connect_trusted(server.local_addr(), ctrl_store)
        .await
        .expect("pinned mTLS connect should succeed");

    assert!(session.is_open());
    session.ping().await.expect("ping -> pong");
    let info = session.get_node_info().await.expect("get_node_info");
    assert_eq!(info, node_info);
    for include_metrics in [false, true] {
        let ControlResponse::NodeInfo {
            link, load: None, ..
        } = session
            .request(&ControlRequest::GetNodeInfo { include_metrics })
            .await
            .expect("read connection stats")
        else {
            panic!("expected metadata")
        };
        if include_metrics {
            let link = link.expect("controller-provided counters");
            assert!(link.rx_bytes > 0 && link.tx_bytes > 0);
            assert!(link.elapsed_ms < u64::MAX);
            assert!(link.rtt_us < u64::MAX);
        } else {
            assert!(link.is_none());
        }
    }

    session.close();
    cancel.cancel();
    let _ = task.await;
}

#[tokio::test]
async fn concurrent_streams_do_not_head_of_line_block_kill_switch() {
    let node_cert = NodeCertificate::generate(&NodeId::new("linux-02")).expect("node cert");
    let ctrl_cert = NodeCertificate::generate(&NodeId::new("mac-02")).expect("ctrl cert");
    let node_info = sample_node_info("linux-02", "linux-concurrent");
    let ctrl_identity = PeerIdentity {
        node_id: NodeId::new("mac-02"),
        display_name: "mac-dev".to_string(),
        fingerprint: ctrl_cert.fingerprint.clone(),
        os: OsKind::MacOs,
        arch: Arch::Arm64,
    };

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (server, _, cancel, task) = spawn_node_server(
        &node_cert,
        node_info,
        Some((entered.clone(), release.clone())),
    );
    let code = generate_pairing_code();
    server.set_pairing_ticket(PairingTicket::new(code.clone(), unix_now_secs()));

    let client = QuicClient::with_defaults(ctrl_cert).expect("quic client");
    let ctrl_store = Arc::new(InMemoryTrustStore::new());
    client
        .pair_with_node(
            server.local_addr(),
            &code,
            &ctrl_identity,
            ctrl_store.as_ref(),
        )
        .await
        .expect("pair");
    let session = client
        .connect_trusted(server.local_addr(), ctrl_store)
        .await
        .expect("connect");

    let exec_session = session.clone();
    let exec_task = tokio::spawn(async move {
        exec_session
            .request(&ControlRequest::ExecCommand {
                command: "sleep 10".to_string(),
                cwd: None,
                timeout_secs: None,
                env: Default::default(),
                shell: None,
            })
            .await
    });

    entered.notified().await;

    // While ExecCommand is blocked on the same QUIC connection, Ping & TriggerKillSwitch must finish.
    let ping_res = tokio::time::timeout(std::time::Duration::from_secs(2), session.ping()).await;
    assert!(ping_res.is_ok(), "ping must not be blocked by slow stream");

    let ks_res = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        session.request(&ControlRequest::TriggerKillSwitch),
    )
    .await;
    assert!(matches!(ks_res, Ok(Ok(ControlResponse::Ack))));

    release.notify_one();
    assert!(matches!(
        exec_task.await.expect("join"),
        Ok(ControlResponse::CommandResult { exit_code: 0, .. })
    ));

    session.close();
    cancel.cancel();
    let _ = task.await;
}

#[tokio::test]
async fn wrong_pairing_code_fails_and_blocks_mtls() {
    let node_cert = NodeCertificate::generate(&NodeId::new("win-01")).expect("node cert");
    let ctrl_cert = NodeCertificate::generate(&NodeId::new("mac-01")).expect("ctrl cert");
    let node_info = sample_node_info("win-01", "win-test");
    let ctrl_identity = PeerIdentity {
        node_id: NodeId::new("mac-01"),
        display_name: "mac-dev".to_string(),
        fingerprint: ctrl_cert.fingerprint.clone(),
        os: OsKind::MacOs,
        arch: Arch::Arm64,
    };

    let (server, node_store, cancel, task) = spawn_node_server(&node_cert, node_info, None);
    server.set_pairing_ticket(PairingTicket::new(
        PairingCode::new("111222").expect("valid"),
        unix_now_secs(),
    ));

    let client = QuicClient::with_defaults(ctrl_cert).expect("quic client");
    let ctrl_store = Arc::new(InMemoryTrustStore::new());
    let wrong_code = PairingCode::new("999888").expect("valid");
    let res = client
        .pair_with_node(
            server.local_addr(),
            &wrong_code,
            &ctrl_identity,
            ctrl_store.as_ref(),
        )
        .await;

    assert!(res.is_err(), "pairing with wrong code must fail");
    assert!(
        !ctrl_store
            .contains(&node_cert.fingerprint)
            .expect("ctrl store")
    );
    assert!(
        !node_store
            .contains(&ctrl_identity.fingerprint)
            .expect("node store")
    );

    let mtls_res = client
        .connect_trusted(server.local_addr(), ctrl_store)
        .await;
    assert!(
        mtls_res.is_err(),
        "unpaired controller must not connect over mTLS"
    );

    cancel.cancel();
    let _ = task.await;
}

#[tokio::test]
async fn untrusted_peer_rejected_when_no_pairing_ticket() {
    let node_cert = NodeCertificate::generate(&NodeId::new("win-02")).expect("node cert");
    let ctrl_cert = NodeCertificate::generate(&NodeId::new("rogue-01")).expect("rogue cert");
    let node_info = sample_node_info("win-02", "win-prod");

    let (server, _node_store, cancel, task) = spawn_node_server(&node_cert, node_info, None);

    let client = QuicClient::with_defaults(ctrl_cert).expect("quic client");
    let ctrl_store = Arc::new(InMemoryTrustStore::new());
    let res = client
        .connect_trusted(server.local_addr(), ctrl_store)
        .await;
    assert!(res.is_err(), "untrusted peer must fail TLS handshake");

    cancel.cancel();
    let _ = task.await;
}

#[tokio::test]
async fn dual_stack_server_accepts_ipv4_and_ipv6_on_same_port() {
    let node_cert = NodeCertificate::generate(&NodeId::new("dual-01")).expect("node cert");
    let ctrl_cert = NodeCertificate::generate(&NodeId::new("ctrl-dual")).expect("ctrl cert");
    let node_info = sample_node_info("dual-01", "dual-node");
    let ctrl_identity = PeerIdentity {
        node_id: NodeId::new("ctrl-dual"),
        display_name: "ctrl-dual".to_string(),
        fingerprint: ctrl_cert.fingerprint.clone(),
        os: OsKind::current(),
        arch: Arch::current(),
    };

    let store = Arc::new(InMemoryTrustStore::new());
    let cfg = TransportConfig {
        bind_addr: "[::]:0".parse().expect("valid dual-stack bind addr"),
        ..TransportConfig::default()
    };
    let server = Arc::new(
        QuicNodeServer::bind(
            &cfg,
            &node_cert,
            node_identity_from(&node_info, &node_cert),
            store,
        )
        .expect("bind dual-stack server")
        .with_handler(Arc::new(TestHandler {
            info: node_info.clone(),
            gate: None,
        })),
    );
    let port = server.local_addr().port();
    let cancel = CancellationToken::new();
    let srv_cancel = cancel.clone();
    let srv = server.clone();
    let task = tokio::spawn(async move {
        srv.run(srv_cancel).await;
    });

    let code = generate_pairing_code();
    server.set_pairing_ticket(PairingTicket::new(code.clone(), unix_now_secs()));
    let client = QuicClient::with_defaults(ctrl_cert).expect("client");
    let ctrl_store = Arc::new(InMemoryTrustStore::new());

    let v4_addr: std::net::SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    client
        .pair_with_node(v4_addr, &code, &ctrl_identity, ctrl_store.as_ref())
        .await
        .expect("pair over IPv4");
    let v4_session = client
        .connect_trusted(v4_addr, ctrl_store.clone())
        .await
        .expect("connect over IPv4");
    v4_session.ping().await.expect("IPv4 ping");

    let v6_addr: std::net::SocketAddr = format!("[::1]:{port}").parse().unwrap();
    if std::net::UdpSocket::bind("[::1]:0").is_ok() {
        let v6_session = client
            .connect_trusted(v6_addr, ctrl_store)
            .await
            .expect("connect over IPv6 loopback on dual-stack server");
        v6_session.ping().await.expect("IPv6 loopback ping");
    }

    cancel.cancel();
    let _ = task.await;
}
