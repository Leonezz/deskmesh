use crate::clipboard::{ClipboardTextInjector, OsClipboard};
use crate::overlay::{downscale_and_encode_image, encode_base64_png};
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

/// Discover active GUI session environment variables on Linux when running from a background
/// `systemd --user` service started before graphical login.
#[cfg(target_os = "linux")]
pub fn discover_linux_gui_env() -> Vec<(String, String)> {
    let mut vars = Vec::new();
    let has_display = std::env::var_os("DISPLAY").is_some();
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();

    if !has_wayland && !runtime_dir.is_empty() {
        for candidate in ["wayland-0", "wayland-1"] {
            if std::path::Path::new(&runtime_dir).join(candidate).exists() {
                vars.push(("WAYLAND_DISPLAY".to_string(), candidate.to_string()));
                break;
            }
        }
    }

    if !has_display && std::path::Path::new("/tmp/.X11-unix/X0").exists() {
        vars.push(("DISPLAY".to_string(), ":0".to_string()));
    }

    if std::env::var_os("XAUTHORITY").is_none()
        && let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        let xauth = std::path::PathBuf::from(home).join(".Xauthority");
        if xauth.exists() {
            vars.push((
                "XAUTHORITY".to_string(),
                xauth.to_string_lossy().into_owned(),
            ));
        }
    }

    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() && !runtime_dir.is_empty() {
        let bus = std::path::Path::new(&runtime_dir).join("bus");
        if bus.exists() {
            vars.push((
                "DBUS_SESSION_BUS_ADDRESS".to_string(),
                format!("unix:path={}", bus.display()),
            ));
        }
    }

    vars
}

/// Non-Linux stub returning an empty list.
#[cfg(not(target_os = "linux"))]
pub fn discover_linux_gui_env() -> Vec<(String, String)> {
    Vec::new()
}

/// Prompt the user interactively via `xdg-desktop-portal` Screenshot and persist an authorization
/// marker so the Wayland health check transitions to `Ok`.
#[cfg(target_os = "linux")]
pub async fn authorize_wayland_portal_interactive() -> Result<(), GuiError> {
    use ashpd::desktop::screenshot::Screenshot;

    let response = Screenshot::request()
        .interactive(true)
        .send()
        .await
        .map_err(|err| GuiError::Unavailable(format!("portal request failed: {err}")))?
        .response()
        .map_err(|err| GuiError::ActionFailed(format!("portal authorization denied: {err}")))?;
    let local_path = parse_portal_screenshot_uri(response.uri().as_str())
        .ok_or_else(|| GuiError::ActionFailed("portal returned invalid screenshot URI".into()))?;
    let _ = tokio::fs::remove_file(&local_path).await;
    crate::parsers::save_wayland_restore_token(
        &crate::health::wayland_restore_token_path(),
        "portal-screenshot-authorized",
    )?;
    Ok(())
}

/// Non-Linux stub returning an unsupported error.
#[cfg(not(target_os = "linux"))]
pub async fn authorize_wayland_portal_interactive() -> Result<(), GuiError> {
    Err(GuiError::Unavailable(
        "Wayland Portal authorization is only available on Linux".to_string(),
    ))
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
    let bytes = bytes.filter(|b| !b.is_empty())?;
    let _ = crate::parsers::save_wayland_restore_token(
        &crate::health::wayland_restore_token_path(),
        "portal-screenshot-authorized",
    );
    Some(bytes)
}

