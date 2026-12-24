use crate::clipboard::{ClipboardTextInjector, OsClipboard};
#[cfg(any(target_os = "macos", target_os = "windows", feature = "linux-xcap"))]
use crate::overlay::downscale_and_encode_image;
#[cfg(all(target_os = "linux", not(feature = "linux-xcap")))]
use crate::overlay::downscale_and_encode_png;
use crate::overlay::encode_base64_png;
use crate::{GuiEngine, GuiError, ObserveMode, ScreenObservation, UiAction, UiElement};
use async_trait::async_trait;
use parking_lot::RwLock;
use std::sync::Arc;
use url::Url;

/// Ordered Linux screenshot backend preference based on `XDG_SESSION_TYPE`.
pub fn linux_capture_order(session_type: &str) -> &'static [&'static str] {
    if session_type.eq_ignore_ascii_case("wayland") {
        &["grim", "gnome-screenshot", "xdg-portal", "scrot", "import"]
    } else {
        &["scrot", "import", "gnome-screenshot", "grim", "xdg-portal"]
    }
}

/// Convert a `file://` URI returned by `xdg-desktop-portal` Screenshot into a local path using `url`.
pub fn parse_portal_screenshot_uri(uri: &str) -> Option<String> {
    let parsed = Url::parse(uri.trim()).ok()?;
    if parsed.scheme() != "file" {
        return None;
    }
    parsed
        .to_file_path()
        .ok()
        .and_then(|p| p.to_str().map(ToOwned::to_owned))
}

#[cfg(target_os = "linux")]
async fn try_capture_xdg_portal() -> Option<Vec<u8>> {
    use ashpd::desktop::screenshot::Screenshot;

    let response = Screenshot::request()
        .interactive(false)
        .send()
        .await
        .ok()?
        .response()
        .ok()?;
    let local_path = parse_portal_screenshot_uri(response.uri().as_str())?;
    let bytes = tokio::fs::read(&local_path).await.ok();
    let _ = tokio::fs::remove_file(&local_path).await;
    bytes.filter(|b| !b.is_empty())
}

#[cfg(all(target_os = "linux", not(feature = "linux-xcap")))]
fn try_capture_linux_cli(backend: &str) -> Option<Vec<u8>> {
    use std::process::Command;

    let tmp = tempfile::Builder::new().suffix(".png").tempfile().ok()?;
    let tmp_path = tmp.path();
    let tmp_str = tmp_path.to_str()?;

    let ok = match backend {
        "grim" => Command::new("grim")
            .arg(tmp_str)
            .status()
            .map(|s| s.success())
            .unwrap_or(false),
        "gnome-screenshot" => Command::new("gnome-screenshot")
            .args(["-f", tmp_str])
            .status()
            .map(|s| s.success())
            .unwrap_or(false),
        "scrot" => Command::new("scrot")
            .args(["-o", tmp_str])
            .status()
            .map(|s| s.success())
            .unwrap_or(false),
        "import" => Command::new("import")
            .args(["-window", "root", tmp_str])
            .status()
            .map(|s| s.success())
            .unwrap_or(false),
        _ => false,
    };

    if !ok {
        return None;
    }
    let bytes = std::fs::read(tmp_path).ok()?;
    (!bytes.is_empty()).then_some(bytes)
}

