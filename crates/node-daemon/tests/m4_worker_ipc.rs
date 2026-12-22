use deskmesh_gui::{GuiEngine, GuiError, ObserveMode, ScreenObservation, UiAction};
use deskmesh_node::{DelegatedGuiEngine, run_desktop_worker};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct WorkerMockGui {
    actions: AtomicUsize,
}

impl GuiEngine for WorkerMockGui {
    fn observe(
        &self,
        _mode: ObserveMode,
        _max_width: Option<u32>,
    ) -> Result<ScreenObservation, GuiError> {
        Ok(ScreenObservation {
            width: 800,
            height: 600,
            image_base64: None,
            elements: Vec::new(),
            fallback_to_vision: true,
        })
    }

    fn perform(&self, _action: UiAction) -> Result<(), GuiError> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn delegated_gui_roundtrips_over_local_ipc() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sock = dir.path().join("worker.sock");
    let sock_str = sock.to_string_lossy().into_owned();

    let mock = Arc::new(WorkerMockGui {
        actions: AtomicUsize::new(0),
    });
    let worker_mock = mock.clone();
    let worker_sock = sock_str.clone();
    let worker_task = tokio::spawn(async move {
        let _ = run_desktop_worker(&worker_sock, worker_mock).await;
    });

    for _ in 0..30 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let result = tokio::task::spawn_blocking(move || {
        let delegated = DelegatedGuiEngine::new(&sock_str).expect("delegated gui");
        let obs = delegated
            .observe(ObserveMode::Image, Some(640))
            .expect("delegated observe");
        assert_eq!((obs.width, obs.height), (800, 600));
        delegated
            .perform(UiAction::TypeText {
                text: "ok".to_string(),
                use_clipboard: true,
            })
            .expect("delegated perform");
    })
    .await;

    result.expect("blocking task succeeded");
    assert_eq!(mock.actions.load(Ordering::SeqCst), 1);
    worker_task.abort();
}
