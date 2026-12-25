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
    let staging = directory.path().join("staging");
    let start = |read_only| {
        AndroidNode::start(
            directory.path(),
            &staging,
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
    let install = ControlRequest::Android {
        operation: AndroidOperation::InstallApk {
            path: "build.apk".into(),
        },
    };
    let exec = ControlRequest::ExecCommand {
        command: "getprop ro.build.version.release".into(),
        cwd: None,
        timeout_secs: None,
        env: Default::default(),
        shell: None,
    };
    for request in [&action, &restart, &install, &exec] {
        assert!(matches!(session.request(request).await.unwrap(),
            ControlResponse::Error { code, .. } if code == "read_only"));
    }
    let status = ControlRequest::Android {
        operation: AndroidOperation::Status,
    };
    let list_apps = ControlRequest::Android {
        operation: AndroidOperation::ListApps {
            include_system: false,
        },
    };
    assert_eq!(
        session.request(&status).await.unwrap(),
        ControlResponse::Ack
    );
    assert_eq!(
        session.request(&list_apps).await.unwrap(),
        ControlResponse::Ack
    );
    let local_ro = directory.path().join("ro-source.apk");
    std::fs::write(&local_ro, b"apk bytes").unwrap();
    let ro_ack = session.push_file(&local_ro, "ro.apk", true).await.unwrap();
    assert!(!ro_ack.ok);
    assert!(!staging.join("ro.apk").exists());
    assert_eq!(ui.0.load(Ordering::Relaxed), 2);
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
    assert_eq!(info.shell.as_deref(), Some("sh"));
    assert_eq!(
        session.request(&action).await.unwrap(),
        ControlResponse::Ack
    );
    assert_eq!(session.request(&exec).await.unwrap(), ControlResponse::Ack);
    assert!(
        matches!(session.request(&ControlRequest::ProcessList).await.unwrap(),
        ControlResponse::Error { code, .. } if code == "unsupported")
    );
    let local = directory.path().join("source.apk");
    std::fs::write(&local, b"sample apk payload").unwrap();
    let pushed = session.push_file(&local, "build.apk", true).await.unwrap();
    assert!(pushed.ok, "push_file failed: {:?}", pushed.error);
    assert_eq!(
        std::fs::read(staging.join("build.apk")).unwrap(),
        b"sample apk payload"
    );
    let pulled_dest = directory.path().join("pulled.apk");
    let pulled = session
        .pull_file("build.apk", &pulled_dest, true)
        .await
        .unwrap();
    assert!(pulled.ok, "pull_file failed: {:?}", pulled.error);
    assert_eq!(std::fs::read(&pulled_dest).unwrap(), b"sample apk payload");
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
    assert_eq!(ui.0.load(Ordering::Relaxed), 5);
}

#[cfg(not(target_os = "android"))]
async fn paired_tv(
    dir: &std::path::Path,
    read_only: bool,
    ui: Arc<dyn AndroidUi>,
) -> (
    deskmesh_controller::ControllerService,
    AndroidNode,
    deskmesh_protocol::NodeInfo,
) {
    use deskmesh_controller::{ControllerConfig, ControllerService};

    let controller = ControllerService::start(ControllerConfig {
        enable_mdns: false,
        data_dir: dir.join("controller"),
        ..Default::default()
    })
    .unwrap();
    let tv = AndroidNode::start(
        &dir.join("tv"),
        &dir.join("tv-staging"),
        NodeId::new("android-test"),
        "Android".into(),
        "1920x1080".into(),
        read_only,
        TransportConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        },
        ui,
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
    (controller, tv, node)
}

#[cfg(not(target_os = "android"))]
#[tokio::test]
async fn controller_reports_android_policy_and_transfers_files() {
    use deskmesh_protocol::{IpcRequest, IpcResponse};

    let dir = tempfile::tempdir().unwrap();
    let (controller, _tv, node) = paired_tv(dir.path(), true, Arc::new(FakeUi::default())).await;
    assert_eq!(node.resolution.as_deref(), Some("1920x1080"));
    assert_eq!(node.permission, PermissionLevel::ReadOnly);
    assert_eq!(node.os, OsKind::Android);
    assert_eq!(node.gui_available, Some(true));
    assert_eq!(node.elevated, Some(false));
    assert_eq!(node.shell.as_deref(), Some("sh"));

    let push = IpcRequest::PushFile {
        node: node.name.clone(),
        local_path: "missing".to_owned(),
        remote_path: "blocked".to_owned(),
        overwrite: false,
    };
    let result = controller.handle_ipc(push.clone()).await;
    assert!(matches!(result, IpcResponse::Error { code, .. } if code == "push_failed"));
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

    let rw_dir = tempfile::tempdir().unwrap();
    let (rw_controller, _rw_tv, rw_node) =
        paired_tv(rw_dir.path(), false, Arc::new(FakeUi::default())).await;
    let src = rw_dir.path().join("app.apk");
    let dst = rw_dir.path().join("app-pulled.apk");
    std::fs::write(&src, b"hello android").unwrap();
    assert!(matches!(
        rw_controller
            .handle_ipc(IpcRequest::PushFile {
                node: rw_node.name.clone(),
                local_path: src.to_string_lossy().into_owned(),
                remote_path: "app.apk".to_owned(),
                overwrite: true,
            })
            .await,
        IpcResponse::FileTransferred { result } if result.ok
    ));
    assert!(matches!(
        rw_controller
            .handle_ipc(IpcRequest::PullFile {
                node: rw_node.name.clone(),
                remote_path: "app.apk".to_owned(),
                local_path: dst.to_string_lossy().into_owned(),
                overwrite: true,
            })
            .await,
        IpcResponse::FileTransferred { result } if result.ok
    ));
    assert_eq!(std::fs::read(&dst).unwrap(), b"hello android");
}

#[cfg(not(target_os = "android"))]
#[tokio::test]
async fn controller_retries_interrupted_tv_queries_without_replaying_actions() {
    use deskmesh_protocol::{IpcRequest, IpcResponse};
    use deskmesh_transport::ControlSession;
    use parking_lot::Mutex;

    #[derive(Default)]
    struct InterruptedUi {
        disconnect: Mutex<Option<ControlSession>>,
        calls: AtomicUsize,
    }

    impl AndroidUi for InterruptedUi {
        fn dispatch(&self, _: ControlRequest) -> Result<ControlResponse, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            // The TV has received the request, but the reply will never arrive.
            if let Some(session) = self.disconnect.lock().take() {
                session.close();
            }
            Ok(ControlResponse::Ack)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let ui = Arc::new(InterruptedUi::default());
    let (controller, _tv, node) = paired_tv(dir.path(), false, ui.clone()).await;
    let android = |operation| ControlRequest::Android { operation };
    for (request, retry) in [
        (android(AndroidOperation::Status), true),
        (android(AndroidOperation::Diagnostics), true),
        (
            android(AndroidOperation::ListApps {
                include_system: false,
            }),
            true,
        ),
        (
            android(AndroidOperation::LaunchApp {
                package: "org.jellyfin.androidtv".into(),
            }),
            false,
        ),
        (
            android(AndroidOperation::StopApp {
                package: "org.jellyfin.androidtv".into(),
            }),
            false,
        ),
        (
            android(AndroidOperation::RestartApp {
                package: "org.jellyfin.androidtv".into(),
            }),
            false,
        ),
        (
            android(AndroidOperation::InstallApk {
                path: "app.apk".into(),
            }),
            false,
        ),
        (
            ControlRequest::ExecCommand {
                command: "id".into(),
                cwd: None,
                timeout_secs: None,
                env: Default::default(),
                shell: None,
            },
            false,
        ),
        (
            ControlRequest::UiAction {
                action: UiAction::Hotkey {
                    keys: vec!["right".into()],
                },
            },
            false,
        ),
    ] {
        let session = controller.ensure_session(node.id.as_str()).await.unwrap();
        *ui.disconnect.lock() = Some(session);
        let result = controller
            .handle_ipc(IpcRequest::ForwardControl {
                node: node.name.clone(),
                request,
            })
            .await;
        let calls = ui.calls.swap(0, Ordering::Relaxed);
        if retry {
            assert_eq!(
                result,
                IpcResponse::Control {
                    response: ControlResponse::Ack
                }
            );
            assert_eq!(calls, 2);
        } else {
            assert!(matches!(result, IpcResponse::Error { code, .. } if code == "rpc_failed"));
            assert_eq!(calls, 1);
        }
    }
}