#[cfg(all(target_os = "linux", not(feature = "linux-native-input")))]
fn query_x11_display_geometry() -> (u32, u32) {
    use std::process::Command;

    let Ok(output) = Command::new("xdotool").arg("getdisplaygeometry").output() else {
        return (1920, 1080);
    };
    if !output.status.success() {
        return (1920, 1080);
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut parts = text.split_whitespace();
    if let (Some(w), Some(h)) = (parts.next(), parts.next())
        && let (Ok(width), Ok(height)) = (w.parse::<u32>(), h.parse::<u32>())
        && width > 0
        && height > 0
    {
        return (width, height);
    }
    (1920, 1080)
}

#[cfg(any(target_os = "macos", target_os = "windows", feature = "linux-xcap"))]
fn capture_primary_monitor_image() -> Result<image::DynamicImage, GuiError> {
    let monitors = xcap::Monitor::all()
        .map_err(|err| GuiError::Unavailable(format!("enumerate monitors: {err}")))?;
    let monitor = monitors
        .iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .or_else(|| monitors.first())
        .ok_or_else(|| GuiError::Unavailable("no display monitor detected".to_string()))?;
    let rgba = monitor
        .capture_image()
        .map_err(|err| GuiError::Unavailable(format!("capture monitor image: {err}")))?;
    Ok(image::DynamicImage::ImageRgba8(rgba))
}

#[cfg(any(
    target_os = "macos",
    target_os = "windows",
    feature = "linux-native-input"
))]
fn map_enigo_key(name: &str) -> Option<enigo::Key> {
    use enigo::Key;
    match name.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(Key::Control),
        "cmd" | "command" | "meta" | "super" | "win" => Some(Key::Meta),
        "alt" | "option" => Some(Key::Alt),
        "shift" => Some(Key::Shift),
        "enter" | "return" => Some(Key::Return),
        "tab" => Some(Key::Tab),
        "esc" | "escape" => Some(Key::Escape),
        "space" => Some(Key::Space),
        "backspace" => Some(Key::Backspace),
        "delete" | "del" => Some(Key::Delete),
        "up" | "arrowup" => Some(Key::UpArrow),
        "down" | "arrowdown" => Some(Key::DownArrow),
        "left" | "arrowleft" => Some(Key::LeftArrow),
        "right" | "arrowright" => Some(Key::RightArrow),
        other if other.chars().count() == 1 => other.chars().next().map(Key::Unicode),
        _ => None,
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "windows",
    feature = "linux-native-input"
))]
fn with_enigo<F, R>(f: F) -> Result<R, GuiError>
where
    F: FnOnce(&mut enigo::Enigo) -> Result<R, GuiError>,
{
    let mut enigo = enigo::Enigo::new(&enigo::Settings::default())
        .map_err(|err| GuiError::Unavailable(format!("init input injector: {err}")))?;
    f(&mut enigo)
}

#[cfg(any(
    target_os = "macos",
    target_os = "windows",
    feature = "linux-native-input"
))]
fn send_enigo_hotkey(keys: &[String]) -> Result<(), GuiError> {
    use enigo::{Direction, Keyboard};

    let parsed: Vec<enigo::Key> = keys
        .iter()
        .map(|k| {
            map_enigo_key(k)
                .ok_or_else(|| GuiError::ActionFailed(format!("unsupported key name '{k}'")))
        })
        .collect::<Result<_, _>>()?;
    if parsed.is_empty() {
        return Err(GuiError::ActionFailed(
            "hotkey requires at least one key".to_string(),
        ));
    }

    with_enigo(|enigo| {
        let (last, modifiers) = parsed.split_last().expect("non-empty keys");
        for key in modifiers {
            enigo
                .key(*key, Direction::Press)
                .map_err(|err| GuiError::ActionFailed(format!("key press: {err}")))?;
        }
        enigo
            .key(*last, Direction::Click)
            .map_err(|err| GuiError::ActionFailed(format!("key click: {err}")))?;
        for key in modifiers.iter().rev() {
            let _ = enigo.key(*key, Direction::Release);
        }
        Ok(())
    })
}

#[cfg(all(target_os = "linux", not(feature = "linux-native-input")))]
fn map_xdotool_key(name: &str) -> String {
    match name.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => "ctrl".to_string(),
        "cmd" | "command" | "meta" | "super" | "win" => "super".to_string(),
        "alt" | "option" => "alt".to_string(),
        "shift" => "shift".to_string(),
        "enter" | "return" => "Return".to_string(),
        "esc" | "escape" => "Escape".to_string(),
        "tab" => "Tab".to_string(),
        "space" => "space".to_string(),
        "backspace" => "BackSpace".to_string(),
        "delete" | "del" => "Delete".to_string(),
        "up" | "arrowup" => "Up".to_string(),
        "down" | "arrowdown" => "Down".to_string(),
        "left" | "arrowleft" => "Left".to_string(),
        "right" | "arrowright" => "Right".to_string(),
        other => other.to_string(),
    }
}

/// Default host OS `GuiEngine` implementation.
///
/// - **macOS / Windows**: native `xcap` capture + `enigo` input + `arboard` clipboard.
/// - **Linux**: pure-Rust `ashpd` Wayland Portal / CLI fallbacks + `arboard` clipboard (or opt-in
///   `linux-xcap` / `linux-native-input` features when system dev libraries are installed).
#[derive(Clone, Default)]
pub struct LocalGuiEngine {
    last_elements: Arc<RwLock<Vec<UiElement>>>,
}

