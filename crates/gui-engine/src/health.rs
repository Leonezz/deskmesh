use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Health check severity shown in the Node view and diagnostics CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Warning,
    ActionRequired,
}

/// Single platform environment readiness check item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformCheckItem {
    pub title: String,
    pub detail: String,
    pub status: CheckStatus,
}

/// Default location for persisted Linux Wayland `xdg-desktop-portal` restore tokens.
pub fn wayland_restore_token_path() -> PathBuf {
    let base = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join(".deskmesh").join("wayland_portal_token")
}

/// Run lightweight, non-blocking platform environment readiness checks for the current host.
pub fn check_platform_environment() -> Vec<PlatformCheckItem> {
    let mut items = Vec::new();

    #[cfg(target_os = "macos")]
    {
        items.push(PlatformCheckItem {
            title: "macOS Screen Recording Permission".to_string(),
            detail: "Required by screencapture; grant in System Settings → Privacy & Security."
                .to_string(),
            status: CheckStatus::ActionRequired,
        });
        items.push(PlatformCheckItem {
            title: "macOS Accessibility Permission".to_string(),
            detail: "Required for UI element tree inspection and synthetic clicks/hotkeys."
                .to_string(),
            status: CheckStatus::ActionRequired,
        });
    }

    #[cfg(target_os = "linux")]
    {
        let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".to_string());
        if session.eq_ignore_ascii_case("x11") {
            let has_display = std::env::var("DISPLAY").is_ok();
            items.push(PlatformCheckItem {
                title: "Linux X11 Session".to_string(),
                detail: if has_display {
                    "X11 active with DISPLAY set (recommended).".to_string()
                } else {
                    "X11 session detected but DISPLAY is unset.".to_string()
                },
                status: if has_display {
                    CheckStatus::Ok
                } else {
                    CheckStatus::Warning
                },
            });
        } else if session.eq_ignore_ascii_case("wayland") {
            let token_exists = wayland_restore_token_path().exists();
            items.push(PlatformCheckItem {
                title: "Linux Wayland Portal Token".to_string(),
                detail: if token_exists {
                    "Persisted restore_token found.".to_string()
                } else {
                    "Wayland active without restore_token; switch to Xorg or approve Portal once."
                        .to_string()
                },
                status: if token_exists {
                    CheckStatus::Ok
                } else {
                    CheckStatus::Warning
                },
            });
        } else {
            items.push(PlatformCheckItem {
                title: "Linux Display Session".to_string(),
                detail: "Headless or unknown session; configure DISPLAY or Xvfb for GUI tests."
                    .to_string(),
                status: CheckStatus::Warning,
            });
        }
    }

    #[cfg(target_os = "windows")]
    {
        let session_name = std::env::var("SESSIONNAME").unwrap_or_else(|_| "Service/0".to_string());
        let interactive = !session_name.eq_ignore_ascii_case("Services")
            && !session_name.eq_ignore_ascii_case("Service/0");
        items.push(PlatformCheckItem {
            title: "Windows Desktop Session".to_string(),
            detail: if interactive {
                format!("Interactive session active ({session_name}).")
            } else {
                "Running in Session 0; start `deskmesh worker` in the user session for GUI control."
                    .to_string()
            },
            status: if interactive {
                CheckStatus::Ok
            } else {
                CheckStatus::Warning
            },
        });
        items.push(PlatformCheckItem {
            title: "Windows UAC / Secure Desktop".to_string(),
            detail: "Use silent installers via SSH/exec or run a split-privilege Desktop Worker."
                .to_string(),
            status: CheckStatus::Warning,
        });
    }

    items.push(PlatformCheckItem {
        title: "Clipboard-Safe Text Input".to_string(),
        detail: "Save → UTF-8 Write → Paste → Restore enabled to prevent IME garbling."
            .to_string(),
        status: CheckStatus::Ok,
    });

    items
}
