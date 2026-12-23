use deskmesh_protocol::{CheckStatus, DeskMeshPaths, PlatformCheckItem};
use std::path::PathBuf;

/// Default location for persisted Linux Wayland `xdg-desktop-portal` restore tokens.
pub fn wayland_restore_token_path() -> PathBuf {
    DeskMeshPaths::wayland_restore_token_path()
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
}

#[cfg(target_os = "macos")]
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

/// Run lightweight, non-blocking platform environment readiness checks for the current host.
pub fn check_platform_environment() -> Vec<PlatformCheckItem> {
    let mut items = Vec::new();

    #[cfg(target_os = "macos")]
    {
        let screen_ok = unsafe { CGPreflightScreenCaptureAccess() };
        items.push(PlatformCheckItem {
            title: "macOS Screen Recording Permission".to_string(),
            detail: if screen_ok {
                "Granted for native ScreenCaptureKit / xcap capture.".to_string()
            } else {
                "Required for screen capture; grant in System Settings → Privacy & Security."
                    .to_string()
            },
            status: if screen_ok {
                CheckStatus::Ok
            } else {
                CheckStatus::ActionRequired
            },
        });

        let ax_ok = unsafe { AXIsProcessTrusted() };
        items.push(PlatformCheckItem {
            title: "macOS Accessibility Permission".to_string(),
            detail: if ax_ok {
                "Granted for synthetic pointer and keyboard input.".to_string()
            } else {
                "Required for UI element tree inspection and synthetic clicks/hotkeys.".to_string()
            },
            status: if ax_ok {
                CheckStatus::Ok
            } else {
                CheckStatus::ActionRequired
            },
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
        detail: "Native arboard Save → UTF-8 Write → Paste → Restore enabled.".to_string(),
        status: CheckStatus::Ok,
    });

    items
}
