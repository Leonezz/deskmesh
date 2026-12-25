use deskmesh_protocol::{CheckFixAction, CheckStatus, DeskMeshPaths, PlatformCheckItem};
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::OnceLock;

/// Default location for persisted Linux Wayland `xdg-desktop-portal` restore tokens.
pub fn wayland_restore_token_path() -> PathBuf {
    DeskMeshPaths::wayland_restore_token_path()
}

/// Check whether an executable named `bin` exists in `PATH` (or common Unix user/Homebrew dirs).
pub fn command_in_path(bin: &str) -> bool {
    if bin.is_empty() {
        return false;
    }
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    #[cfg(unix)]
    let dirs: Vec<PathBuf> = {
        let mut dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            dirs.push(PathBuf::from(format!("{home}/.local/bin")));
        }
        dirs
    };
    #[cfg(not(unix))]
    let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();

    #[cfg(windows)]
    let exts: Vec<String> = {
        let pathext =
            std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".to_string());
        pathext
            .split(';')
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    };

    for dir in dirs {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return true;
        }
        #[cfg(windows)]
        {
            if candidate.extension().is_none() {
                for ext in &exts {
                    let with_ext = dir.join(format!("{bin}{ext}"));
                    if with_ext.is_file() {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Check whether the current process has elevated/administrator/root privileges.
pub fn is_current_process_elevated() -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::ffi::c_void;

        const TOKEN_QUERY: u32 = 0x0008;
        const TOKEN_ELEVATION_CLASS: u32 = 20;

        #[repr(C)]
        struct TokenElevation {
            token_is_elevated: u32,
        }

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut c_void;
            fn CloseHandle(handle: *mut c_void) -> i32;
        }

        #[link(name = "advapi32")]
        unsafe extern "system" {
            fn OpenProcessToken(
                process_handle: *mut c_void,
                desired_access: u32,
                token_handle: *mut *mut c_void,
            ) -> i32;
            fn GetTokenInformation(
                token_handle: *mut c_void,
                token_information_class: u32,
                token_information: *mut c_void,
                token_information_length: u32,
                return_length: *mut u32,
            ) -> i32;
        }

        unsafe {
            let mut token: *mut c_void = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let mut elevation = TokenElevation {
                token_is_elevated: 0,
            };
            let mut return_len: u32 = 0;
            let ok = GetTokenInformation(
                token,
                TOKEN_ELEVATION_CLASS,
                std::ptr::from_mut(&mut elevation).cast::<c_void>(),
                std::mem::size_of::<TokenElevation>() as u32,
                &mut return_len,
            );
            let _ = CloseHandle(token);
            ok != 0 && elevation.token_is_elevated != 0
        }
    }

    #[cfg(unix)]
    {
        static IS_ROOT: OnceLock<bool> = OnceLock::new();
        *IS_ROOT.get_or_init(|| {
            std::process::Command::new("id")
                .arg("-u")
                .output()
                .ok()
                .and_then(|o| {
                    o.status
                        .success()
                        .then(|| String::from_utf8_lossy(&o.stdout).trim() == "0")
                })
                .unwrap_or(false)
        })
    }
}

/// Check whether a named Windows service is currently in `SERVICE_RUNNING` state.
#[cfg(target_os = "windows")]
pub fn is_windows_service_running(name: &str) -> bool {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    const SC_MANAGER_CONNECT: u32 = 0x0001;
    const SERVICE_QUERY_STATUS: u32 = 0x0004;
    const SERVICE_RUNNING: u32 = 4;

    #[allow(dead_code)]
    #[repr(C)]
    #[derive(Default)]
    struct ServiceStatus {
        dw_service_type: u32,
        dw_current_state: u32,
        dw_controls_accepted: u32,
        dw_win32_exit_code: u32,
        dw_service_specific_exit_code: u32,
        dw_check_point: u32,
        dw_wait_hint: u32,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenSCManagerW(
            machine_name: *const u16,
            database_name: *const u16,
            desired_access: u32,
        ) -> *mut c_void;
        fn OpenServiceW(
            sc_manager: *mut c_void,
            service_name: *const u16,
            desired_access: u32,
        ) -> *mut c_void;
        fn QueryServiceStatus(service: *mut c_void, service_status: *mut ServiceStatus) -> i32;
        fn CloseServiceHandle(sc_object: *mut c_void) -> i32;
    }

    let wide_name: Vec<u16> = std::ffi::OsStr::new(name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return false;
        }
        let svc = OpenServiceW(scm, wide_name.as_ptr(), SERVICE_QUERY_STATUS);
        if svc.is_null() {
            let _ = CloseServiceHandle(scm);
            return false;
        }
        let mut status = ServiceStatus::default();
        let ok = QueryServiceStatus(svc, &mut status);
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        ok != 0 && status.dw_current_state == SERVICE_RUNNING
    }
}

