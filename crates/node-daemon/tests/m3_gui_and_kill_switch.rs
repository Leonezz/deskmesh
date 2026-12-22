use deskmesh_controller::{ControllerConfig, ControllerService};
use deskmesh_gui::{
    GuiEngine, GuiError, NormalizedRect, ObserveMode, ScreenObservation, UiAction, UiElement,
};
use deskmesh_node::{NodeConfig, NodeService};
use deskmesh_protocol::{
    ControlResponse, IpcRequest, IpcResponse, NodeId, ObserveModeDto, PermissionLevel, UiActionDto,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct FakeGui {
    clicks: AtomicUsize,
}

impl GuiEngine for FakeGui {
    fn observe(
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
            }],
            fallback_to_vision: false,
        })
    }

    fn perform(&self, _action: UiAction) -> Result<(), GuiError> {
        self.clicks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn quic_gui_observe_action_and_kill_switch_suspension() {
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
                enable_mdns: false,
                data_dir: dir.path().join("node"),
            },
            fake_gui.clone(),
        )
        .expect("start node"),
    );
    let code = node.open_pairing_code();
    let addr = format!("127.0.0.1:{}", node.local_addr().port());
    let task = {
        let n = node.clone();
        tokio::spawn(async move { n.run().await })
    };

    let controller = ControllerService::start(ControllerConfig {
        controller_id: NodeId::new("ctrl-gui"),
        display_name: "ctrl".to_string(),
        ipc_path: dir.path().join("c.sock").to_string_lossy().into_owned(),
        enable_mdns: false,
        data_dir: dir.path().join("ctrl"),
    })
    .expect("start controller");

    controller.pair_node(&addr, code.as_str()).await.expect("pair");

    // 1. Screen observe succeeds.
    match controller
        .handle_ipc(IpcRequest::ScreenObserve {
            node: "gui-node".to_string(),
            mode: ObserveModeDto::TreeAndImage,
            max_width: Some(1024),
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
        .handle_ipc(IpcRequest::UiAction {
            node: "gui-node".to_string(),
            action: UiActionDto::Click {
                element_id: Some(1),
                x: None,
                y: None,
            },
        })
        .await
    {
        IpcResponse::Control {
            response: ControlResponse::UiActionDone { ok: true, .. },
        } => assert_eq!(fake_gui.clicks.load(Ordering::SeqCst), 1),
        other => panic!("unexpected ui_action response: {other:?}"),
    }

    // 3. Kill switch immediately suspends GUI actions.
    node.kill_switch().trigger();
    match controller
        .handle_ipc(IpcRequest::UiAction {
            node: "gui-node".to_string(),
            action: UiActionDto::Click {
                element_id: Some(1),
                x: None,
                y: None,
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

    node.shutdown();
    let _ = task.await;
}
