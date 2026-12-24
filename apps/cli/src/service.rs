use anyhow::Result;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use anyhow::bail;
use deskmesh_node::NodeConfig;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "macos")]
pub const MACOS_LAUNCHD_LABEL: &str = "io.github.leonezz.deskmesh.node";
#[cfg(target_os = "windows")]
pub const WINDOWS_SERVICE_NAME: &str = "DeskMeshNode";

/// Resolve the preferred `deskmesh` binary path for background service registration.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn preferred_cli_binary() -> Result<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    {
        // Prefer the signed .app bundle binary on macOS to preserve TCC grants.
        let bundled =
            std::path::PathBuf::from("/Applications/DeskMesh.app/Contents/MacOS/deskmesh");
        if bundled.is_file() {
            return Ok(bundled);
        }
    }
    Ok(std::env::current_exe()?)
}

/// Render the macOS LaunchAgent plist XML for `io.github.leonezz.deskmesh.node`.
#[cfg(any(target_os = "macos", test))]
pub fn render_macos_launch_agent_plist(cli_path: &str, node_name: &str, path_env: &str) -> String {
    fn xml_escape(raw: &str) -> String {
        raw.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
    let exe = xml_escape(cli_path);
    let name = xml_escape(node_name);
    let path = xml_escape(path_env);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>io.github.leonezz.deskmesh.node</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>node</string>
    <string>--name</string>
    <string>{name}</string>
    <string>--permission</string>
    <string>test-mode</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key>
    <string>{path}</string>
  </dict>
</dict>
</plist>
"#
    )
}

