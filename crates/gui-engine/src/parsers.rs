use crate::{GuiError, NormalizedRect, UiElement};
use serde::Deserialize;
use std::fs;
use std::path::Path;

/// Convert normalized `[0.0, 1.0]` coordinates into physical screen pixel coordinates.
pub fn normalized_to_physical(x: f32, y: f32, screen_w: u32, screen_h: u32) -> (i32, i32) {
    let px = (x.clamp(0.0, 1.0) * screen_w as f32).round() as i32;
    let py = (y.clamp(0.0, 1.0) * screen_h as f32).round() as i32;
    (px, py)
}

#[derive(Debug, Deserialize)]
struct RawUiaNode {
    #[serde(default)]
    role: String,
    #[serde(default)]
    name: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    #[serde(default = "default_enabled")]
    enabled: bool,
}

fn default_enabled() -> bool {
    true
}

/// Parse JSON output emitted by the Windows `UIAutomationClient` PowerShell probe into `UiElement`s.
pub fn parse_windows_uia_json(
    json: &str,
    screen_w: u32,
    screen_h: u32,
) -> Result<Vec<UiElement>, GuiError> {
    if screen_w == 0 || screen_h == 0 {
        return Err(GuiError::ActionFailed("invalid screen dimensions".to_string()));
    }
    let nodes: Vec<RawUiaNode> = serde_json::from_str(json)
        .map_err(|err| GuiError::ActionFailed(format!("parse Windows UIA JSON: {err}")))?;

    Ok(nodes
        .into_iter()
        .enumerate()
        .filter_map(|(i, n)| {
            let rect = NormalizedRect {
                x: (n.x / screen_w as f32).clamp(0.0, 1.0),
                y: (n.y / screen_h as f32).clamp(0.0, 1.0),
                width: (n.w / screen_w as f32).clamp(0.0, 1.0),
                height: (n.h / screen_h as f32).clamp(0.0, 1.0),
            };
            if rect.width <= 0.0 || rect.height <= 0.0 || !rect.is_valid() {
                return None;
            }
            Some(UiElement {
                id: (i + 1) as u32,
                role: if n.role.is_empty() {
                    "control".to_string()
                } else {
                    n.role
                },
                label: n.name,
                rect,
                enabled: n.enabled,
            })
        })
        .collect())
}

/// Parse JSON output emitted by the Linux AT-SPI2 / accessibility probe into `UiElement`s.
pub fn parse_linux_atspi_json(
    json: &str,
    screen_w: u32,
    screen_h: u32,
) -> Result<Vec<UiElement>, GuiError> {
    parse_windows_uia_json(json, screen_w, screen_h)
}

/// Persist a Wayland `xdg-desktop-portal` `restore_token` to disk atomically.
pub fn save_wayland_restore_token(path: &Path, token: &str) -> Result<(), GuiError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|err| GuiError::ActionFailed(format!("mkdir {}: {err}", parent.display())))?;
        }
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, token.trim())
        .map_err(|err| GuiError::ActionFailed(format!("write token: {err}")))?;
    fs::rename(&tmp, path)
        .map_err(|err| GuiError::ActionFailed(format!("rename token: {err}")))?;
    Ok(())
}

/// Load a previously persisted Wayland `xdg-desktop-portal` `restore_token`.
pub fn load_wayland_restore_token(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}