impl LocalGuiEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resolve click coordinates from explicit normalized `(x, y)` or a cached Set-of-Mark ID.
    pub fn resolve_click_coords(
        &self,
        element_id: Option<u32>,
        x: Option<f32>,
        y: Option<f32>,
    ) -> Result<(f32, f32), GuiError> {
        if let (Some(nx), Some(ny)) = (x, y) {
            return Ok((nx, ny));
        }
        if let Some(id) = element_id {
            let elements = self.last_elements.read();
            if let Some(elem) = elements.iter().find(|e| e.id == id) {
                return Ok(elem.rect.center());
            }
            return Err(GuiError::ActionFailed(format!(
                "element_id {id} not found in latest observation"
            )));
        }
        Err(GuiError::ActionFailed(
            "click requires normalized x/y or a resolved element_id".to_string(),
        ))
    }

    /// Cache observed elements so subsequent `Click { element_id }` calls can resolve coordinates.
    pub fn set_cached_elements(&self, elements: Vec<UiElement>) {
        *self.last_elements.write() = elements;
    }

    fn send_paste_hotkey(&self) -> Result<(), GuiError> {
        #[cfg(any(
            target_os = "macos",
            target_os = "windows",
            feature = "linux-native-input"
        ))]
        {
            let modifier = if cfg!(target_os = "macos") {
                "meta"
            } else {
                "ctrl"
            };
            send_enigo_hotkey(&[modifier.to_string(), "v".to_string()])
        }

        #[cfg(all(target_os = "linux", not(feature = "linux-native-input")))]
        {
            let status = std::process::Command::new("xdotool")
                .args(["key", "ctrl+v"])
                .status()
                .map_err(|err| GuiError::ActionFailed(format!("xdotool paste: {err}")))?;
            if !status.success() {
                return Err(GuiError::ActionFailed("xdotool paste failed".to_string()));
            }
            Ok(())
        }
    }

    fn perform_click(&self, nx: f32, ny: f32) -> Result<(), GuiError> {
        #[cfg(any(
            target_os = "macos",
            target_os = "windows",
            feature = "linux-native-input"
        ))]
        {
            use enigo::{Button, Coordinate, Direction, Mouse};
            with_enigo(|enigo| {
                let (w, h) = enigo
                    .main_display()
                    .map_err(|err| GuiError::Unavailable(format!("main_display: {err}")))?;
                let (px, py) = crate::parsers::normalized_to_physical(
                    nx,
                    ny,
                    w.max(1) as u32,
                    h.max(1) as u32,
                );
                enigo
                    .move_mouse(px, py, Coordinate::Abs)
                    .map_err(|err| GuiError::ActionFailed(format!("move_mouse: {err}")))?;
                enigo
                    .button(Button::Left, Direction::Click)
                    .map_err(|err| GuiError::ActionFailed(format!("mouse click: {err}")))
            })
        }

        #[cfg(all(target_os = "linux", not(feature = "linux-native-input")))]
        {
            let (w, h) = query_x11_display_geometry();
            let (px, py) = crate::parsers::normalized_to_physical(nx, ny, w, h);
            let status = std::process::Command::new("xdotool")
                .args(["mousemove", &px.to_string(), &py.to_string(), "click", "1"])
                .status()
                .map_err(|err| GuiError::ActionFailed(format!("xdotool click: {err}")))?;
            if !status.success() {
                return Err(GuiError::ActionFailed("xdotool click failed".to_string()));
            }
            Ok(())
        }
    }

    fn perform_hotkey(&self, keys: &[String]) -> Result<(), GuiError> {
        #[cfg(any(
            target_os = "macos",
            target_os = "windows",
            feature = "linux-native-input"
        ))]
        {
            send_enigo_hotkey(keys)
        }

        #[cfg(all(target_os = "linux", not(feature = "linux-native-input")))]
        {
            if keys.is_empty() {
                return Err(GuiError::ActionFailed(
                    "hotkey requires at least one key".to_string(),
                ));
            }
            let chord = keys
                .iter()
                .map(|k| map_xdotool_key(k))
                .collect::<Vec<_>>()
                .join("+");
            let status = std::process::Command::new("xdotool")
                .args(["key", &chord])
                .status()
                .map_err(|err| GuiError::ActionFailed(format!("xdotool hotkey: {err}")))?;
            if !status.success() {
                return Err(GuiError::ActionFailed(format!(
                    "xdotool hotkey '{chord}' failed"
                )));
            }
            Ok(())
        }
    }

    fn perform_drag(&self, from_x: f32, from_y: f32, to_x: f32, to_y: f32) -> Result<(), GuiError> {
        #[cfg(any(
            target_os = "macos",
            target_os = "windows",
            feature = "linux-native-input"
        ))]
        {
            use enigo::{Button, Coordinate, Direction, Mouse};
            with_enigo(|enigo| {
                let (w, h) = enigo
                    .main_display()
                    .map_err(|err| GuiError::Unavailable(format!("main_display: {err}")))?;
                let (fx, fy) = crate::parsers::normalized_to_physical(
                    from_x,
                    from_y,
                    w.max(1) as u32,
                    h.max(1) as u32,
                );
                let (tx, ty) = crate::parsers::normalized_to_physical(
                    to_x,
                    to_y,
                    w.max(1) as u32,
                    h.max(1) as u32,
                );
                enigo
                    .move_mouse(fx, fy, Coordinate::Abs)
                    .map_err(|err| GuiError::ActionFailed(format!("drag move start: {err}")))?;
                enigo
                    .button(Button::Left, Direction::Press)
                    .map_err(|err| GuiError::ActionFailed(format!("drag press: {err}")))?;
                let move_res = enigo
                    .move_mouse(tx, ty, Coordinate::Abs)
                    .map_err(|err| GuiError::ActionFailed(format!("drag move end: {err}")));
                let _ = enigo.button(Button::Left, Direction::Release);
                move_res
            })
        }

        #[cfg(all(target_os = "linux", not(feature = "linux-native-input")))]
        {
            let (w, h) = query_x11_display_geometry();
            let (fx, fy) = crate::parsers::normalized_to_physical(from_x, from_y, w, h);
            let (tx, ty) = crate::parsers::normalized_to_physical(to_x, to_y, w, h);
            let status = std::process::Command::new("xdotool")
                .args([
                    "mousemove",
                    &fx.to_string(),
                    &fy.to_string(),
                    "mousedown",
                    "1",
                    "mousemove",
                    &tx.to_string(),
                    &ty.to_string(),
                    "mouseup",
                    "1",
                ])
                .status()
                .map_err(|err| GuiError::ActionFailed(format!("xdotool drag: {err}")))?;
            if !status.success() {
                return Err(GuiError::ActionFailed("xdotool drag failed".to_string()));
            }
            Ok(())
        }
    }

    fn perform_blocking(&self, action: UiAction) -> Result<(), GuiError> {
        match action {
            UiAction::TypeText {
                text,
                use_clipboard,
            } => {
                if use_clipboard {
                    let mut clip = OsClipboard;
                    ClipboardTextInjector::type_via_clipboard(
                        &mut clip,
                        || self.send_paste_hotkey(),
                        &text,
                    )
                } else {
                    Err(GuiError::ActionFailed(
                        "non-clipboard raw keystroke typing is disabled to prevent IME garbling"
                            .to_string(),
                    ))
                }
            }
            UiAction::Click { element_id, x, y } => {
                let (nx, ny) = self.resolve_click_coords(element_id, x, y)?;
                self.perform_click(nx, ny)
            }
            UiAction::Hotkey { keys } => self.perform_hotkey(&keys),
            UiAction::Drag {
                from_x,
                from_y,
                to_x,
                to_y,
            } => self.perform_drag(from_x, from_y, to_x, to_y),
        }
    }
}

