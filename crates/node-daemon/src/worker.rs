use async_trait::async_trait;
use deskmesh_gui::{
    GuiEngine, GuiError, ObserveMode, PlatformCheckItem, ScreenObservation, UiAction,
    check_platform_environment,
};
use deskmesh_transport::{ipc_call, serve_ipc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Requests sent from a privileged Session 0 Node Service to an active-session Desktop Worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerRequest {
    Observe {
        mode: ObserveMode,
        max_width: Option<u32>,
    },
    Perform {
        action: UiAction,
    },
    HealthCheck,
}

/// Responses returned by the active-session Desktop Worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerResponse {
    Observed { observation: ScreenObservation },
    ActionOk,
    Health { items: Vec<PlatformCheckItem> },
    Error { message: String },
}

/// Async `GuiEngine` implementation that delegates screen observation and UI input over local IPC
/// to a separate Desktop Worker running inside the interactive user session.
pub struct DelegatedGuiEngine {
    ipc_path: String,
}

impl DelegatedGuiEngine {
    pub fn new(ipc_path: impl Into<String>) -> Self {
        Self {
            ipc_path: ipc_path.into(),
        }
    }

    pub fn ipc_path(&self) -> &str {
        &self.ipc_path
    }
}

#[async_trait]
impl GuiEngine for DelegatedGuiEngine {
    async fn observe(
        &self,
        mode: ObserveMode,
        max_width: Option<u32>,
    ) -> Result<ScreenObservation, GuiError> {
        let req = WorkerRequest::Observe { mode, max_width };
        let resp: WorkerResponse = ipc_call(&self.ipc_path, &req)
            .await
            .map_err(|err| GuiError::Unavailable(format!("worker IPC observe failed: {err}")))?;
        match resp {
            WorkerResponse::Observed { observation } => Ok(observation),
            WorkerResponse::Error { message } => Err(GuiError::ActionFailed(message)),
            other => Err(GuiError::ActionFailed(format!(
                "unexpected worker response: {other:?}"
            ))),
        }
    }

    async fn perform(&self, action: UiAction) -> Result<(), GuiError> {
        let req = WorkerRequest::Perform { action };
        let resp: WorkerResponse = ipc_call(&self.ipc_path, &req)
            .await
            .map_err(|err| GuiError::Unavailable(format!("worker IPC perform failed: {err}")))?;
        match resp {
            WorkerResponse::ActionOk => Ok(()),
            WorkerResponse::Error { message } => Err(GuiError::ActionFailed(message)),
            other => Err(GuiError::ActionFailed(format!(
                "unexpected worker response: {other:?}"
            ))),
        }
    }
}

/// Serve `WorkerRequest`s over local IPC inside the interactive desktop session until cancelled.
pub async fn run_desktop_worker(
    ipc_path: &str,
    cancel: CancellationToken,
    gui_engine: Arc<dyn GuiEngine>,
) -> Result<(), deskmesh_transport::TransportError> {
    serve_ipc(ipc_path, cancel, move |req: WorkerRequest| {
        let gui = gui_engine.clone();
        async move {
            match req {
                WorkerRequest::Observe { mode, max_width } => {
                    match gui.observe(mode, max_width).await {
                        Ok(observation) => WorkerResponse::Observed { observation },
                        Err(err) => WorkerResponse::Error {
                            message: err.to_string(),
                        },
                    }
                }
                WorkerRequest::Perform { action } => match gui.perform(action).await {
                    Ok(()) => WorkerResponse::ActionOk,
                    Err(err) => WorkerResponse::Error {
                        message: err.to_string(),
                    },
                },
                WorkerRequest::HealthCheck => WorkerResponse::Health {
                    items: check_platform_environment(),
                },
            }
        }
    })
    .await
}
