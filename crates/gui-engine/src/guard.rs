use crate::{GuiEngine, GuiError, ObserveMode, ScreenObservation, UiAction};
use async_trait::async_trait;
use deskmesh_protocol::PermissionLevel;
use parking_lot::RwLock;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Safety decorator enforcing `KillSwitch` suspension and `PermissionLevel` before GUI calls.
pub struct GuardedGuiEngine {
    inner: Arc<dyn GuiEngine>,
    permission: Arc<RwLock<PermissionLevel>>,
    kill_switch: Arc<AtomicBool>,
}

impl GuardedGuiEngine {
    pub fn new(
        inner: Arc<dyn GuiEngine>,
        permission: PermissionLevel,
        kill_switch: Arc<AtomicBool>,
    ) -> Self {
        Self::with_shared_permission(inner, Arc::new(RwLock::new(permission)), kill_switch)
    }

    pub fn with_shared_permission(
        inner: Arc<dyn GuiEngine>,
        permission: Arc<RwLock<PermissionLevel>>,
        kill_switch: Arc<AtomicBool>,
    ) -> Self {
        Self {
            inner,
            permission,
            kill_switch,
        }
    }

    pub fn set_permission(&self, level: PermissionLevel) {
        *self.permission.write() = level;
    }

    fn current_permission(&self) -> PermissionLevel {
        *self.permission.read()
    }
}

#[async_trait]
impl GuiEngine for GuardedGuiEngine {
    async fn observe(
        &self,
        mode: ObserveMode,
        max_width: Option<u32>,
    ) -> Result<ScreenObservation, GuiError> {
        if self.kill_switch.load(Ordering::SeqCst) {
            return Err(GuiError::SuspendedByKillSwitch);
        }
        self.inner.observe(mode, max_width).await
    }

    async fn perform(&self, action: UiAction) -> Result<(), GuiError> {
        if self.kill_switch.load(Ordering::SeqCst) {
            return Err(GuiError::SuspendedByKillSwitch);
        }
        if self.current_permission() == PermissionLevel::ReadOnly {
            return Err(GuiError::ActionFailed(
                "permission denied: ReadOnly node cannot perform UI actions".to_string(),
            ));
        }
        self.inner.perform(action).await
    }
}
