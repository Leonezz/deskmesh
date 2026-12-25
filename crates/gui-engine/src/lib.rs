pub mod clipboard;
pub mod guard;
pub mod health;
pub mod overlay;
pub mod parsers;
pub mod platform;
pub mod uia;

use async_trait::async_trait;
use thiserror::Error;

pub use clipboard::{ClipboardBackend, ClipboardTextInjector, OsClipboard};
pub use deskmesh_protocol::{
    CheckFixAction, CheckStatus, NormalizedRect, ObserveMode, PlatformCheckItem, ScreenObservation,
    UiAction, UiElement,
};
pub use guard::GuardedGuiEngine;
pub use health::{
    check_platform_environment, command_in_path, enable_linux_accessibility,
    is_background_service_active, is_current_process_elevated, is_gui_available,
    is_linux_accessibility_enabled, is_macos_accessibility_trusted, is_windows_service_running,
    request_macos_accessibility_permission, request_macos_screen_recording_permission,
    spawn_elevated_windows, wayland_restore_token_path,
};
pub use overlay::{
    downscale_and_encode_image, downscale_and_encode_png, draw_set_of_mark_overlay,
    encode_base64_png,
};
pub use parsers::{
    load_wayland_restore_token, normalized_to_physical, parse_linux_atspi_json,
    parse_windows_uia_json, save_wayland_restore_token,
};
pub use platform::{LocalGuiEngine, authorize_wayland_portal_interactive, discover_linux_gui_env};
pub use uia::{
    collect_accessibility_elements, primary_display_resolution, primary_screen_dimensions,
};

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

/// Cross-platform async interface for screen observation and UI automation.
#[async_trait]
pub trait GuiEngine: Send + Sync {
    async fn observe(
        &self,
        mode: ObserveMode,
        max_width: Option<u32>,
    ) -> Result<ScreenObservation, GuiError>;
    async fn perform(&self, action: UiAction) -> Result<(), GuiError>;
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
    #[async_trait]
    impl GuiEngine for MockGui {
        async fn observe(
            &self,
            _mode: ObserveMode,
            _max_width: Option<u32>,
        ) -> Result<ScreenObservation, GuiError> {
            Ok(ScreenObservation {
                width: 100,
                height: 80,
                image_base64: None,
                elements: Vec::new(),
                fallback_to_vision: true,
            })
        }
        async fn perform(&self, _action: UiAction) -> Result<(), GuiError> {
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
            focused: false,
            selected: false,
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

    #[tokio::test]
    async fn guarded_gui_enforces_kill_switch_and_readonly() {
        let ks = Arc::new(AtomicBool::new(false));
        let guarded =
            GuardedGuiEngine::new(Arc::new(MockGui), PermissionLevel::ReadOnly, ks.clone());

        assert!(guarded.observe(ObserveMode::Tree, None).await.is_ok());
        assert!(
            guarded
                .perform(UiAction::TypeText {
                    text: "hi".to_string(),
                    use_clipboard: true,
                })
                .await
                .is_err()
        );

        ks.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            guarded.observe(ObserveMode::Image, None).await,
            Err(GuiError::SuspendedByKillSwitch)
        ));
    }

    #[test]
    fn platform_health_checks_return_entries() {
        let checks = check_platform_environment();
        assert!(!checks.is_empty());
        assert!(checks.iter().any(|c| c.title == "Background Service"));
        assert!(
            checks
                .iter()
                .any(|c| c.title == "Clipboard-Safe Text Input")
        );
    }

    #[test]
    fn command_in_path_finds_system_shell_and_rejects_missing_binary() {
        let expected = if cfg!(windows) { "cmd" } else { "sh" };
        assert!(command_in_path(expected));
        assert!(!command_in_path("deskmesh-definitely-missing-binary-xyz"));
    }
}
