use async_trait::async_trait;
use deskmesh_crypto::{
    InMemoryTrustStore, NodeCertificate, PairingTicket, PeerIdentity, generate_pairing_code,
    unix_now_secs,
};
use deskmesh_protocol::{
    Arch, ControlRequest, ControlResponse, NodeId, OsKind, PermissionLevel, TransferDirection,
};
use deskmesh_transport::{
    NodeRequestHandler, QuicClient, QuicNodeServer, TransportConfig, hash_file,
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

struct PolicyTestHandler {
    permission: PermissionLevel,
}

#[async_trait]
impl NodeRequestHandler for PolicyTestHandler {
    async fn handle_control(&self, req: ControlRequest) -> ControlResponse {
        match req {
            ControlRequest::Ping => ControlResponse::Pong,
            _ => ControlResponse::Ack,
        }
    }

    async fn authorize_file_transfer(
        &self,
        direction: TransferDirection,
        _remote_path: &str,
    ) -> Result<(), String> {
        if direction == TransferDirection::Push && self.permission == PermissionLevel::ReadOnly {
            return Err("permission denied: ReadOnly node cannot accept push_file".to_string());
        }
        Ok(())
    }
}

async fn setup_paired_session(
    permission: PermissionLevel,
) -> (
    tempfile::TempDir,
    QuicClient,
    deskmesh_transport::ControlSession,
    CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let node_cert = NodeCertificate::generate(&NodeId::new("node-tx")).expect("node cert");
    let ctrl_cert = NodeCertificate::generate(&NodeId::new("ctrl-tx")).expect("ctrl cert");
    let node_identity = PeerIdentity {
        node_id: NodeId::new("node-tx"),
        display_name: "tx-node".to_string(),
        fingerprint: node_cert.fingerprint.clone(),
        os: OsKind::Linux,
        arch: Arch::X86_64,
    };

    let store = Arc::new(InMemoryTrustStore::new());
    let cfg = TransportConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        ..TransportConfig::default()
    };
    let server = Arc::new(
        QuicNodeServer::bind(&cfg, &node_cert, node_identity, store)
            .expect("bind")
            .with_handler(Arc::new(PolicyTestHandler { permission })),
    );
    let code = generate_pairing_code();
    server.set_pairing_ticket(PairingTicket::new(code.clone(), unix_now_secs()));
    let cancel = CancellationToken::new();
    let srv_cancel = cancel.clone();
    let srv = server.clone();
    let task = tokio::spawn(async move { srv.run(srv_cancel).await });

    let client = QuicClient::with_defaults(ctrl_cert.clone()).expect("client");
    let ctrl_store = Arc::new(InMemoryTrustStore::new());
    let identity = PeerIdentity {
        node_id: NodeId::new("ctrl-tx"),
        display_name: "ctrl".to_string(),
        fingerprint: ctrl_cert.fingerprint.clone(),
        os: OsKind::MacOs,
        arch: Arch::Arm64,
    };
    client
        .pair_with_node(server.local_addr(), &code, &identity, ctrl_store.as_ref())
        .await
        .expect("pair");

    let session = client
        .connect_trusted(server.local_addr(), ctrl_store)
        .await
        .expect("connect");

    (dir, client, session, cancel, task)
}

#[tokio::test]
async fn push_and_pull_2mib_binary_with_sha256_verification() {
    let (dir, client, session, cancel, task) =
        setup_paired_session(PermissionLevel::TestMode).await;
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

    // Pulling a missing file must return a structured error Ack instead of EOF.
    let missing_ack = session
        .pull_file(
            dir.path().join("missing.bin").to_str().unwrap(),
            &dir.path().join("out.bin"),
            true,
        )
        .await
        .expect("pull missing returns ack");
    assert!(!missing_ack.ok);
    assert!(missing_ack.error.is_some());

    session.close();
    client.close();
    cancel.cancel();
    let _ = task.await;
}

#[tokio::test]
async fn readonly_node_rejects_push_file() {
    let (dir, client, session, cancel, task) =
        setup_paired_session(PermissionLevel::ReadOnly).await;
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
    client.close();
    cancel.cancel();
    let _ = task.await;
}