#[async_trait]
impl GuiEngine for LocalGuiEngine {
    async fn observe(
        &self,
        mode: ObserveMode,
        max_width: Option<u32>,
    ) -> Result<ScreenObservation, GuiError> {
        let elements = Vec::new();
        self.set_cached_elements(elements.clone());
        let fallback_to_vision = elements.len() < 2;

        if matches!(mode, ObserveMode::Tree) {
            return Ok(ScreenObservation {
                width: 0,
                height: 0,
                image_base64: None,
                elements,
                fallback_to_vision,
            });
        }

        let overlay_elems = if matches!(mode, ObserveMode::TreeAndImage) && !elements.is_empty() {
            Some(elements.clone())
        } else {
            None
        };

        #[cfg(any(target_os = "macos", target_os = "windows", feature = "linux-xcap"))]
        let (width, height, encoded_png) = tokio::task::spawn_blocking(move || {
            let img = capture_primary_monitor_image()?;
            downscale_and_encode_image(img, max_width, overlay_elems.as_deref())
        })
        .await
        .map_err(|err| GuiError::ActionFailed(format!("gui observe task join: {err}")))??;

        #[cfg(all(target_os = "linux", not(feature = "linux-xcap")))]
        let (width, height, encoded_png) = {
            let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
            let order = linux_capture_order(&session_type);
            let mut captured = None;
            for backend in order {
                let bytes = match *backend {
                    "xdg-portal" => try_capture_xdg_portal().await,
                    other => {
                        let name = other.to_string();
                        tokio::task::spawn_blocking(move || try_capture_linux_cli(&name))
                            .await
                            .ok()
                            .flatten()
                    }
                };
                if bytes.is_some() {
                    captured = bytes;
                    break;
                }
            }
            let raw_png = captured.ok_or_else(|| {
                GuiError::Unavailable(format!(
                    "no Linux capture backend succeeded (session={session_type:?}, tried={order:?})"
                ))
            })?;
            tokio::task::spawn_blocking(move || {
                downscale_and_encode_png(&raw_png, max_width, overlay_elems.as_deref())
            })
            .await
            .map_err(|err| GuiError::ActionFailed(format!("gui encode task join: {err}")))??
        };

        Ok(ScreenObservation {
            width,
            height,
            image_base64: Some(encode_base64_png(&encoded_png)),
            elements,
            fallback_to_vision,
        })
    }

