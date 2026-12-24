use deskmesh_android::{AndroidNode, AndroidUi};
use deskmesh_crypto::{InMemoryTrustStore, NodeCertificate, PeerIdentity, TrustStore};
use deskmesh_protocol::{
    AndroidOperation, Arch, ControlRequest, ControlResponse, NodeId, NodeStatus, OsKind,
    PairingCode, PermissionLevel, UiAction,
};
use deskmesh_transport::{QuicClient, TransportConfig};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct FakeUi(AtomicUsize);
impl AndroidUi for FakeUi {
    fn dispatch(&self, _: ControlRequest) -> Result<ControlResponse, String> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(ControlResponse::Ack)
    }
}

#[tokio::test]
async fn tv_pairing_policy_and_local_session_lifetime() {
    let directory = tempfile::tempdir().unwrap();
    let ui = Arc::new(FakeUi::default());
    let start = |read_only| {
        AndroidNode::start(
            directory.path(),
            NodeId::new("tv-01"),
            "Living room".into(),
            "1920x1080".into(),
            read_only,
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                ..Default::default()
            },
            ui.clone(),
        )
        .unwrap()
    };
    let addr = |node: &AndroidNode| {
        format!("127.0.0.1:{}", node.local_status(false)["port"])
            .parse()
            .unwrap()
    };
    let tv = start(true);
    let controller = NodeId::new("test-controller");
    let cert = NodeCertificate::generate(&controller).unwrap();
    let identity = PeerIdentity {
        node_id: controller,
        display_name: "QA".into(),
        fingerprint: cert.fingerprint.clone(),
        os: OsKind::current(),
        arch: Arch::current(),
    };
    let store = Arc::new(InMemoryTrustStore::new());
    let client = QuicClient::with_defaults(cert).unwrap();
    assert!(tv.local_status(false)["code"].is_null());
    let code = PairingCode::new(tv.local_status(true)["code"].as_str().unwrap()).unwrap();
    let peer = client
        .pair_with_node(addr(&tv), &code, &identity, store.as_ref())
        .await
        .unwrap();
    assert_eq!(peer.os, OsKind::Android);
    assert!(store.contains(&peer.fingerprint).unwrap());
    assert!(tv.local_status(false)["code"].is_null());
    let session = client
        .connect_trusted(addr(&tv), store.clone())
        .await
        .unwrap();
    assert_eq!(
        session.get_node_info().await.unwrap().permission,
        PermissionLevel::ReadOnly
    );
    let action = ControlRequest::UiAction {
        action: UiAction::Hotkey {
            keys: vec!["right".into()],
        },
    };
    let restart = ControlRequest::Android {
        operation: AndroidOperation::RestartApp {
            package: "org.jellyfin.androidtv".into(),
        },
    };
    for request in [&action, &restart] {
        assert!(matches!(session.request(request).await.unwrap(),
            ControlResponse::Error { code, .. } if code == "read_only"));
    }
    let status = ControlRequest::Android {
        operation: AndroidOperation::Status,
    };
    assert_eq!(
        session.request(&status).await.unwrap(),
        ControlResponse::Ack
    );
    assert_eq!(ui.0.load(Ordering::Relaxed), 1);
    drop(tv);

    // Reopening the same app-private directory keeps trust, never a pairing code.
    let tv = start(false);
    assert_eq!(tv.local_status(false)["controllers"], 1);
    assert!(tv.local_status(false)["code"].is_null());
    let session = client.connect_trusted(addr(&tv), store).await.unwrap();
    let info = session.get_node_info().await.unwrap();
    assert_eq!(info.os, OsKind::Android);
    assert_eq!(info.permission, PermissionLevel::TestMode);
    assert_eq!(info.gui_available, Some(true));
    assert_eq!(info.elevated, Some(false));
    assert!(info.shell.is_none());
    assert_eq!(
        session.request(&action).await.unwrap(),
        ControlResponse::Ack
    );
    let exec = ControlRequest::ExecCommand {
        command: "blocked".into(),
        cwd: None,
        timeout_secs: None,
        env: Default::default(),
        shell: None,
    };
    for request in [exec, ControlRequest::ProcessList] {
        assert!(matches!(session.request(&request).await.unwrap(),
            ControlResponse::Error { code, .. } if code == "unsupported"));
    }
    let local = directory.path().join("source");
    std::fs::write(&local, b"not transferred").unwrap();
    let remote = directory.path().join("destination");
    assert!(
        !session
            .push_file(&local, remote.to_str().unwrap(), true)
            .await
            .unwrap()
            .ok
    );
    assert!(!remote.exists());
    assert!(
        !session
            .pull_file(local.to_str().unwrap(), &remote, true)
            .await
            .unwrap()
            .ok
    );
    assert!(!remote.exists());
    session
        .request(&ControlRequest::TriggerKillSwitch)
        .await
        .unwrap();
    assert_eq!(
        session.get_node_info().await.unwrap().status,
        NodeStatus::Paused
    );
    assert!(matches!(session.request(&status).await.unwrap(),
        ControlResponse::Error { code, .. } if code == "paused"));
    session
        .request(&ControlRequest::ResetKillSwitch)
        .await
        .unwrap();
    assert_eq!(
        session.request(&action).await.unwrap(),
        ControlResponse::Ack
    );
    assert_eq!(ui.0.load(Ordering::Relaxed), 3);
}

#[cfg(not(target_os = "android"))]
#[tokio::test]
async fn controller_reports_the_tv_policy_and_blocks_files_before_opening_them() {
    use deskmesh_controller::{ControllerConfig, ControllerService};
    use deskmesh_protocol::{IpcRequest, IpcResponse};

    let dir = tempfile::tempdir().unwrap();
    let controller = ControllerService::start(ControllerConfig {
        enable_mdns: false,
        data_dir: dir.path().join("controller"),
        ..Default::default()
    })
    .unwrap();
    let tv = AndroidNode::start(
        &dir.path().join("tv"),
        NodeId::new("android-test"),
        "Android".into(),
        "1920x1080".into(),
        true,
        TransportConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        },
        Arc::new(FakeUi::default()),
    )
    .unwrap();
    let ticket = tv.local_status(true);
    let node = controller
        .pair_node(
            &format!("127.0.0.1:{}", ticket["port"]),
            ticket["code"].as_str().unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(node.resolution.as_deref(), Some("1920x1080"));
    assert_eq!(node.permission, PermissionLevel::ReadOnly);
    assert_eq!(node.os, OsKind::Android);
    assert_eq!(node.gui_available, Some(true));
    assert_eq!(node.elevated, Some(false));
    assert!(node.shell.is_none());

    let push = IpcRequest::PushFile {
        node: node.name.clone(),
        local_path: "missing".to_owned(),
        remote_path: "blocked".to_owned(),
        overwrite: false,
    };
    let result = controller.handle_ipc(push.clone()).await;
    assert!(matches!(result, IpcResponse::Error { code, .. } if code == "unsupported"));
    controller
        .handle_ipc(IpcRequest::SetEmergencyStop { active: true })
        .await;
    let status = IpcRequest::ForwardControl {
        node: node.name.clone(),
        request: ControlRequest::Android {
            operation: AndroidOperation::Status,
        },
    };
    for request in [push, status.clone()] {
        let result = controller.handle_ipc(request).await;
        assert!(matches!(result, IpcResponse::Error { code, .. } if code == "emergency_stop"));
    }
    controller
        .handle_ipc(IpcRequest::SetEmergencyStop { active: false })
        .await;
    assert!(matches!(
        controller.handle_ipc(status).await,
        IpcResponse::Control {
            response: ControlResponse::Ack
        }
    ));
}
