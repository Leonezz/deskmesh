use crate::GuiError;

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

/// Native OS clipboard adapter backed by `arboard` (no external shell commands).
#[derive(Default)]
pub struct OsClipboard;

impl ClipboardBackend for OsClipboard {
    fn get_text(&mut self) -> Result<String, GuiError> {
        let mut clipboard = arboard::Clipboard::new()
            .map_err(|err| GuiError::Unavailable(format!("open clipboard: {err}")))?;
        clipboard
            .get_text()
            .map_err(|err| GuiError::ActionFailed(format!("read clipboard: {err}")))
    }

    fn set_text(&mut self, text: &str) -> Result<(), GuiError> {
        let mut clipboard = arboard::Clipboard::new()
            .map_err(|err| GuiError::Unavailable(format!("open clipboard: {err}")))?;
        clipboard
            .set_text(text.to_string())
            .map_err(|err| GuiError::ActionFailed(format!("write clipboard: {err}")))
    }
}
