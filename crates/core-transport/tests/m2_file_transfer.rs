use deskmesh_crypto::{
    InMemoryTrustStore, NodeCertificate, PairingTicket, PeerIdentity, TrustStore,
    generate_pairing_code, unix_now_secs,
};
use deskmesh_protocol::{Arch, NodeId, NodeInfo, NodeStatus, OsKind, PermissionLevel};
use deskmesh_transport::{QuicControllerClient, QuicNodeServer, hash_file};
use std::sync::Arc;
use tokio::sync::RwLock;

async fn setup_paired_session(permission: PermissionLevel) -> (
    tempfile::TempDir,
    Arc<QuicNodeServer>,
    deskmesh_transport::ControlSession,
    tokio::task::JoinHandle<()>,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let node_cert = NodeCertificate::generate(&NodeId::new("node-tx")).expect("node cert");
    let ctrl_cert = NodeCertificate::generate(&NodeId::new("ctrl-tx")).expect("ctrl cert");
    let info = NodeInfo {
        id: NodeId::new("node-tx"),
        name: "tx-node".to_string(),
        os: OsKind::Linux,
        arch: Arch::X86_64,
        status: NodeStatus::Online,
        permission,
        resolution: None,
        address: None,
    };

    let verifier = InMemoryTrustStore::new();
    let writer: Arc<RwLock<Box<dyn TrustStore>>> =
        Arc::new(RwLock::new(Box::new(verifier.clone())));
    let server = Arc::new(
        QuicNodeServer::bind(
            "127.0.0.1:0".parse().unwrap(),
            &node_cert,
            info,
            writer,
            Arc::new(verifier),
        )
        .expect("bind"),
    );
    let code = generate_pairing_code();
    server.set_pairing_ticket(PairingTicket::new(code.clone(), unix_now_secs()));
    let task = {
        let srv = server.clone();
        tokio::spawn(async move { srv.run().await })
    };

    let mut ctrl_store = InMemoryTrustStore::new();
    let identity = PeerIdentity {
        node_id: NodeId::new("ctrl-tx"),
        display_name: "ctrl".to_string(),
        fingerprint: ctrl_cert.fingerprint.clone(),
        os: OsKind::MacOs,
        arch: Arch::Arm64,
    };
    QuicControllerClient::pair_with_node(
        server.local_addr(),
        &code,
        &ctrl_cert,
        &identity,
        &mut ctrl_store,
    )
    .await
    .expect("pair");

    let session = QuicControllerClient::connect_trusted(
        server.local_addr(),
        &ctrl_cert,
        Arc::new(ctrl_store),
    )
    .await
    .expect("connect");

    (dir, server, session, task)
}

#[tokio::test]
async fn push_and_pull_2mib_binary_with_sha256_verification() {
    let (dir, server, session, task) = setup_paired_session(PermissionLevel::TestMode).await;
    let src = dir.path().join("installer.bin");
    let dst_remote = dir.path().join("remote").join("installer.bin");
    let pulled = dir.path().join("pulled.bin");

    let payload: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| (i % 251) as u8).collect();
    std::fs::write(&src, &payload).expect("write src");
    let (expected_len, expected_sha) = hash_file(&src).await.expect("hash src");

    let push_ack = session
        .push_file(&src, dst_remote.to_str().unwrap(), true)
        .await
        .expect("push");
    assert!(push_ack.ok, "push failed: {:?}", push_ack.error);
    assert_eq!(push_ack.bytes_transferred, expected_len);
    assert_eq!(push_ack.sha256_hex, expected_sha);

    // Overwrite=false must fail cleanly when destination already exists.
    let no_overwrite = session
        .push_file(&src, dst_remote.to_str().unwrap(), false)
        .await
        .expect("push no overwrite");
    assert!(!no_overwrite.ok);

    let pull_ack = session
        .pull_file(dst_remote.to_str().unwrap(), &pulled, true)
        .await
        .expect("pull");
    assert!(pull_ack.ok, "pull failed: {:?}", pull_ack.error);
    assert_eq!(pull_ack.sha256_hex, expected_sha);
    assert_eq!(std::fs::read(&pulled).expect("read pulled"), payload);

    session.close();
    server.close();
    let _ = task.await;
}

#[tokio::test]
async fn readonly_node_rejects_push_file() {
    let (dir, server, session, task) = setup_paired_session(PermissionLevel::ReadOnly).await;
    let src = dir.path().join("app.bin");
    let dst = dir.path().join("blocked.bin");
    std::fs::write(&src, b"installer-bytes").expect("write");

    let ack = session
        .push_file(&src, dst.to_str().unwrap(), true)
        .await
        .expect("push call");
    assert!(!ack.ok);
    assert!(ack.error.unwrap_or_default().contains("ReadOnly"));
    assert!(!dst.exists());

    session.close();
    server.close();
    let _ = task.await;
}