/// Non-Windows stub returning `false`.
#[cfg(not(target_os = "windows"))]
pub fn is_windows_service_running(_name: &str) -> bool {
    false
}

/// Launch `exe` with optional `params` via Windows UAC elevation (`ShellExecuteW("runas")`).
#[cfg(target_os = "windows")]
pub fn spawn_elevated_windows(exe: &std::path::Path, params: Option<&str>) -> Result<(), String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    const SW_SHOWNORMAL: i32 = 1;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> *mut c_void;
    }

    let to_wide =
        |s: &std::ffi::OsStr| -> Vec<u16> { s.encode_wide().chain(std::iter::once(0)).collect() };
    let verb = to_wide(std::ffi::OsStr::new("runas"));
    let file = to_wide(exe.as_os_str());
    let params_wide = params.map(|p| to_wide(std::ffi::OsStr::new(p)));
    let params_ptr = params_wide
        .as_ref()
        .map_or(std::ptr::null(), |v| v.as_ptr());

    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params_ptr,
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = result as isize;
    if code <= 32 {
        Err(format!(
            "UAC elevation launch failed (ShellExecuteW={code})"
        ))
    } else {
        Ok(())
    }
}

/// Non-Windows stub returning an unsupported error.
#[cfg(not(target_os = "windows"))]
pub fn spawn_elevated_windows(_exe: &std::path::Path, _params: Option<&str>) -> Result<(), String> {
    Err("Windows UAC elevation is only supported on Windows".to_string())
}

/// Return whether a graphical display session is currently available on this host.
pub fn is_gui_available() -> bool {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        crate::uia::primary_screen_dimensions().is_some()
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return true;
        }
        !crate::platform::discover_linux_gui_env().is_empty()
    }
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[cfg(target_os = "macos")]
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: *const std::ffi::c_void;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const std::ffi::c_void) -> bool;
}

#[cfg(target_os = "macos")]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: *const std::ffi::c_void;
    fn CFDictionaryCreate(
        allocator: *const std::ffi::c_void,
        keys: *const *const std::ffi::c_void,
        values: *const *const std::ffi::c_void,
        num_values: isize,
        key_callbacks: *const std::ffi::c_void,
        value_callbacks: *const std::ffi::c_void,
    ) -> *const std::ffi::c_void;
    fn CFRelease(cf: *const std::ffi::c_void);
}

