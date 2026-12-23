use crate::clipboard::{ClipboardTextInjector, OsClipboard};
use crate::overlay::{downscale_and_encode_png, encode_base64_png};
use crate::{GuiEngine, GuiError, ObserveMode, ScreenObservation, UiAction};
use std::process::Command;

/// Ordered Linux screenshot backend preference based on `XDG_SESSION_TYPE`.
pub fn linux_capture_order(session_type: &str) -> &'static [&'static str] {
    if session_type.eq_ignore_ascii_case("wayland") {
        &["grim", "gnome-screenshot", "xdg-portal", "scrot", "import"]
    } else {
        &["scrot", "import", "gnome-screenshot", "grim", "xdg-portal"]
    }
}

/// Convert a `file://` URI returned by `xdg-desktop-portal` Screenshot into a local path.
pub fn parse_portal_screenshot_uri(uri: &str) -> Option<String> {
    let trimmed = uri.trim();
    let rest = trimmed.strip_prefix("file://")?;
    let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path_part.starts_with('/') {
        return None;
    }
    let bytes = path_part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn try_capture_xdg_portal(dest: &std::path::Path) -> bool {
    const SCRIPT: &str = r#"
import sys
try:
    import gi
    from gi.repository import Gio, GLib
except Exception:
    sys.exit(1)

loop = GLib.MainLoop()
result = {"uri": None}

bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)

def on_response(conn, sender, path, iface, signal, params, user_data):
    code, details = params.unpack()
    if code == 0 and "uri" in details:
        result["uri"] = details["uri"]
    loop.quit()

def on_timeout():
    loop.quit()
    return False

proxy = Gio.DBusProxy.new_sync(
    bus,
    Gio.DBusProxyFlags.NONE,
    None,
    "org.freedesktop.portal.Desktop",
    "/org/freedesktop/portal/desktop",
    "org.freedesktop.portal.Screenshot",
    None,
)

handle = proxy.call_sync(
    "Screenshot",
    GLib.Variant("(sa{sv})", ("", {"interactive": GLib.Variant("b", False)})),
    Gio.DBusCallFlags.NONE,
    5000,
    None,
).unpack()[0]

sub = bus.signal_subscribe(
    "org.freedesktop.portal.Desktop",
    "org.freedesktop.portal.Request",
    "Response",
    handle,
    None,
    Gio.DBusSignalFlags.NONE,
    on_response,
    None,
)
GLib.timeout_add(5000, on_timeout)
loop.run()
bus.signal_unsubscribe(sub)

if result["uri"]:
    print(result["uri"])
    sys.exit(0)
sys.exit(2)
"#;

    let Ok(output) = Command::new("python3").args(["-c", SCRIPT]).output() else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some(local_path) = parse_portal_screenshot_uri(&stdout) else {
        return false;
    };
    let copied = std::fs::copy(&local_path, dest).is_ok();
    let _ = std::fs::remove_file(&local_path);
    copied
}

#[cfg(all(unix, not(target_os = "macos")))]
fn query_x11_display_geometry() -> (u32, u32) {
    let Ok(output) = Command::new("xdotool").arg("getdisplaygeometry").output() else {
        return (1920, 1080);
    };
    if !output.status.success() {
        return (1920, 1080);
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut parts = text.split_whitespace();
    if let (Some(w), Some(h)) = (parts.next(), parts.next()) {
        if let (Ok(width), Ok(height)) = (w.parse::<u32>(), h.parse::<u32>()) {
            if width > 0 && height > 0 {
                return (width, height);
            }
        }
    }
    (1920, 1080)
}

/// Default host OS `GuiEngine` implementation.
///
/// - **macOS**: `screencapture` + AppleScript (`osascript`) + `pbcopy`/`pbpaste`
/// - **Windows**: PowerShell/.NET `System.Drawing` + `UIAutomationClient` + `SendInput`
/// - **Linux**: X11 (`scrot`/`import` + `xdotool`) and Wayland (`grim` / `gnome-screenshot` / `xdg-desktop-portal`)
#[derive(Default)]
pub struct LocalGuiEngine;

impl LocalGuiEngine {
    pub fn new() -> Self {
        Self
    }

    fn capture_png_bytes(&self) -> Result<Vec<u8>, GuiError> {
        let tmp = std::env::temp_dir().join(format!(
            "deskmesh-capture-{}.png",
            std::process::id()
        ));

        #[cfg(target_os = "macos")]
        {
            let status = Command::new("screencapture")
                .args(["-x", "-t", "png", tmp.to_str().unwrap_or("")])
                .status()
                .map_err(|err| GuiError::Unavailable(format!("screencapture: {err}")))?;
            if !status.success() {
                return Err(GuiError::Unavailable(
                    "screencapture failed (grant Screen Recording permission)".to_string(),
                ));
            }
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
            let order = linux_capture_order(&session_type);
            let tmp_str = tmp.to_str().unwrap_or("");
            let mut captured = false;

            for backend in order {
                let _ = std::fs::remove_file(&tmp);
                let ok = match *backend {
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
                    "xdg-portal" => try_capture_xdg_portal(&tmp),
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
                if ok && std::fs::metadata(&tmp).map(|m| m.len() > 0).unwrap_or(false) {
                    captured = true;
                    break;
                }
            }

            if !captured {
                return Err(GuiError::Unavailable(format!(
                    "no Linux capture backend succeeded (session={session_type:?}, tried={order:?})"
                )));
            }
        }

        #[cfg(target_os = "windows")]
        {
            let script = format!(
                "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
                 $b=[System.Windows.Forms.SystemInformation]::VirtualScreen; \
                 $bmp=New-Object System.Drawing.Bitmap $b.Width,$b.Height; \
                 $g=[System.Drawing.Graphics]::FromImage($bmp); \
                 $g.CopyFromScreen($b.Location,[System.Drawing.Point]::Empty,$b.Size); \
                 $bmp.Save('{}',[System.Drawing.Imaging.ImageFormat]::Png); \
                 $g.Dispose(); $bmp.Dispose()",
                tmp.display()
            );
            let status = Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .status()
                .map_err(|err| GuiError::Unavailable(format!("windows capture: {err}")))?;
            if !status.success() {
                return Err(GuiError::Unavailable("PowerShell screen capture failed".to_string()));
            }
        }

        let bytes = std::fs::read(&tmp)
            .map_err(|err| GuiError::ActionFailed(format!("read capture: {err}")))?;
        let _ = std::fs::remove_file(&tmp);
        Ok(bytes)
    }

    fn send_paste_hotkey(&self) -> Result<(), GuiError> {
        #[cfg(target_os = "macos")]
        {
            let status = Command::new("osascript")
                .args([
                    "-e",
                    "tell application \"System Events\" to keystroke \"v\" using command down",
                ])
                .status()
                .map_err(|err| GuiError::ActionFailed(format!("osascript paste: {err}")))?;
            if !status.success() {
                return Err(GuiError::ActionFailed(
                    "osascript paste failed (grant Accessibility permission)".to_string(),
                ));
            }
            return Ok(());
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let status = Command::new("xdotool")
                .args(["key", "ctrl+v"])
                .status()
                .map_err(|err| GuiError::ActionFailed(format!("xdotool paste: {err}")))?;
            if !status.success() {
                return Err(GuiError::ActionFailed("xdotool paste failed".to_string()));
            }
            return Ok(());
        }
        #[cfg(target_os = "windows")]
        {
            let status = Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait('^v')",
                ])
                .status()
                .map_err(|err| GuiError::ActionFailed(format!("SendKeys paste: {err}")))?;
            if !status.success() {
                return Err(GuiError::ActionFailed("SendKeys paste failed".to_string()));
            }
            Ok(())
        }
    }
}