/// Render the Linux `systemd --user` unit file for `deskmesh-node.service`.
#[cfg(any(target_os = "linux", test))]
pub fn render_linux_systemd_unit(cli_path: &str) -> String {
    format!(
        "[Unit]\n\
         Description=DeskMesh Node Daemon (LAN tool node)\n\
         After=network-online.target graphical-session.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={cli_path} node --name %H --permission test-mode\n\
         Restart=always\n\
         RestartSec=3\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

/// Install and start the platform-native DeskMesh background node service.
pub fn install_service(elevate: bool) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        use anyhow::Context;
        use deskmesh_gui::{is_current_process_elevated, spawn_elevated_windows};
        use deskmesh_protocol::DeskMeshPaths;
        use std::fs;
        use std::process::Command;

        let exe = preferred_cli_binary()?;
        if !is_current_process_elevated() {
            if elevate {
                spawn_elevated_windows(&exe, Some("service install"))
                    .map_err(|err| anyhow::anyhow!(err))?;
                println!("Launched elevated installer prompt for DeskMeshNode service.");
                return Ok(());
            }
            bail!(
                "Administrator privileges are required to install the Windows service. \
                 Re-run from an elevated terminal or pass `--elevate`."
            );
        }

        let service_data_dir = DeskMeshPaths::system_service_node_data_dir();
        fs::create_dir_all(&service_data_dir).with_context(|| {
            format!(
                "failed to create service data directory {}",
                service_data_dir.display()
            )
        })?;

        // Migrate existing user identity/trust store so paired controllers remain trusted.
        let user_data_dir = DeskMeshPaths::node_data_dir();
        for fname in [
            "identity.cert.pem",
            "identity.key.pem",
            "trusted_peers.json",
        ] {
            let src = user_data_dir.join(fname);
            let dst = service_data_dir.join(fname);
            if src.is_file() && !dst.exists() {
                let _ = fs::copy(&src, &dst);
            }
        }

        let bin_path = format!(
            "\"{}\" node --service --data-dir \"{}\"",
            exe.display(),
            service_data_dir.display()
        );

        let exists = Command::new("sc.exe")
            .args(["query", WINDOWS_SERVICE_NAME])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

        if exists {
            let _ = Command::new("sc.exe")
                .args(["stop", WINDOWS_SERVICE_NAME])
                .status();
            let status = Command::new("sc.exe")
                .args([
                    "config",
                    WINDOWS_SERVICE_NAME,
                    "binPath=",
                    &bin_path,
                    "start=",
                    "auto",
                    "DisplayName=",
                    "DeskMesh Node Service",
                ])
                .status()
                .context("failed to invoke sc.exe config")?;
            if !status.success() {
                bail!("sc.exe config {WINDOWS_SERVICE_NAME} failed with status {status}");
            }
        } else {
            let status = Command::new("sc.exe")
                .args([
                    "create",
                    WINDOWS_SERVICE_NAME,
                    "binPath=",
                    &bin_path,
                    "start=",
                    "auto",
                    "DisplayName=",
                    "DeskMesh Node Service",
                ])
                .status()
                .context("failed to invoke sc.exe create")?;
            if !status.success() {
                bail!("sc.exe create {WINDOWS_SERVICE_NAME} failed with status {status}");
            }
        }

        let start_status = Command::new("sc.exe")
            .args(["start", WINDOWS_SERVICE_NAME])
            .status()
            .context("failed to invoke sc.exe start")?;
        if !start_status.success() {
            bail!("sc.exe start {WINDOWS_SERVICE_NAME} failed with status {start_status}");
        }

        // Register interactive desktop worker autostart so GUI control remains available.
        let worker_cmd = format!("\"{}\" worker", exe.display());
        let _ = Command::new("reg.exe")
            .args([
                "add",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "DeskMeshWorker",
                "/t",
                "REG_SZ",
                "/d",
                &worker_cmd,
                "/f",
            ])
            .status();

        println!(
            "Installed and started Windows service '{WINDOWS_SERVICE_NAME}' (data dir: {}).",
            service_data_dir.display()
        );
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        use anyhow::Context;
        use std::fs;
        use std::process::Command;

        let _ = elevate;
        let home = std::env::var("HOME").context("HOME is not set")?;
        let agents_dir = std::path::PathBuf::from(&home).join("Library/LaunchAgents");
        fs::create_dir_all(&agents_dir)?;
        let plist_path = agents_dir.join(format!("{MACOS_LAUNCHD_LABEL}.plist"));
        let exe = preferred_cli_binary()?;
        let hostname = Command::new("hostname")
            .arg("-s")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "mac-node".to_string());
        let path_env = deskmesh_exec::hydrated_path_env().unwrap_or_else(|| {
            "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin".to_string()
        });

        let plist =
            render_macos_launch_agent_plist(&exe.display().to_string(), &hostname, &path_env);
        fs::write(&plist_path, plist)?;

        let uid = Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "501".to_string());
        let domain = format!("gui/{uid}");
        let label = format!("{domain}/{MACOS_LAUNCHD_LABEL}");
        let _ = Command::new("launchctl").args(["bootout", &label]).status();
        let boot_status = Command::new("launchctl")
            .args(["bootstrap", &domain, &plist_path.display().to_string()])
            .status()
            .context("failed to invoke launchctl bootstrap")?;
        if !boot_status.success() {
            bail!("launchctl bootstrap failed with status {boot_status}");
        }
        let _ = Command::new("launchctl")
            .args(["kickstart", "-k", &label])
            .status();
        println!(
            "Installed and started macOS LaunchAgent '{MACOS_LAUNCHD_LABEL}' at {}.",
            plist_path.display()
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        use anyhow::Context;
        use std::fs;
        use std::process::Command;

        let _ = elevate;
        let home = std::env::var("HOME").context("HOME is not set")?;
        let unit_dir = std::path::PathBuf::from(&home).join(".config/systemd/user");
        fs::create_dir_all(&unit_dir)?;
        let unit_path = unit_dir.join("deskmesh-node.service");
        let exe = preferred_cli_binary()?;
        fs::write(
            &unit_path,
            render_linux_systemd_unit(&exe.display().to_string()),
        )?;

        let _ = Command::new("systemctl")
            .args([
                "--user",
                "import-environment",
                "DISPLAY",
                "WAYLAND_DISPLAY",
                "XAUTHORITY",
                "DBUS_SESSION_BUS_ADDRESS",
                "XDG_SESSION_TYPE",
            ])
            .status();
        let reload = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status()
            .context("failed to invoke systemctl --user daemon-reload")?;
        if !reload.success() {
            bail!("systemctl --user daemon-reload failed with status {reload}");
        }
        let enable = Command::new("systemctl")
            .args(["--user", "enable", "--now", "deskmesh-node.service"])
            .status()
            .context("failed to invoke systemctl --user enable --now deskmesh-node.service")?;
        if !enable.success() {
            bail!(
                "systemctl --user enable --now deskmesh-node.service failed with status {enable}"
            );
        }

        if let Ok(user) = std::env::var("USER")
            && !user.is_empty()
            && let Ok(out) = Command::new("loginctl")
                .args(["show-user", &user, "-p", "Linger"])
                .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            if text.contains("Linger=no") {
                println!(
                    "Tip: run `sudo loginctl enable-linger {user}` to keep the node online before login."
                );
            }
        }
        println!(
            "Installed and started systemd user service at {}.",
            unit_path.display()
        );
        Ok(())
    }
}

