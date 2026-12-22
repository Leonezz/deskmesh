use deskmesh_crypto::{
    InMemoryTrustStore, NodeCertificate, PairingTicket, PeerIdentity, TrustStore,
    generate_pairing_code, unix_now_secs,
};
use deskmesh_protocol::{Arch, NodeId, NodeInfo, NodeStatus, OsKind, PairingCode, PermissionLevel};
use deskmesh_transport::{QuicControllerClient, QuicNodeServer};
use std::sync::Arc;
use tokio::sync::RwLock;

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
    }
}

fn spawn_node_server(
    node_cert: &NodeCertificate,
    node_info: NodeInfo,
) -> (Arc<QuicNodeServer>, InMemoryTrustStore, tokio::task::JoinHandle<()>) {
    let verifier_store = InMemoryTrustStore::new();
    let writer_store: Arc<RwLock<Box<dyn TrustStore>>> =
        Arc::new(RwLock::new(Box::new(verifier_store.clone())));

    let server = Arc::new(
        QuicNodeServer::bind(
            "127.0.0.1:0".parse().expect("valid loopback addr"),
            node_cert,
            node_info,
            writer_store,
            Arc::new(verifier_store.clone()),
        )
        .expect("bind QUIC node server"),
    );

    let server_task = {
        let srv = server.clone();
        tokio::spawn(async move {
            srv.run().await;
        })
    };

    (server, verifier_store, server_task)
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

    let (server, node_store, task) = spawn_node_server(&node_cert, node_info.clone());
    let code = generate_pairing_code();
    server.set_pairing_ticket(PairingTicket::new(code.clone(), unix_now_secs()));

    let mut ctrl_store = InMemoryTrustStore::new();
    let paired_node = QuicControllerClient::pair_with_node(
        server.local_addr(),
        &code,
        &ctrl_cert,
        &ctrl_identity,
        &mut ctrl_store,
    )
    .await
    .expect("SPAKE2 pairing should succeed");

    assert_eq!(paired_node.fingerprint, node_cert.fingerprint);
    assert!(ctrl_store.contains(&node_cert.fingerprint).expect("ctrl store"));
    assert!(node_store.contains(&ctrl_cert.fingerprint).expect("node store"));

    let session = QuicControllerClient::connect_trusted(
        server.local_addr(),
        &ctrl_cert,
        Arc::new(ctrl_store),
    )
    .await
    .expect("pinned mTLS connect should succeed");

    session.ping().await.expect("ping -> pong");
    let info = session.get_node_info().await.expect("get_node_info");
    assert_eq!(info, node_info);

    session.close();
    server.close();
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

    let (server, node_store, task) = spawn_node_server(&node_cert, node_info);
    server.set_pairing_ticket(PairingTicket::new(
        PairingCode::new("111222").expect("valid"),
        unix_now_secs(),
    ));

    let mut ctrl_store = InMemoryTrustStore::new();
    let wrong_code = PairingCode::new("999888").expect("valid");
    let res = QuicControllerClient::pair_with_node(
        server.local_addr(),
        &wrong_code,
        &ctrl_cert,
        &ctrl_identity,
        &mut ctrl_store,
    )
    .await;

    assert!(res.is_err(), "pairing with wrong code must fail");
    assert!(!ctrl_store.contains(&node_cert.fingerprint).expect("ctrl store"));
    assert!(!node_store.contains(&ctrl_cert.fingerprint).expect("node store"));

    let mtls_res = QuicControllerClient::connect_trusted(
        server.local_addr(),
        &ctrl_cert,
        Arc::new(ctrl_store),
    )
    .await;
    assert!(mtls_res.is_err(), "unpaired controller must not connect over mTLS");

    server.close();
    let _ = task.await;
}

#[tokio::test]
async fn untrusted_peer_rejected_when_no_pairing_ticket() {
    let node_cert = NodeCertificate::generate(&NodeId::new("win-02")).expect("node cert");
    let ctrl_cert = NodeCertificate::generate(&NodeId::new("rogue-01")).expect("rogue cert");
    let node_info = sample_node_info("win-02", "win-prod");

    let (server, _node_store, task) = spawn_node_server(&node_cert, node_info);
    // Intentionally NO active pairing ticket.

    let ctrl_store = InMemoryTrustStore::new();
    let res = QuicControllerClient::connect_trusted(
        server.local_addr(),
        &ctrl_cert,
        Arc::new(ctrl_store),
    )
    .await;
    assert!(res.is_err(), "untrusted peer must fail TLS handshake");

    server.close();
    let _ = task.await;
}