/// Check whether macOS Accessibility permission is granted without prompting.
pub fn is_macos_accessibility_trusted() -> bool {
    #[cfg(target_os = "macos")]
    {
        unsafe { AXIsProcessTrusted() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Trigger the macOS Screen Recording prompt and open System Settings to the matching pane.
pub fn request_macos_screen_recording_permission() {
    #[cfg(target_os = "macos")]
    {
        let _ = unsafe { CGRequestScreenCaptureAccess() };
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
            .spawn();
    }
}

/// Trigger the macOS Accessibility prompt and open System Settings to the matching pane.
pub fn request_macos_accessibility_permission() {
    #[cfg(target_os = "macos")]
    {
        unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let vals = [kCFBooleanTrue];
            let dict = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                vals.as_ptr(),
                1,
                std::ptr::null(),
                std::ptr::null(),
            );
            if !dict.is_null() {
                let _ = AXIsProcessTrustedWithOptions(dict);
                CFRelease(dict);
            }
        }
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
            .spawn();
    }
}

/// Check whether GNOME's `toolkit-accessibility` setting is enabled on Linux.
///
/// Returns `true` on non-GNOME desktops where the schema is absent or `gsettings` is unavailable.
pub fn is_linux_accessibility_enabled() -> bool {
    #[cfg(target_os = "linux")]
    {
        if !command_in_path("gsettings") {
            return true;
        }
        let mut cmd = std::process::Command::new("gsettings");
        cmd.args([
            "get",
            "org.gnome.desktop.interface",
            "toolkit-accessibility",
        ]);
        for (k, v) in crate::platform::discover_linux_gui_env() {
            cmd.env(k, v);
        }
        let Ok(output) = cmd.output() else {
            return true;
        };
        if !output.status.success() {
            return true;
        }
        String::from_utf8_lossy(&output.stdout).trim() != "false"
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Enable GNOME's `toolkit-accessibility` setting on Linux so GTK4/Qt/browser UI trees are exposed.
pub fn enable_linux_accessibility() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let mut cmd = std::process::Command::new("gsettings");
        cmd.args([
            "set",
            "org.gnome.desktop.interface",
            "toolkit-accessibility",
            "true",
        ]);
        for (k, v) in crate::platform::discover_linux_gui_env() {
            cmd.env(k, v);
        }
        let output = cmd
            .output()
            .map_err(|err| format!("Failed to run gsettings: {err}"))?;
        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(if stderr.trim().is_empty() {
                format!("gsettings exited with {}", output.status)
            } else {
                stderr.trim().to_string()
            })
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err("Linux accessibility toggle is only supported on Linux".to_string())
    }
}

/// Return whether a DeskMesh background node service appears installed/active on this host.
pub fn is_background_service_active() -> bool {
    #[cfg(target_os = "windows")]
    {
        is_windows_service_running("DeskMeshNode")
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var("HOME")
            .ok()
            .filter(|h| !h.is_empty())
            .is_some_and(|home| {
                PathBuf::from(home)
                    .join("Library/LaunchAgents/io.github.leonezz.deskmesh.node.plist")
                    .exists()
            })
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("systemctl")
            .args(["--user", "is-active", "--quiet", "deskmesh-node.service"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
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
            fix_action: (!screen_ok).then_some(CheckFixAction::RequestMacScreenRecording),
        });

        let ax_ok = is_macos_accessibility_trusted();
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
            fix_action: (!ax_ok).then_some(CheckFixAction::RequestMacAccessibility),
        });
    }

    #[cfg(target_os = "linux")]
    {
        let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".to_string());
        if session.eq_ignore_ascii_case("x11") {
            let has_display = std::env::var_os("DISPLAY").is_some()
                || crate::platform::discover_linux_gui_env()
                    .iter()
                    .any(|(k, _)| k == "DISPLAY");
            let mut missing = Vec::new();
            if !cfg!(feature = "linux-native-input") && !command_in_path("xdotool") {
                missing.push("xdotool");
            }
            if !cfg!(feature = "linux-xcap")
                && !["scrot", "gnome-screenshot", "import", "grim"]
                    .into_iter()
                    .any(command_in_path)
            {
                missing.push("scrot|gnome-screenshot|import|grim");
            }
            let ready = has_display && missing.is_empty();
            items.push(PlatformCheckItem {
                title: "Linux X11 Session".to_string(),
                detail: if !has_display {
                    "X11 session detected but DISPLAY is unset.".to_string()
                } else if !missing.is_empty() {
                    format!(
                        "Missing required GUI helper(s): {}. Install them to enable capture/input.",
                        missing.join(", ")
                    )
                } else {
                    "X11 active with DISPLAY and GUI helpers available.".to_string()
                },
                status: if ready {
                    CheckStatus::Ok
                } else {
                    CheckStatus::Warning
                },
                fix_action: None,
            });
        } else if session.eq_ignore_ascii_case("wayland") {
            let token_exists =
                crate::parsers::load_wayland_restore_token(&wayland_restore_token_path()).is_some();
            items.push(PlatformCheckItem {
                title: "Linux Wayland Portal Token".to_string(),
                detail: if token_exists {
                    "Portal screenshot authorization saved.".to_string()
                } else {
                    "Wayland active without saved Portal authorization; click Authorize or use Xorg."
                        .to_string()
                },
                status: if token_exists {
                    CheckStatus::Ok
                } else {
                    CheckStatus::ActionRequired
                },
                fix_action: (!token_exists).then_some(CheckFixAction::AuthorizeWaylandPortal),
            });
            if !cfg!(feature = "linux-native-input") {
                items.push(PlatformCheckItem {
                    title: "Linux Wayland Input".to_string(),
                    detail: "Default build uses xdotool, which only affects XWayland windows on Wayland; switch to Xorg for full input control.".to_string(),
                    status: CheckStatus::Warning,
                    fix_action: None,
                });
            }
        } else {
            items.push(PlatformCheckItem {
                title: "Linux Display Session".to_string(),
                detail: "Headless or unknown session; configure DISPLAY or Xvfb for GUI tests."
                    .to_string(),
                status: CheckStatus::Warning,
                fix_action: None,
            });
        }
        if session.eq_ignore_ascii_case("x11") || session.eq_ignore_ascii_case("wayland") {
            let a11y_ok = is_linux_accessibility_enabled();
            items.push(PlatformCheckItem {
                title: "Linux Desktop Accessibility (AT-SPI2)".to_string(),
                detail: if a11y_ok {
                    "AT-SPI2 accessibility bus is enabled for GTK4/Qt/browser UI trees.".to_string()
                } else {
                    "GNOME toolkit-accessibility is disabled; GTK4/Qt apps will not expose UI elements."
                        .to_string()
                },
                status: if a11y_ok {
                    CheckStatus::Ok
                } else {
                    CheckStatus::ActionRequired
                },
                fix_action: (!a11y_ok).then_some(CheckFixAction::EnableLinuxAccessibility),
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
            fix_action: None,
        });
        let elevated = is_current_process_elevated();
        let service_running = is_windows_service_running("DeskMeshNode");
        let priv_ok = elevated || service_running;
        items.push(PlatformCheckItem {
            title: "Windows UAC / Secure Desktop".to_string(),
            detail: if service_running {
                "SYSTEM background service DeskMeshNode is running; privileged installers work without UAC prompts."
                    .to_string()
            } else if elevated {
                "Running with Administrator privileges; elevated installers and service management are enabled."
                    .to_string()
            } else {
                "Standard user token (Medium integrity). Elevated installers and HKLM/Program Files changes are blocked by UAC."
                    .to_string()
            },
            status: if priv_ok {
                CheckStatus::Ok
            } else {
                CheckStatus::ActionRequired
            },
            fix_action: (!priv_ok).then_some(CheckFixAction::RelaunchElevatedWindows),
        });
    }

    let svc_ok = is_background_service_active();
    items.push(PlatformCheckItem {
        title: "Background Service".to_string(),
        detail: if svc_ok {
            "DeskMesh background node service is installed.".to_string()
        } else {
            "Not installed as a background service; stopping the desktop app stops the embedded node."
                .to_string()
        },
        status: if svc_ok {
            CheckStatus::Ok
        } else {
            CheckStatus::Warning
        },
        fix_action: (!svc_ok).then_some(CheckFixAction::InstallBackgroundService),
    });

    items.push(PlatformCheckItem {
        title: "Clipboard-Safe Text Input".to_string(),
        detail: "Native arboard Save → UTF-8 Write → Paste → Restore enabled.".to_string(),
        status: CheckStatus::Ok,
        fix_action: None,
    });

    items
}
