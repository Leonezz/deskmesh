use crate::UiElement;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
use std::process::{Command, Stdio};
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
use std::time::{Duration, Instant};

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);

/// Return the primary monitor's pixel dimensions `(width, height)`, if a display is available.
pub fn primary_screen_dimensions() -> Option<(u32, u32)> {
    #[cfg(any(target_os = "macos", target_os = "windows", feature = "linux-xcap"))]
    {
        let monitors = xcap::Monitor::all().ok()?;
        let monitor = monitors
            .iter()
            .find(|m| m.is_primary().unwrap_or(false))
            .or_else(|| monitors.first())?;
        let w = monitor.width().ok()?;
        let h = monitor.height().ok()?;
        (w > 0 && h > 0).then_some((w, h))
    }

    #[cfg(all(target_os = "linux", not(feature = "linux-xcap")))]
    {
        let env_pairs = crate::platform::discover_linux_gui_env();
        let has_display = env_pairs
            .iter()
            .any(|(k, _)| k == "DISPLAY" || k == "WAYLAND_DISPLAY")
            || std::env::var_os("DISPLAY").is_some()
            || std::env::var_os("WAYLAND_DISPLAY").is_some();
        if has_display && crate::health::command_in_path("xdotool") {
            let mut cmd = Command::new("xdotool");
            cmd.arg("getdisplaygeometry");
            for (k, v) in &env_pairs {
                cmd.env(k, v);
            }
            if let Ok(output) = run_command_bounded(&mut cmd, Duration::from_millis(800))
                && !output.is_empty()
            {
                let mut parts = output.split_whitespace();
                if let (Some(w), Some(h)) = (parts.next(), parts.next())
                    && let (Ok(width), Ok(height)) = (w.parse::<u32>(), h.parse::<u32>())
                    && width > 0
                    && height > 0
                {
                    return Some((width, height));
                }
            }
        }
        None
    }
}

/// Format the primary monitor's resolution as `"WxH"`, if available.
pub fn primary_display_resolution() -> Option<String> {
    primary_screen_dimensions().map(|(w, h)| format!("{w}x{h}"))
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn run_command_bounded(cmd: &mut Command, timeout: Duration) -> Result<String, ()> {
    use std::io::Read;

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|_| ())?;
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(mut pipe) = stdout.take() {
            let _ = pipe.read_to_string(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let success = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(());
            }
        }
    };

    let out = reader.join().unwrap_or_default();
    if success { Ok(out) } else { Err(()) }
}