#[cfg(all(target_os = "linux", not(feature = "linux-xcap")))]
fn try_capture_linux_cli(backend: &str) -> Option<Vec<u8>> {
    use std::process::Command;

    let tmp = tempfile::Builder::new().suffix(".png").tempfile().ok()?;
    let tmp_path = tmp.path();
    let tmp_str = tmp_path.to_str()?;

    let mut cmd = match backend {
        "grim" => {
            let mut c = Command::new("grim");
            c.arg(tmp_str);
            c
        }
        "gnome-screenshot" => {
            let mut c = Command::new("gnome-screenshot");
            c.args(["-f", tmp_str]);
            c
        }
        "scrot" => {
            let mut c = Command::new("scrot");
            c.args(["-o", tmp_str]);
            c
        }
        "import" => {
            let mut c = Command::new("import");
            c.args(["-window", "root", tmp_str]);
            c
        }
        _ => return None,
    };
    for (k, v) in discover_linux_gui_env() {
        cmd.env(k, v);
    }

    let ok = cmd.status().map(|s| s.success()).unwrap_or(false);
    if !ok {
        return None;
    }
    let bytes = std::fs::read(tmp_path).ok()?;
    (!bytes.is_empty()).then_some(bytes)
}

#[cfg(all(target_os = "linux", not(feature = "linux-native-input")))]
fn query_x11_display_geometry() -> (u32, u32) {
    crate::uia::primary_screen_dimensions().unwrap_or((1920, 1080))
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

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn map_windows_vk(name: &str) -> Option<(u16, bool)> {
    let normalized = name.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "ctrl" | "control" | "lctrl" => Some((0x11, false)),
        "rctrl" => Some((0xA3, true)),
        "cmd" | "command" | "meta" | "super" | "win" | "lwin" => Some((0x5B, true)),
        "rwin" => Some((0x5C, true)),
        "alt" | "option" | "lalt" => Some((0x12, false)),
        "ralt" => Some((0xA5, true)),
        "shift" | "lshift" => Some((0x10, false)),
        "rshift" => Some((0xA1, false)),
        "enter" | "return" => Some((0x0D, false)),
        "tab" => Some((0x09, false)),
        "esc" | "escape" => Some((0x1B, false)),
        "space" => Some((0x20, false)),
        "backspace" => Some((0x08, false)),
        "delete" | "del" => Some((0x2E, true)),
        "insert" | "ins" => Some((0x2D, true)),
        "home" => Some((0x24, true)),
        "end" => Some((0x23, true)),
        "pageup" | "pgup" => Some((0x21, true)),
        "pagedown" | "pgdn" => Some((0x22, true)),
        "up" | "arrowup" => Some((0x26, true)),
        "down" | "arrowdown" => Some((0x28, true)),
        "left" | "arrowleft" => Some((0x25, true)),
        "right" | "arrowright" => Some((0x27, true)),
        "-" => Some((0xBD, false)),
        "=" | "+" => Some((0xBB, false)),
        "," => Some((0xBC, false)),
        "." => Some((0xBE, false)),
        "/" => Some((0xBF, false)),
        ";" => Some((0xBA, false)),
        "'" => Some((0xDE, false)),
        "[" => Some((0xDB, false)),
        "]" => Some((0xDD, false)),
        "\\" => Some((0xDC, false)),
        "`" => Some((0xC0, false)),
        other => {
            if let Some(num) = other.strip_prefix('f').and_then(|s| s.parse::<u16>().ok())
                && (1..=12).contains(&num)
            {
                return Some((0x70 + (num - 1), false));
            }
            let mut chars = other.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            if ch.is_ascii_alphabetic() {
                Some((ch.to_ascii_uppercase() as u16, false))
            } else if ch.is_ascii_digit() {
                Some((ch as u16, false))
            } else {
                None
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn send_windows_hotkey(keys: &[String]) -> Result<(), GuiError> {
    const INPUT_KEYBOARD: u32 = 1;
    const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
    const KEYEVENTF_KEYUP: u32 = 0x0002;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WinMouseInput {
        dx: i32,
        dy: i32,
        mouse_data: u32,
        dw_flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WinKeybdInput {
        w_vk: u16,
        w_scan: u16,
        dw_flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    #[repr(C)]
    union WinInputUnion {
        mi: WinMouseInput,
        ki: WinKeybdInput,
    }

    #[repr(C)]
    struct WinInput {
        r#type: u32,
        u: WinInputUnion,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendInput(c_inputs: u32, p_inputs: *const WinInput, cb_size: i32) -> u32;
        fn MapVirtualKeyW(u_code: u32, u_map_type: u32) -> u32;
    }

    let parsed: Vec<(u16, bool)> = keys
        .iter()
        .map(|k| {
            map_windows_vk(k)
                .ok_or_else(|| GuiError::ActionFailed(format!("unsupported key name '{k}'")))
        })
        .collect::<Result<_, _>>()?;
    if parsed.is_empty() {
        return Err(GuiError::ActionFailed(
            "hotkey requires at least one key".to_string(),
        ));
    }

    let send_one = |vk: u16, extended: bool, key_up: bool| -> Result<(), GuiError> {
        let mut flags = 0u32;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if key_up {
            flags |= KEYEVENTF_KEYUP;
        }
        let scan = unsafe { (MapVirtualKeyW(vk as u32, 0) & 0xFF) as u16 };
        let input = WinInput {
            r#type: INPUT_KEYBOARD,
            u: WinInputUnion {
                ki: WinKeybdInput {
                    w_vk: vk,
                    w_scan: scan,
                    dw_flags: flags,
                    time: 0,
                    dw_extra_info: 0,
                },
            },
        };
        let sent = unsafe { SendInput(1, &input, std::mem::size_of::<WinInput>() as i32) };
        if sent != 1 {
            return Err(GuiError::ActionFailed(format!(
                "SendInput failed for vk=0x{vk:02x}: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(())
    };

    let (last, modifiers) = parsed.split_last().expect("non-empty keys");
    let mut pressed: Vec<(u16, bool)> = Vec::with_capacity(modifiers.len());
    for &(vk, ext) in modifiers {
        if let Err(err) = send_one(vk, ext, false) {
            for (pvk, pext) in pressed.into_iter().rev() {
                let _ = send_one(pvk, pext, true);
            }
            return Err(err);
        }
        pressed.push((vk, ext));
    }
    if !pressed.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    let click_res = send_one(last.0, last.1, false).and_then(|()| send_one(last.0, last.1, true));
    if !pressed.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    for (pvk, pext) in pressed.into_iter().rev() {
        let _ = send_one(pvk, pext, true);
    }
    click_res
}

#[cfg(any(target_os = "macos", feature = "linux-native-input"))]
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
        "f1" => Some(Key::F1),
        "f2" => Some(Key::F2),
        "f3" => Some(Key::F3),
        "f4" => Some(Key::F4),
        "f5" => Some(Key::F5),
        "f6" => Some(Key::F6),
        "f7" => Some(Key::F7),
        "f8" => Some(Key::F8),
        "f9" => Some(Key::F9),
        "f10" => Some(Key::F10),
        "f11" => Some(Key::F11),
        "f12" => Some(Key::F12),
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

#[cfg(any(target_os = "macos", feature = "linux-native-input"))]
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
        other
            if other
                .strip_prefix('f')
                .and_then(|s| s.parse::<u8>().ok())
                .is_some_and(|n| (1..=12).contains(&n)) =>
        {
            other.to_ascii_uppercase()
        }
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
        #[cfg(target_os = "windows")]
        {
            send_windows_hotkey(&["ctrl".to_string(), "v".to_string()])
        }

        #[cfg(any(target_os = "macos", feature = "linux-native-input"))]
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
            let mut cmd = std::process::Command::new("xdotool");
            cmd.args(["key", "ctrl+v"]);
            for (k, v) in discover_linux_gui_env() {
                cmd.env(k, v);
            }
            let status = cmd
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
            let mut cmd = std::process::Command::new("xdotool");
            cmd.args(["mousemove", &px.to_string(), &py.to_string(), "click", "1"]);
            for (k, v) in discover_linux_gui_env() {
                cmd.env(k, v);
            }
            let status = cmd
                .status()
                .map_err(|err| GuiError::ActionFailed(format!("xdotool click: {err}")))?;
            if !status.success() {
                return Err(GuiError::ActionFailed("xdotool click failed".to_string()));
            }
            Ok(())
        }
    }

    fn perform_hotkey(&self, keys: &[String]) -> Result<(), GuiError> {
        #[cfg(target_os = "windows")]
        {
            send_windows_hotkey(keys)
        }

        #[cfg(any(target_os = "macos", feature = "linux-native-input"))]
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
            let mut cmd = std::process::Command::new("xdotool");
            cmd.args(["key", &chord]);
            for (k, v) in discover_linux_gui_env() {
                cmd.env(k, v);
            }
            let status = cmd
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
            let mut cmd = std::process::Command::new("xdotool");
            cmd.args([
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
            ]);
            for (k, v) in discover_linux_gui_env() {
                cmd.env(k, v);
            }
            let status = cmd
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
        if matches!(mode, ObserveMode::Tree) {
            let (width, height, elements) = tokio::task::spawn_blocking(|| {
                let (w, h) = crate::uia::primary_screen_dimensions().unwrap_or((0, 0));
                let elems = if w > 0 && h > 0 {
                    crate::uia::collect_accessibility_elements(w, h)
                } else {
                    Vec::new()
                };
                (w, h, elems)
            })
            .await
            .map_err(|err| GuiError::ActionFailed(format!("gui tree task join: {err}")))?;
            self.set_cached_elements(elements.clone());
            let fallback_to_vision = elements.len() < 2;
            return Ok(ScreenObservation {
                width,
                height,
                image_base64: None,
                elements,
                fallback_to_vision,
            });
        }

        let want_tree = matches!(mode, ObserveMode::TreeAndImage);

        #[cfg(any(target_os = "macos", target_os = "windows", feature = "linux-xcap"))]
        let (width, height, encoded_png, elements) = tokio::task::spawn_blocking(move || {
            let img = capture_primary_monitor_image()?;
            let elems = if want_tree {
                crate::uia::collect_accessibility_elements(img.width(), img.height())
            } else {
                Vec::new()
            };
            let overlay = (!elems.is_empty()).then_some(elems.as_slice());
            let (w, h, png) = downscale_and_encode_image(img, max_width, overlay)?;
            Ok::<_, GuiError>((w, h, png, elems))
        })
        .await
        .map_err(|err| GuiError::ActionFailed(format!("gui observe task join: {err}")))??;

        #[cfg(all(target_os = "linux", not(feature = "linux-xcap")))]
        let (width, height, encoded_png, elements) = {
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
                let img = image::load_from_memory(&raw_png)
                    .map_err(|err| GuiError::ActionFailed(format!("decode screenshot: {err}")))?;
                let elems = if want_tree {
                    crate::uia::collect_accessibility_elements(img.width(), img.height())
                } else {
                    Vec::new()
                };
                let overlay = (!elems.is_empty()).then_some(elems.as_slice());
                let (w, h, png) = downscale_and_encode_image(img, max_width, overlay)?;
                Ok::<_, GuiError>((w, h, png, elems))
            })
            .await
            .map_err(|err| GuiError::ActionFailed(format!("gui encode task join: {err}")))??
        };

        self.set_cached_elements(elements.clone());
        let fallback_to_vision = elements.len() < 2;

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

    #[test]
    fn windows_vk_mapping_marks_extended_win_and_nav_keys() {
        assert_eq!(map_windows_vk("win"), Some((0x5B, true)));
        assert_eq!(map_windows_vk("r"), Some((0x52, false)));
        assert_eq!(map_windows_vk("R"), Some((0x52, false)));
        assert_eq!(map_windows_vk("f4"), Some((0x73, false)));
        assert_eq!(map_windows_vk("up"), Some((0x26, true)));
        assert_eq!(map_windows_vk("enter"), Some((0x0D, false)));
        assert_eq!(map_windows_vk("unknown_key"), None);
    }
}
