use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Mode used when observing a remote desktop session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObserveMode {
    Image,
    Tree,
    TreeAndImage,
}

/// Normalized bounding box with coordinates in `[0.0, 1.0]` independent of DPI scaling.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl NormalizedRect {
    pub fn is_valid(&self) -> bool {
        (0.0..=1.0).contains(&self.x)
            && (0.0..=1.0).contains(&self.y)
            && self.width >= 0.0
            && self.height >= 0.0
            && self.x + self.width <= 1.0001
            && self.y + self.height <= 1.0001
    }
}

/// Interactive accessibility/UI element exposed with a Set-of-Mark ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiElement {
    pub id: u32,
    pub role: String,
    pub label: String,
    pub rect: NormalizedRect,
    pub enabled: bool,
}

/// Snapshot returned by `screen_observe`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenObservation {
    pub width: u32,
    pub height: u32,
    pub image_base64: Option<String>,
    pub elements: Vec<UiElement>,
    pub fallback_to_vision: bool,
}

/// Actions dispatched by `ui_action`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum UiAction {
    Click {
        element_id: Option<u32>,
        x: Option<f32>,
        y: Option<f32>,
    },
    TypeText {
        text: String,
        use_clipboard: bool,
    },
    Hotkey {
        keys: Vec<String>,
    },
    Drag {
        from_x: f32,
        from_y: f32,
        to_x: f32,
        to_y: f32,
    },
}

/// Errors produced by platform GUI observation and input backends.
#[derive(Debug, Error)]
pub enum GuiError {
    #[error("GUI backend unavailable: {0}")]
    Unavailable(String),
    #[error("kill switch is active; UI actions are suspended")]
    SuspendedByKillSwitch,
    #[error("action failed: {0}")]
    ActionFailed(String),
}

/// Cross-platform interface for screen observation and UI automation.
pub trait GuiEngine: Send + Sync {
    fn observe(&self, mode: ObserveMode, max_width: Option<u32>) -> Result<ScreenObservation, GuiError>;
    fn perform(&self, action: UiAction) -> Result<(), GuiError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_rect_bounds_check() {
        let ok = NormalizedRect {
            x: 0.1,
            y: 0.2,
            width: 0.5,
            height: 0.4,
        };
        assert!(ok.is_valid());

        let overflow = NormalizedRect {
            x: 0.8,
            y: 0.2,
            width: 0.5,
            height: 0.2,
        };
        assert!(!overflow.is_valid());
    }
}