/// Collect interactive accessibility UI elements from the active window with a strict timeout.
///
/// Returns an empty list cleanly whenever accessibility permission is missing, no desktop
/// session is active, or the native probe times out so callers can fall back to vision.
pub fn collect_accessibility_elements(screen_w: u32, screen_h: u32) -> Vec<UiElement> {
    if screen_w == 0 || screen_h == 0 {
        return Vec::new();
    }

    #[cfg(target_os = "windows")]
    {
        use base64::Engine as _;

        let script = r#"
$ProgressPreference = 'SilentlyContinue'
try {
  [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
  Add-Type -AssemblyName UIAutomationClient -ErrorAction Stop
  Add-Type -AssemblyName UIAutomationTypes -ErrorAction Stop
  Add-Type -MemberDefinition '[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow(); [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value); [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();' -Name 'Win32Fg' -Namespace 'DeskMesh' -ErrorAction SilentlyContinue
  try { if (-not [DeskMesh.Win32Fg]::SetProcessDpiAwarenessContext([IntPtr](-4))) { [void][DeskMesh.Win32Fg]::SetProcessDPIAware() } } catch {}
  $hwnd = [DeskMesh.Win32Fg]::GetForegroundWindow()
  $root = if ($hwnd -ne [IntPtr]::Zero) {
    [System.Windows.Automation.AutomationElement]::FromHandle($hwnd)
  } else {
    [System.Windows.Automation.AutomationElement]::RootElement
  }
  if ($null -eq $root) { '[]'; exit 0 }
  $types = @(
    [System.Windows.Automation.ControlType]::Button,
    [System.Windows.Automation.ControlType]::Edit,
    [System.Windows.Automation.ControlType]::CheckBox,
    [System.Windows.Automation.ControlType]::RadioButton,
    [System.Windows.Automation.ControlType]::ComboBox,
    [System.Windows.Automation.ControlType]::MenuItem,
    [System.Windows.Automation.ControlType]::TabItem,
    [System.Windows.Automation.ControlType]::Hyperlink,
    [System.Windows.Automation.ControlType]::ListItem
  )
  $conds = foreach ($t in $types) {
    New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, $t)
  }
  $orCond = New-Object System.Windows.Automation.OrCondition($conds)
  $found = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $orCond)
  $items = New-Object System.Collections.Generic.List[object]
  for ($i = 0; $i -lt $found.Count -and $items.Count -lt 80; $i++) {
    $el = $found.Item($i)
    $cur = $el.Current
    if ($cur.IsOffscreen) { continue }
    $r = $cur.BoundingRectangle
    if ([double]::IsInfinity($r.Width) -or [double]::IsInfinity($r.Height) -or $r.Width -le 0 -or $r.Height -le 0) { continue }
    $role = ($cur.ControlType.ProgrammaticName -replace '^ControlType\.', '').ToLowerInvariant()
    $items.Add([PSCustomObject]@{
      role = $role
      name = if ($cur.Name) { [string]$cur.Name } else { '' }
      x = [double]$r.X
      y = [double]$r.Y
      w = [double]$r.Width
      h = [double]$r.Height
      enabled = [bool]$cur.IsEnabled
    })
  }
  if ($items.Count -eq 0) {
    '[]'
  } elseif ($items.Count -eq 1) {
    '[' + ($items[0] | ConvertTo-Json -Compress) + ']'
  } else {
    $items | ConvertTo-Json -Compress
  }
} catch {
  '[]'
}
"#;
        let mut utf16le = Vec::with_capacity(script.len() * 2);
        for unit in script.encode_utf16() {
            utf16le.extend_from_slice(&unit.to_le_bytes());
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(utf16le);
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-OutputFormat",
            "Text",
            "-EncodedCommand",
            &encoded,
        ]);
        run_command_bounded(&mut cmd, PROBE_TIMEOUT)
            .ok()
            .and_then(|raw| {
                crate::parsers::parse_windows_uia_json(raw.trim(), screen_w, screen_h).ok()
            })
            .unwrap_or_default()
    }

    #[cfg(target_os = "macos")]
    {
        if !crate::health::is_macos_accessibility_trusted() {
            return Vec::new();
        }
        let jxa = r#"
function run() {
  var results = [];
  var maxItems = 80;
  var interesting = {
    AXButton: "button",
    AXTextField: "edit",
    AXTextArea: "edit",
    AXCheckBox: "checkbox",
    AXRadioButton: "radiobutton",
    AXPopUpButton: "combobox",
    AXComboBox: "combobox",
    AXMenuItem: "menuitem",
    AXTab: "tabitem",
    AXLink: "hyperlink"
  };
  try {
    var se = Application("System Events");
    var procs = se.processes.whose({ frontmost: true })();
    if (!procs || procs.length === 0) return "[]";
    var proc = procs[0];
    var wins = proc.windows();
    if (!wins || wins.length === 0) return "[]";
    var stack = [{ el: wins[0], depth: 0 }];
    while (stack.length > 0 && results.length < maxItems) {
      var cur = stack.pop();
      var el = cur.el;
      var depth = cur.depth;
      if (depth > 8) continue;
      var role = "";
      try { role = String(el.role() || ""); } catch (e) {}
      if (interesting[role]) {
        try {
          var pos = el.position();
          var size = el.size();
          if (pos && size && size[0] > 0 && size[1] > 0) {
            var title = "";
            try { title = String(el.title() || el.description() || ""); } catch (e) {}
            var enabled = true;
            try { enabled = Boolean(el.enabled()); } catch (e) {}
            results.push({
              role: interesting[role],
              name: title,
              x: pos[0],
              y: pos[1],
              w: size[0],
              h: size[1],
              enabled: enabled
            });
          }
        } catch (e) {}
      }
      if (depth < 8) {
        try {
          var children = el.uiElements();
          for (var i = Math.min(children.length, 40) - 1; i >= 0; i--) {
            stack.push({ el: children[i], depth: depth + 1 });
          }
        } catch (e) {}
      }
    }
  } catch (e) {}
  return JSON.stringify(results);
}
"#;
        let mut cmd = Command::new("/usr/bin/osascript");
        cmd.args(["-l", "JavaScript", "-e", jxa]);
        run_command_bounded(&mut cmd, PROBE_TIMEOUT)
            .ok()
            .and_then(|raw| {
                crate::parsers::parse_windows_uia_json(raw.trim(), screen_w, screen_h).ok()
            })
            .unwrap_or_default()
    }

    #[cfg(target_os = "linux")]
    {
        if !crate::health::command_in_path("python3") {
            return Vec::new();
        }
        let script = r#"
import json
try:
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi
except Exception:
    print("[]")
    raise SystemExit(0)

ROLES = {
    "push button": "button",
    "toggle button": "button",
    "button": "button",
    "text": "edit",
    "entry": "edit",
    "password text": "edit",
    "check box": "checkbox",
    "radio button": "radiobutton",
    "combo box": "combobox",
    "menu item": "menuitem",
    "page tab": "tabitem",
    "link": "hyperlink",
    "list item": "listitem",
}

SHELL_APPS = {"mutter-x11-frames", "gnome-shell", "gjs"}

def find_active_window():
    desktop = Atspi.get_desktop(0)
    active_title = None
    real_showing = []
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        if app is None:
            continue
        app_name = app.get_name() or ""
        is_shell = app_name in SHELL_APPS
        for j in range(app.get_child_count()):
            win = app.get_child_at_index(j)
            if win is None:
                continue
            try:
                state = win.get_state_set()
                is_active = bool(state and state.contains(Atspi.StateType.ACTIVE))
                is_showing = bool(state and state.contains(Atspi.StateType.SHOWING))
                win_name = win.get_name() or ""
                if is_active:
                    if not is_shell:
                        return win
                    if win_name and active_title is None:
                        active_title = win_name
                if not is_shell and is_showing:
                    real_showing.append((win_name, win))
            except Exception:
                pass
    if active_title:
        for win_name, win in real_showing:
            if win_name == active_title:
                return win
    return None

out = []
win = find_active_window()
if win is not None:
    stack = [(win, 0)]
    while stack and len(out) < 80:
        el, depth = stack.pop()
        if depth > 12 or el is None:
            continue
        try:
            role_name = el.get_role_name()
            if role_name in ROLES:
                comp = el.get_component_iface()
                if comp is not None:
                    ext = comp.get_extents(Atspi.CoordType.SCREEN)
                    if ext.width > 0 and ext.height > 0:
                        state = el.get_state_set()
                        enabled = True if state is None else state.contains(Atspi.StateType.ENABLED)
                        out.append({
                            "role": ROLES[role_name],
                            "name": el.get_name() or "",
                            "x": float(ext.x),
                            "y": float(ext.y),
                            "w": float(ext.width),
                            "h": float(ext.height),
                            "enabled": bool(enabled),
                        })
        except Exception:
            pass
        if depth < 12:
            try:
                count = min(el.get_child_count(), 40)
                for idx in range(count - 1, -1, -1):
                    stack.append((el.get_child_at_index(idx), depth + 1))
            except Exception:
                pass
print(json.dumps(out))
"#;
        let mut cmd = Command::new("python3");
        cmd.args(["-c", script]);
        for (k, v) in crate::platform::discover_linux_gui_env() {
            cmd.env(k, v);
        }
        run_command_bounded(&mut cmd, PROBE_TIMEOUT)
            .ok()
            .and_then(|raw| {
                crate::parsers::parse_linux_atspi_json(raw.trim(), screen_w, screen_h).ok()
            })
            .unwrap_or_default()
    }
}
