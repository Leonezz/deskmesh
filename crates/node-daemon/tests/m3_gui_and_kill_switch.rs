use async_trait::async_trait;
use deskmesh_controller::{ControllerConfig, ControllerService};
use deskmesh_gui::{
    GuiEngine, GuiError, NormalizedRect, ObserveMode, ScreenObservation, UiAction, UiElement,
};
use deskmesh_node::{NodeConfig, NodeService};
use deskmesh_protocol::{
    ControlRequest, ControlResponse, IpcRequest, IpcResponse, NodeId, NodeStatus,
    ObserveMode as Mode, PermissionLevel,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

struct FakeGui {
    clicks: AtomicUsize,
}

#[async_trait]
impl GuiEngine for FakeGui {
    async fn observe(
        &self,
        _mode: ObserveMode,
        _max_width: Option<u32>,
    ) -> Result<ScreenObservation, GuiError> {
        Ok(ScreenObservation {
            width: 1280,
            height: 720,
            image_base64: Some("ZmFrZQ==".to_string()),
            elements: vec![UiElement {
                id: 1,
                role: "button".to_string(),
                label: "Install".to_string(),
                rect: NormalizedRect {
                    x: 0.4,
                    y: 0.5,
                    width: 0.2,
                    height: 0.08,
                },
                enabled: true,
                focused: false,
                selected: false,
            }],
            fallback_to_vision: false,
        })
    }

    async fn perform(&self, _action: UiAction) -> Result<(), GuiError> {
        self.clicks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

async fn node_info(controller: &ControllerService, include_metrics: bool) -> IpcResponse {
    controller
        .handle_ipc(IpcRequest::ForwardControl {
            node: "node-gui".to_string(),
            request: ControlRequest::GetNodeInfo { include_metrics },
        })
        .await
}

#[tokio::test]
async fn quic_gui_observe_action_permission_and_kill_switch_suspension() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fake_gui = Arc::new(FakeGui {
        clicks: AtomicUsize::new(0),
    });

    let node = Arc::new(
        NodeService::start_with_gui(
            NodeConfig {
                node_id: NodeId::new("node-gui"),
                display_name: "gui-node".to_string(),
                permission: PermissionLevel::TestMode,
                listen_port: 0,
                ipc_path: dir.path().join("n.sock").to_string_lossy().into_owned(),
                enable_mdns: false,
                data_dir: dir.path().join("node"),
            },
            fake_gui.clone(),
        )
        .expect("start node"),
    );
    let code = node.open_pairing_code();
    let addr = format!("127.0.0.1:{}", node.local_addr().port());
    let cancel = CancellationToken::new();
    let node_cancel = cancel.clone();
    let task = {
        let n = node.clone();
        tokio::spawn(async move { n.run(node_cancel).await })
    };

    let controller = ControllerService::start(ControllerConfig {
        controller_id: NodeId::new("ctrl-gui"),
        display_name: "ctrl".to_string(),
        ipc_path: dir.path().join("c.sock").to_string_lossy().into_owned(),
        enable_mdns: false,
        data_dir: dir.path().join("ctrl"),
    })
    .expect("start controller");

    controller
        .pair_node(&addr, code.as_str())
        .await
        .expect("pair");

    // 1. Screen observe succeeds.
    match controller
        .handle_ipc(IpcRequest::ForwardControl {
            node: "gui-node".to_string(),
            request: ControlRequest::ScreenObserve {
                mode: Mode::TreeAndImage,
                max_width: Some(1024),
            },
        })
        .await
    {
        IpcResponse::Control {
            response: ControlResponse::Observation { observation },
        } => {
            assert_eq!(observation.width, 1280);
            assert_eq!(observation.elements.len(), 1);
            assert_eq!(observation.elements[0].label, "Install");
        }
        other => panic!("unexpected observe response: {other:?}"),
    }

    // 2. UI action succeeds.
    match controller
        .handle_ipc(IpcRequest::ForwardControl {
            node: "gui-node".to_string(),
            request: ControlRequest::UiAction {
                action: UiAction::Click {
                    element_id: Some(1),
                    x: None,
                    y: None,
                },
            },
        })
        .await
    {
        IpcResponse::Control {
            response: ControlResponse::UiActionDone { ok: true, .. },
        } => assert_eq!(fake_gui.clicks.load(Ordering::SeqCst), 1),
        other => panic!("unexpected ui_action response: {other:?}"),
    }

    // 3. Local permission change to ReadOnly immediately blocks UI actions everywhere.
    node.set_permission(PermissionLevel::ReadOnly);
    match controller
        .handle_ipc(IpcRequest::ForwardControl {
            node: "gui-node".to_string(),
            request: ControlRequest::UiAction {
                action: UiAction::Click {
                    element_id: Some(1),
                    x: None,
                    y: None,
                },
            },
        })
        .await
    {
        IpcResponse::Control {
            response: ControlResponse::Error { message, .. },
        } => assert!(message.contains("ReadOnly")),
        other => panic!("expected ReadOnly rejection, got: {other:?}"),
    }
    assert_eq!(fake_gui.clicks.load(Ordering::SeqCst), 1);

    // Read-only controllers may request aggregate measurements. Ordinary
    // inspections do not initialize the sampler or carry QUIC counters.
    assert!(matches!(
        node_info(&controller, false).await,
        IpcResponse::Control {
            response: ControlResponse::NodeInfo {
                load: None,
                link: None,
                ..
            }
        }
    ));
    let IpcResponse::Control {
        response:
            ControlResponse::NodeInfo {
                info,
                load: Some(load),
                link: Some(first),
            },
    } = node_info(&controller, true).await
    else {
        panic!("expected initial measurements")
    };
    assert_eq!(info.permission, PermissionLevel::ReadOnly);
    assert_eq!(load.cpu_tenths_percent, None);
    assert!(load.total_memory_bytes > 0);
    assert!(first.tx_bytes > 0 && first.rx_bytes > 0);
    tokio::time::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL + std::time::Duration::from_millis(50))
        .await;
    let IpcResponse::Control {
        response:
            ControlResponse::NodeInfo {
                load: Some(load),
                link: Some(next),
                ..
            },
    } = node_info(&controller, true).await
    else {
        panic!("expected updated measurements")
    };
    assert!(load.cpu_tenths_percent.is_some_and(|usage| usage <= 1000));
    assert_eq!(first.session_id, next.session_id);
    assert!(next.elapsed_ms > first.elapsed_ms);
    assert!(next.tx_bytes > first.tx_bytes && next.rx_bytes > first.rx_bytes);

    // 4. Kill switch immediately suspends GUI actions.
    node.set_permission(PermissionLevel::TestMode);
    node.kill_switch().trigger();
    match controller
        .handle_ipc(IpcRequest::ForwardControl {
            node: "gui-node".to_string(),
            request: ControlRequest::UiAction {
                action: UiAction::Click {
                    element_id: Some(1),
                    x: None,
                    y: None,
                },
            },
        })
        .await
    {
        IpcResponse::Control {
            response: ControlResponse::Error { message, .. },
        } => assert!(message.to_ascii_lowercase().contains("kill switch")),
        other => panic!("expected kill switch suspension error, got: {other:?}"),
    }
    assert_eq!(fake_gui.clicks.load(Ordering::SeqCst), 1);

    assert!(
        matches!(node_info(&controller, true).await, IpcResponse::Control {
        response: ControlResponse::NodeInfo { info, load: None, .. }
    } if info.status == NodeStatus::Paused)
    );
    controller
        .handle_ipc(IpcRequest::SetEmergencyStop { active: true })
        .await;
    assert!(matches!(node_info(&controller, true).await,
        IpcResponse::Error { code, .. } if code == "emergency_stop"));
    // Even a node that wasn't connected when the stop was broadcast is blocked.
    let blocked = controller
        .handle_ipc(IpcRequest::ForwardControl {
            node: "new-tv".into(),
            request: ControlRequest::Android {
                operation: deskmesh_protocol::AndroidOperation::Status,
            },
        })
        .await;
    assert!(matches!(blocked, IpcResponse::Error { code, .. } if code == "emergency_stop"));

    node.shutdown();
    cancel.cancel();
    let _ = task.await;
}
