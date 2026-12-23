use async_trait::async_trait;
use deskmesh_gui::{GuiEngine, GuiError, ObserveMode, ScreenObservation, UiAction};
use deskmesh_node::{DelegatedGuiEngine, run_desktop_worker};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

struct WorkerMockGui {
    actions: AtomicUsize,
}

#[async_trait]
impl GuiEngine for WorkerMockGui {
    async fn observe(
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

    async fn perform(&self, _action: UiAction) -> Result<(), GuiError> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn delegated_gui_roundtrips_async_inside_tokio_runtime() {
    #[cfg(unix)]
    let _dir = tempfile::tempdir().expect("tempdir");
    #[cfg(unix)]
    let sock = _dir.path().join("worker.sock");
    #[cfg(unix)]
    let sock_str = sock.to_string_lossy().into_owned();
    #[cfg(windows)]
    let sock_str = format!(r"\\.\pipe\deskmesh-test-worker-{}", std::process::id());

    let mock = Arc::new(WorkerMockGui {
        actions: AtomicUsize::new(0),
    });
    let cancel = CancellationToken::new();
    let worker_cancel = cancel.clone();
    let worker_mock = mock.clone();
    let worker_sock = sock_str.clone();
    let worker_task = tokio::spawn(async move {
        let _ = run_desktop_worker(&worker_sock, worker_cancel, worker_mock).await;
    });

    #[cfg(unix)]
    for _ in 0..30 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    #[cfg(windows)]
    {
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    // Must run directly on the Tokio runtime thread without spawn_blocking or nested runtime panic.
    let delegated = DelegatedGuiEngine::new(&sock_str);
    let obs = delegated
        .observe(ObserveMode::Image, Some(640))
        .await
        .expect("delegated observe");
    assert_eq!((obs.width, obs.height), (800, 600));
    delegated
        .perform(UiAction::TypeText {
            text: "ok".to_string(),
            use_clipboard: true,
        })
        .await
        .expect("delegated perform");

    assert_eq!(mock.actions.load(Ordering::SeqCst), 1);
    cancel.cancel();
    let _ = worker_task.await;
}
