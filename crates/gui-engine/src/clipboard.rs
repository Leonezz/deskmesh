use crate::GuiError;
use std::io::Write;
use std::process::{Command, Stdio};

/// Abstract clipboard interface so clipboard-safe text injection can be unit-tested.
pub trait ClipboardBackend {
    fn get_text(&mut self) -> Result<String, GuiError>;
    fn set_text(&mut self, text: &str) -> Result<(), GuiError>;
}

/// Clipboard injector that saves clipboard contents, writes UTF-8 text, invokes paste hotkey,
/// and restores the original clipboard contents — avoiding IME candidate-box garbling.
pub struct ClipboardTextInjector;

impl ClipboardTextInjector {
    pub fn type_via_clipboard<C, F>(
        clipboard: &mut C,
        mut send_paste_hotkey: F,
        text: &str,
    ) -> Result<(), GuiError>
    where
        C: ClipboardBackend,
        F: FnMut() -> Result<(), GuiError>,
    {
        let previous = clipboard.get_text().ok();
        clipboard.set_text(text)?;
        let paste_res = send_paste_hotkey();
        if let Some(old) = previous {
            let _ = clipboard.set_text(&old);
        }
        paste_res
    }
}

/// Native OS clipboard adapter backed by standard platform utilities (`pbcopy`/`pbpaste`,
/// PowerShell clipboard cmdlets, `wl-copy`/`wl-paste` or `xclip`).
#[derive(Default)]
pub struct OsClipboard;

impl ClipboardBackend for OsClipboard {
    fn get_text(&mut self) -> Result<String, GuiError> {
        #[cfg(target_os = "macos")]
        {
            let out = Command::new("pbpaste")
                .output()
                .map_err(|err| GuiError::ActionFailed(format!("pbpaste: {err}")))?;
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        #[cfg(target_os = "windows")]
        {
            let out = Command::new("powershell")
                .args(["-NoProfile", "-Command", "Get-Clipboard -Raw"])
                .output()
                .map_err(|err| GuiError::ActionFailed(format!("Get-Clipboard: {err}")))?;
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let out = Command::new("wl-paste")
                .arg("--no-newline")
                .output()
                .or_else(|_| {
                    Command::new("xclip")
                        .args(["-selection", "clipboard", "-o"])
                        .output()
                })
                .map_err(|err| GuiError::ActionFailed(format!("clipboard read: {err}")))?;
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        }
    }

    fn set_text(&mut self, text: &str) -> Result<(), GuiError> {
        #[cfg(target_os = "macos")]
        let mut child = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|err| GuiError::ActionFailed(format!("pbcopy: {err}")))?;
        #[cfg(target_os = "windows")]
        let mut child = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "$input | Set-Clipboard",
            ])
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|err| GuiError::ActionFailed(format!("Set-Clipboard: {err}")))?;
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut child = Command::new("wl-copy")
            .stdin(Stdio::piped())
            .spawn()
            .or_else(|_| {
                Command::new("xclip")
                    .args(["-selection", "clipboard"])
                    .stdin(Stdio::piped())
                    .spawn()
            })
            .map_err(|err| GuiError::ActionFailed(format!("clipboard write: {err}")))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|err| GuiError::ActionFailed(format!("clipboard stdin: {err}")))?;
        }
        let _ = child.wait();
        Ok(())
    }
}