/// Uninstall the platform-native DeskMesh background node service.
pub fn uninstall_service() -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        use std::process::Command;

        if !deskmesh_gui::is_current_process_elevated() {
            bail!("Administrator privileges are required to uninstall the Windows service.");
        }
        let _ = Command::new("sc.exe")
            .args(["stop", WINDOWS_SERVICE_NAME])
            .status();
        let status = Command::new("sc.exe")
            .args(["delete", WINDOWS_SERVICE_NAME])
            .status()?;
        let _ = Command::new("reg.exe")
            .args([
                "delete",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "DeskMeshWorker",
                "/f",
            ])
            .status();
        if !status.success() {
            bail!("sc.exe delete {WINDOWS_SERVICE_NAME} failed with status {status}");
        }
        println!("Uninstalled Windows service '{WINDOWS_SERVICE_NAME}'.");
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        use anyhow::Context;
        use std::fs;
        use std::process::Command;

        let home = std::env::var("HOME").context("HOME is not set")?;
        let plist_path = std::path::PathBuf::from(&home)
            .join("Library/LaunchAgents")
            .join(format!("{MACOS_LAUNCHD_LABEL}.plist"));
        let uid = Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "501".to_string());
        let label = format!("gui/{uid}/{MACOS_LAUNCHD_LABEL}");
        let _ = Command::new("launchctl").args(["bootout", &label]).status();
        if plist_path.exists() {
            fs::remove_file(&plist_path)?;
        }
        println!("Uninstalled macOS LaunchAgent '{MACOS_LAUNCHD_LABEL}'.");
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        use anyhow::Context;
        use std::fs;
        use std::process::Command;

        let home = std::env::var("HOME").context("HOME is not set")?;
        let unit_path =
            std::path::PathBuf::from(&home).join(".config/systemd/user/deskmesh-node.service");
        let _ = Command::new("systemctl")
            .args(["--user", "disable", "--now", "deskmesh-node.service"])
            .status();
        if unit_path.exists() {
            fs::remove_file(&unit_path)?;
        }
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
        println!("Uninstalled systemd user service 'deskmesh-node.service'.");
        Ok(())
    }
}

