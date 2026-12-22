pub mod clipboard;
pub mod guard;
pub mod health;
pub mod overlay;
pub mod parsers;
pub mod platform;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use clipboard::{ClipboardBackend, ClipboardTextInjector, OsClipboard};
pub use guard::GuardedGuiEngine;
pub use health::{CheckStatus, PlatformCheckItem, check_platform_environment, wayland_restore_token_path};
pub use overlay::{downscale_and_encode_png, draw_set_of_mark_overlay, encode_base64_png};
pub use parsers::{
    load_wayland_restore_token, normalized_to_physical, parse_linux_atspi_json,
    parse_windows_uia_json, save_wayland_restore_token,
};
pub use platform::LocalGuiEngine;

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
    use deskmesh_protocol::PermissionLevel;
    use image::{ImageFormat, Rgb, RgbImage};
    use std::io::Cursor;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    struct MockClipboard {
        value: String,
        history: Vec<String>,
    }

    impl ClipboardBackend for MockClipboard {
        fn get_text(&mut self) -> Result<String, GuiError> {
            Ok(self.value.clone())
        }
        fn set_text(&mut self, text: &str) -> Result<(), GuiError> {
            self.value = text.to_string();
            self.history.push(text.to_string());
            Ok(())
        }
    }

    struct MockGui;
    impl GuiEngine for MockGui {
        fn observe(&self, _mode: ObserveMode, _max_width: Option<u32>) -> Result<ScreenObservation, GuiError> {
            Ok(ScreenObservation {
                width: 100,
                height: 80,
                image_base64: None,
                elements: Vec::new(),
                fallback_to_vision: true,
            })
        }
        fn perform(&self, _action: UiAction) -> Result<(), GuiError> {
            Ok(())
        }
    }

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

    #[test]
    fn set_of_mark_overlay_and_downscale_render_cleanly() {
        let img = RgbImage::from_pixel(400, 200, Rgb([20, 24, 32]));
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut cursor, ImageFormat::Png)
            .unwrap();

        let elems = vec![UiElement {
            id: 12,
            role: "button".to_string(),
            label: "Install".to_string(),
            rect: NormalizedRect {
                x: 0.1,
                y: 0.1,
                width: 0.4,
                height: 0.3,
            },
            enabled: true,
        }];

        let (w, h, out_png) = downscale_and_encode_png(cursor.get_ref(), Some(200), Some(&elems))
            .expect("downscale + overlay");
        assert_eq!((w, h), (200, 100));
        assert!(!encode_base64_png(&out_png).is_empty());
    }

    #[test]
    fn clipboard_injector_saves_writes_pastes_and_restores() {
        let mut clip = MockClipboard {
            value: "original".to_string(),
            history: Vec::new(),
        };
        let mut pasted = false;
        ClipboardTextInjector::type_via_clipboard(
            &mut clip,
            || {
                pasted = true;
                Ok(())
            },
            "你好DeskMesh",
        )
        .expect("type via clipboard");

        assert!(pasted);
        assert_eq!(clip.value, "original");
        assert_eq!(clip.history, vec!["你好DeskMesh", "original"]);
    }

    #[test]
    fn windows_uia_and_linux_atspi_parsers_normalize_rects() {
        let raw = r#"[
            {"role":"button","name":"OK","x":960,"y":540,"w":192,"h":108,"enabled":true},
            {"role":"text","name":"Hidden","x":0,"y":0,"w":0,"h":20}
        ]"#;
        let win = parse_windows_uia_json(raw, 1920, 1080).expect("parse win");
        let lin = parse_linux_atspi_json(raw, 1920, 1080).expect("parse linux");
        assert_eq!(win, lin);
        assert_eq!(win.len(), 1);
        assert_eq!(win[0].id, 1);
        assert!((win[0].rect.x - 0.5).abs() < 0.001);
        assert!((win[0].rect.width - 0.1).abs() < 0.001);
        assert_eq!(normalized_to_physical(0.5, 0.5, 1920, 1080), (960, 540));
    }

    #[test]
    fn wayland_restore_token_persists_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let token_path = dir.path().join("token");
        assert!(load_wayland_restore_token(&token_path).is_none());
        save_wayland_restore_token(&token_path, "abc-restore-123\n").expect("save");
        assert_eq!(
            load_wayland_restore_token(&token_path).as_deref(),
            Some("abc-restore-123")
        );
    }

    #[test]
    fn guarded_gui_enforces_kill_switch_and_readonly() {
        let ks = Arc::new(AtomicBool::new(false));
        let guarded = GuardedGuiEngine::new(Arc::new(MockGui), PermissionLevel::ReadOnly, ks.clone());

        assert!(guarded.observe(ObserveMode::Tree, None).is_ok());
        assert!(
            guarded
                .perform(UiAction::TypeText {
                    text: "hi".to_string(),
                    use_clipboard: true,
                })
                .is_err()
        );

        ks.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            guarded.observe(ObserveMode::Image, None),
            Err(GuiError::SuspendedByKillSwitch)
        ));
    }

    #[test]
    fn platform_health_checks_return_entries() {
        let checks = check_platform_environment();
        assert!(!checks.is_empty());
    }
}
