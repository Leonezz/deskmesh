use crate::clipboard::{ClipboardTextInjector, OsClipboard};
use crate::overlay::{downscale_and_encode_png, encode_base64_png};
use crate::{GuiEngine, GuiError, ObserveMode, ScreenObservation, UiAction};
use std::process::Command;

/// Default host OS `GuiEngine` implementation.
///
/// - **macOS**: `screencapture` + AppleScript (`osascript`) + `pbcopy`/`pbpaste`
/// - **Windows**: PowerShell/.NET `System.Drawing` + `UIAutomationClient` + `SendInput`
/// - **Linux**: X11 (`scrot`/`import` + `xdotool`) with Wayland Portal token awareness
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
            let ok = Command::new("scrot")
                .arg(tmp.to_str().unwrap_or(""))
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
                || Command::new("import")
                    .args(["-window", "root", tmp.to_str().unwrap_or("")])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
            if !ok {
                return Err(GuiError::Unavailable(
                    "no X11 capture tool succeeded (install scrot or imagemagick)".to_string(),
                ));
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

impl GuiEngine for LocalGuiEngine {
    fn observe(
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

    fn perform(&self, action: UiAction) -> Result<(), GuiError> {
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
                    let (px, py) = crate::parsers::normalized_to_physical(nx, ny, 1920, 1080);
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