/// Run `NodeService` under the Windows Service Control Manager (SCM) lifecycle.
#[cfg(target_os = "windows")]
pub fn run_windows_service_host(config: NodeConfig, ipc_path: String) -> Result<()> {
    use deskmesh_node::{DelegatedGuiEngine, NodeService};
    use deskmesh_transport::default_worker_ipc_path;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::{Arc, OnceLock};

    const SERVICE_WIN32_OWN_PROCESS: u32 = 0x0000_0010;
    const SERVICE_START_PENDING: u32 = 2;
    const SERVICE_RUNNING: u32 = 4;
    const SERVICE_STOP_PENDING: u32 = 3;
    const SERVICE_STOPPED: u32 = 1;
    const SERVICE_ACCEPT_STOP: u32 = 0x0000_0001;
    const SERVICE_ACCEPT_SHUTDOWN: u32 = 0x0000_0004;
    const SERVICE_CONTROL_STOP: u32 = 1;
    const SERVICE_CONTROL_SHUTDOWN: u32 = 5;
    const NO_ERROR: u32 = 0;
    const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;

    #[allow(dead_code)]
    #[repr(C)]
    struct ServiceStatus {
        dw_service_type: u32,
        dw_current_state: u32,
        dw_controls_accepted: u32,
        dw_win32_exit_code: u32,
        dw_service_specific_exit_code: u32,
        dw_check_point: u32,
        dw_wait_hint: u32,
    }

    #[allow(dead_code)]
    #[repr(C)]
    struct ServiceTableEntryW {
        lp_service_name: *const u16,
        lp_service_proc: Option<unsafe extern "system" fn(u32, *mut *mut u16)>,
    }

    type HandlerExFn = Option<unsafe extern "system" fn(u32, u32, *mut c_void, *mut c_void) -> u32>;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn StartServiceCtrlDispatcherW(service_start_table: *const ServiceTableEntryW) -> i32;
        fn RegisterServiceCtrlHandlerExW(
            service_name: *const u16,
            handler_proc: HandlerExFn,
            context: *mut c_void,
        ) -> *mut c_void;
        fn SetServiceStatus(
            service_status_handle: *mut c_void,
            status: *const ServiceStatus,
        ) -> i32;
    }

    struct ServiceState {
        config: NodeConfig,
        ipc_path: String,
        cancel: CancellationToken,
    }

    static STATE: OnceLock<ServiceState> = OnceLock::new();
    static STATUS_HANDLE: std::sync::atomic::AtomicPtr<c_void> =
        std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

    fn set_state(current_state: u32, controls_accepted: u32, exit_code: u32) {
        let handle = STATUS_HANDLE.load(std::sync::atomic::Ordering::SeqCst);
        if handle.is_null() {
            return;
        }
        let status = ServiceStatus {
            dw_service_type: SERVICE_WIN32_OWN_PROCESS,
            dw_current_state: current_state,
            dw_controls_accepted: controls_accepted,
            dw_win32_exit_code: exit_code,
            dw_service_specific_exit_code: 0,
            dw_check_point: 0,
            dw_wait_hint: 5000,
        };
        unsafe {
            let _ = SetServiceStatus(handle, &status);
        }
    }

    unsafe extern "system" fn ctrl_handler(
        control: u32,
        _event_type: u32,
        _event_data: *mut c_void,
        _context: *mut c_void,
    ) -> u32 {
        match control {
            SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
                set_state(SERVICE_STOP_PENDING, 0, NO_ERROR);
                if let Some(state) = STATE.get() {
                    state.cancel.cancel();
                }
                NO_ERROR
            }
            _ => ERROR_CALL_NOT_IMPLEMENTED,
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
        let wide_name: Vec<u16> = std::ffi::OsStr::new(WINDOWS_SERVICE_NAME)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            RegisterServiceCtrlHandlerExW(
                wide_name.as_ptr(),
                Some(ctrl_handler),
                std::ptr::null_mut(),
            )
        };
        if handle.is_null() {
            return;
        }
        STATUS_HANDLE.store(handle, std::sync::atomic::Ordering::SeqCst);
        set_state(SERVICE_START_PENDING, 0, NO_ERROR);

        let Some(state) = STATE.get() else {
            set_state(SERVICE_STOPPED, 0, 1);
            return;
        };

        let rt = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(_) => {
                set_state(SERVICE_STOPPED, 0, 1);
                return;
            }
        };

        let gui = Arc::new(DelegatedGuiEngine::new(default_worker_ipc_path()));
        let result = rt.block_on(async {
            let service = Arc::new(NodeService::start_with_gui(state.config.clone(), gui)?);
            set_state(
                SERVICE_RUNNING,
                SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
                NO_ERROR,
            );
            let ipc_svc = service.clone();
            let ipc_cancel = state.cancel.clone();
            let ipc_path = state.ipc_path.clone();
            let ipc_task =
                tokio::spawn(async move { ipc_svc.run_local_ipc(&ipc_path, ipc_cancel).await });
            service.run(state.cancel.clone()).await;
            service.shutdown();
            let _ = ipc_task.await;
            Ok::<(), deskmesh_node::NodeError>(())
        });

        let exit_code = if result.is_ok() { NO_ERROR } else { 1 };
        set_state(SERVICE_STOPPED, 0, exit_code);
    }

    let _ = STATE.set(ServiceState {
        config,
        ipc_path,
        cancel: CancellationToken::new(),
    });

    let wide_name: Vec<u16> = std::ffi::OsStr::new(WINDOWS_SERVICE_NAME)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let table = [
        ServiceTableEntryW {
            lp_service_name: wide_name.as_ptr(),
            lp_service_proc: Some(service_main),
        },
        ServiceTableEntryW {
            lp_service_name: std::ptr::null(),
            lp_service_proc: None,
        },
    ];
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok == 0 {
        bail!(
            "failed to connect to Windows SCM (StartServiceCtrlDispatcherW). \
             Run `deskmesh node` without `--service` for interactive console mode."
        );
    }
    Ok(())
}

/// Non-Windows stub returning an error if `--service` is passed on Unix.
#[cfg(not(target_os = "windows"))]
pub fn run_windows_service_host(_config: NodeConfig, _ipc_path: String) -> Result<()> {
    let _ = CancellationToken::new();
    bail!("--service SCM host mode is only supported on Windows")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_launch_agent_plist_uses_canonical_label_and_escapes_xml() {
        let plist = render_macos_launch_agent_plist(
            "/Applications/DeskMesh.app/Contents/MacOS/deskmesh",
            "mac&mini",
            "/opt/homebrew/bin:/usr/bin",
        );
        assert!(plist.contains("io.github.leonezz.deskmesh.node"));
        assert!(!plist.contains("com.deskmesh.node"));
        assert!(plist.contains("mac&amp;mini"));
        assert!(plist.contains("/opt/homebrew/bin:/usr/bin"));
    }

    #[test]
    fn linux_systemd_unit_renders_exec_start() {
        let unit = render_linux_systemd_unit("/usr/bin/deskmesh");
        assert!(unit.contains("ExecStart=/usr/bin/deskmesh node --name %H --permission test-mode"));
        assert!(unit.contains("WantedBy=default.target"));
    }
}