#[async_trait::async_trait]
impl GuiEngine for LocalGuiEngine {
    async fn observe(
        &self,
        mode: ObserveMode,
        max_width: Option<u32>,
    ) -> Result<ScreenObservation, GuiError> {
        let engine = LocalGuiEngine::new();
        tokio::task::spawn_blocking(move || engine.observe_blocking(mode, max_width))
            .await
            .map_err(|err| GuiError::ActionFailed(format!("gui observe task join: {err}")))?
    }

    async fn perform(&self, action: UiAction) -> Result<(), GuiError> {
        let engine = LocalGuiEngine::new();
        tokio::task::spawn_blocking(move || engine.perform_blocking(action))
            .await
            .map_err(|err| GuiError::ActionFailed(format!("gui perform task join: {err}")))?
    }
}

impl LocalGuiEngine {
    fn observe_blocking(
        &self,
        mode: ObserveMode,
        max_width: Option<u32>,
    ) -> Result<ScreenObservation, GuiError> {
        let elements = Vec::new();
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

        let raw_png = self.capture_png_bytes()?;
        let (width, height, encoded_png) = downscale_and_encode_png(
            &raw_png,
            max_width,
            if matches!(mode, ObserveMode::TreeAndImage) && !elements.is_empty() {
                Some(&elements)
            } else {
                None
            },
        )?;

        Ok(ScreenObservation {
            width,
            height,
            image_base64: Some(encode_base64_png(&encoded_png)),
            elements,
            fallback_to_vision,
        })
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
            UiAction::Click { x, y, .. } => {
                let (Some(nx), Some(ny)) = (x, y) else {
                    return Err(GuiError::ActionFailed(
                        "click requires normalized x/y or a resolved element_id".to_string(),
                    ));
                };
                #[cfg(all(unix, not(target_os = "macos")))]
                {
                    let (w, h) = query_x11_display_geometry();
                    let (px, py) = crate::parsers::normalized_to_physical(nx, ny, w, h);
                    let status = Command::new("xdotool")
                        .args(["mousemove", &px.to_string(), &py.to_string(), "click", "1"])
                        .status()
                        .map_err(|err| GuiError::ActionFailed(format!("xdotool click: {err}")))?;
                    if !status.success() {
                        return Err(GuiError::ActionFailed("xdotool click failed".to_string()));
                    }
                    return Ok(());
                }
                #[cfg(not(all(unix, not(target_os = "macos"))))]
                {
                    let _ = (nx, ny);
                    Err(GuiError::Unavailable(
                        "direct OS pointer injection requires active desktop session helper".to_string(),
                    ))
                }
            }
            UiAction::Hotkey { keys } => {
                if keys.iter().any(|k| k.eq_ignore_ascii_case("v")) {
                    self.send_paste_hotkey()
                } else {
                    Err(GuiError::Unavailable(format!(
                        "hotkey {:?} not supported on current headless backend",
                        keys
                    )))
                }
            }
            UiAction::Drag { .. } => Err(GuiError::Unavailable(
                "drag action requires interactive desktop helper".to_string(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            parse_portal_screenshot_uri("file:///home/zhuwenq/Pictures/Shot%2001.png\n"),
            Some("/home/zhuwenq/Pictures/Shot 01.png".to_string())
        );
        assert_eq!(
            parse_portal_screenshot_uri("file://localhost/tmp/test.png"),
            Some("/tmp/test.png".to_string())
        );
        assert_eq!(parse_portal_screenshot_uri("https://example.com/a.png"), None);
    }
}