    async fn perform(&self, action: UiAction) -> Result<(), GuiError> {
        let engine = self.clone();
        tokio::task::spawn_blocking(move || engine.perform_blocking(action))
            .await
            .map_err(|err| GuiError::ActionFailed(format!("gui perform task join: {err}")))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmesh_protocol::NormalizedRect;

    #[test]
    fn linux_capture_order_prefers_session_native_backends() {
        assert_eq!(
            linux_capture_order("wayland"),
            &["grim", "gnome-screenshot", "xdg-portal", "scrot", "import"]
        );
        assert_eq!(
            linux_capture_order("Wayland"),
            &["grim", "gnome-screenshot", "xdg-portal", "scrot", "import"]
        );
        assert_eq!(
            linux_capture_order("x11"),
            &["scrot", "import", "gnome-screenshot", "grim", "xdg-portal"]
        );
        assert_eq!(
            linux_capture_order(""),
            &["scrot", "import", "gnome-screenshot", "grim", "xdg-portal"]
        );
    }

    #[test]
    fn parse_portal_screenshot_uri_decodes_file_uris() {
        #[cfg(unix)]
        {
            assert_eq!(
                parse_portal_screenshot_uri("file:///home/zhuwenq/Pictures/Shot%2001.png\n"),
                Some("/home/zhuwenq/Pictures/Shot 01.png".to_string())
            );
            assert_eq!(
                parse_portal_screenshot_uri("file://localhost/tmp/test.png"),
                Some("/tmp/test.png".to_string())
            );
        }
        #[cfg(windows)]
        {
            assert_eq!(
                parse_portal_screenshot_uri("file:///C:/Users/test/Shot%2001.png\n"),
                Some(r"C:\Users\test\Shot 01.png".to_string())
            );
        }
        assert_eq!(
            parse_portal_screenshot_uri("https://example.com/a.png"),
            None
        );
    }

    #[test]
    fn resolve_click_coords_uses_cached_elements() {
        let engine = LocalGuiEngine::new();
        engine.set_cached_elements(vec![UiElement {
            id: 7,
            role: "button".to_string(),
            label: "Install".to_string(),
            rect: NormalizedRect {
                x: 0.2,
                y: 0.4,
                width: 0.4,
                height: 0.2,
            },
            enabled: true,
            focused: false,
            selected: false,
        }]);

        let (x, y) = engine
            .resolve_click_coords(Some(7), None, None)
            .expect("resolve cached element");
        assert!((x - 0.4).abs() < 0.001);
        assert!((y - 0.5).abs() < 0.001);
        assert!(engine.resolve_click_coords(Some(99), None, None).is_err());
    }
}
