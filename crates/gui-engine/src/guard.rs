use crate::{GuiEngine, GuiError, ObserveMode, ScreenObservation, UiAction};
use deskmesh_protocol::PermissionLevel;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Safety decorator enforcing `KillSwitch` suspension and `PermissionLevel` before GUI calls.
pub struct GuardedGuiEngine {
    inner: Arc<dyn GuiEngine>,
    permission: Mutex<PermissionLevel>,
    kill_switch: Arc<AtomicBool>,
}

impl GuardedGuiEngine {
    pub fn new(
        inner: Arc<dyn GuiEngine>,
        permission: PermissionLevel,
        kill_switch: Arc<AtomicBool>,
    ) -> Self {
        Self {
            inner,
            permission: Mutex::new(permission),
            kill_switch,
        }
    }

    pub fn set_permission(&self, level: PermissionLevel) {
        if let Ok(mut guard) = self.permission.lock() {
            *guard = level;
        }
    }

    fn current_permission(&self) -> PermissionLevel {
        self.permission
            .lock()
            .map(|g| *g)
            .unwrap_or(PermissionLevel::ReadOnly)
    }
}

impl GuiEngine for GuardedGuiEngine {
    fn observe(
        &self,
        mode: ObserveMode,
        max_width: Option<u32>,
    ) -> Result<ScreenObservation, GuiError> {
        if self.kill_switch.load(Ordering::SeqCst) {
            return Err(GuiError::SuspendedByKillSwitch);
        }
        self.inner.observe(mode, max_width)
    }

    fn perform(&self, action: UiAction) -> Result<(), GuiError> {
        if self.kill_switch.load(Ordering::SeqCst) {
            return Err(GuiError::SuspendedByKillSwitch);
        }
        if self.current_permission() == PermissionLevel::ReadOnly {
            return Err(GuiError::ActionFailed(
                "permission denied: ReadOnly node cannot perform UI actions".to_string(),
            ));
        }
        self.inner.perform(action)
    }
}
