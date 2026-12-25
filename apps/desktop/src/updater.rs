use crate::app::Language;
use deskmesh_transport::hash_file_sync;
#[cfg(any(unix, test))]
use flate2::read::GzDecoder;
use serde_json::Value;
#[cfg(any(unix, test))]
use std::fs::File;
#[cfg(any(unix, windows, test))]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
#[cfg(any(unix, test))]
use tar::Archive;
use tempfile::NamedTempFile;
use tokio::io::AsyncWriteExt;
#[cfg(any(windows, test))]
use zip::ZipArchive;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_GITHUB_REPO: &str = "Leonezz/deskmesh";

/// Linux distribution packaging family used to choose the best release asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum LinuxPkgFormat {
    Deb,
    Rpm,
    TarGz,
}

/// Detected installation layout of the running `deskmesh-desktop` binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallKind {
    MacAppBundle {
        app_dir: PathBuf,
        exe_path: PathBuf,
    },
    LinuxAppImage {
        appimage_path: PathBuf,
    },
    LinuxSystemPackage {
        exe_path: PathBuf,
        format: LinuxPkgFormat,
    },
    WindowsMsi {
        exe_path: PathBuf,
    },
    StandaloneBinary {
        exe_path: PathBuf,
    },
}

impl InstallKind {
    pub fn label(&self, lang: Language) -> &'static str {
        match self {
            Self::MacAppBundle { .. } => lang.t("macOS 应用包", "macOS app bundle"),
            Self::LinuxAppImage { .. } => "Linux AppImage",
            Self::LinuxSystemPackage {
                format: LinuxPkgFormat::Deb,
                ..
            } => lang.t("Linux DEB 安装包", "Linux DEB package"),
            Self::LinuxSystemPackage {
                format: LinuxPkgFormat::Rpm,
                ..
            } => lang.t("Linux RPM 安装包", "Linux RPM package"),
            Self::LinuxSystemPackage {
                format: LinuxPkgFormat::TarGz,
                ..
            } => lang.t("Linux 系统目录安装", "Linux system install"),
            Self::WindowsMsi { .. } => lang.t("Windows MSI 安装版", "Windows MSI install"),
            Self::StandaloneBinary { .. } => lang.t("独立可执行文件", "Standalone binary"),
        }
    }
}

/// Metadata for a newer DeskMesh GitHub Release matching this host and install layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseUpdate {
    pub tag: String,
    pub version: String,
    pub html_url: String,
    pub notes_summary: Option<String>,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: Option<u64>,
    pub expected_sha256: Option<String>,
    pub sums_url: Option<String>,
    pub install_kind: InstallKind,
}

/// Result of checking GitHub Releases for a newer version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate { latest_version: String },
    Available(Box<ReleaseUpdate>),
}

/// Live progress reported while downloading, verifying, and applying an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallStage {
    Downloading { downloaded: u64, total: Option<u64> },
    Verifying,
    Applying,
}

/// Post-install action used to restart the app (and finish privileged MSI/CLI steps on Windows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestartPlan {
    #[cfg(target_os = "macos")]
    MacAppBundle { app_dir: PathBuf },
    DirectExecutable {
        exe_path: PathBuf,
        #[cfg(target_os = "windows")]
        staged_companion_cli: Option<PathBuf>,
        #[cfg(target_os = "windows")]
        cleanup_dir: Option<PathBuf>,
    },
    #[cfg(target_os = "windows")]
    WindowsMsi {
        msi_path: PathBuf,
        exe_path: PathBuf,
        cleanup_dir: PathBuf,
    },
}

/// UI state machine for software updates in Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppUpdateState {
    Idle,
    Checking,
    UpToDate {
        checked_version: String,
    },
    Available(Box<ReleaseUpdate>),
    Installing {
        release: Box<ReleaseUpdate>,
        stage: InstallStage,
    },
    ReadyToRestart {
        release: Box<ReleaseUpdate>,
        plan: RestartPlan,
        error: Option<String>,
    },
    Failed {
        release: Option<Box<ReleaseUpdate>>,
        message: String,
    },
}

/// Parse `v?major.minor.patch(-prerelease)?(+build)?`.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64, Option<&str>)> {
    let trimmed = raw.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let without_build = without_v.split('+').next()?;
    let (core, pre) = match without_build.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre)),
        Some((core, _)) => (core, None),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, pre))
}

/// Return `true` when `candidate` is strictly newer than `current` under SemVer rules.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let (Some((cmaj, cmin, cpat, cpre)), Some((nmaj, nmin, npat, npre))) =
        (parse_semver(current), parse_semver(candidate))
    else {
        return false;
    };
    match (nmaj, nmin, npat).cmp(&(cmaj, cmin, cpat)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (cpre, npre) {
            (Some(_), None) => true,
            (None, Some(_)) | (None, None) => false,
            (Some(a), Some(b)) => b > a,
        },
    }
}

/// Locate the enclosing `.app` bundle directory for `/.../DeskMesh.app/Contents/MacOS/<bin>`.
pub fn find_macos_app_bundle(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    let is_app = app_dir
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("app"));
    is_app.then(|| app_dir.to_path_buf())
}

/// Pure classifier mapping host environment signals to an `InstallKind`.
pub fn classify_install_kind(
    os: &str,
    exe_path: &Path,
    appimage_env: Option<&Path>,
    dir_writable: bool,
    in_program_files: bool,
    linux_pkg: LinuxPkgFormat,
) -> InstallKind {
    match os {
        "macos" => {
            if let Some(app_dir) = find_macos_app_bundle(exe_path) {
                InstallKind::MacAppBundle {
                    app_dir,
                    exe_path: exe_path.to_path_buf(),
                }
            } else {
                InstallKind::StandaloneBinary {
                    exe_path: exe_path.to_path_buf(),
                }
            }
        }
        "linux" => {
            if let Some(appimage_path) = appimage_env {
                InstallKind::LinuxAppImage {
                    appimage_path: appimage_path.to_path_buf(),
                }
            } else if dir_writable {
                InstallKind::StandaloneBinary {
                    exe_path: exe_path.to_path_buf(),
                }
            } else {
                InstallKind::LinuxSystemPackage {
                    exe_path: exe_path.to_path_buf(),
                    format: linux_pkg,
                }
            }
        }
        "windows" => {
            if in_program_files || !dir_writable {
                InstallKind::WindowsMsi {
                    exe_path: exe_path.to_path_buf(),
                }
            } else {
                InstallKind::StandaloneBinary {
                    exe_path: exe_path.to_path_buf(),
                }
            }
        }
        _ => InstallKind::StandaloneBinary {
            exe_path: exe_path.to_path_buf(),
        },
    }
}

/// Detect how the currently executing `deskmesh-desktop` binary was installed.
pub fn detect_install_kind() -> InstallKind {
    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("deskmesh-desktop"));
    let parent = exe_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let dir_writable = NamedTempFile::new_in(parent).is_ok();

    #[cfg(target_os = "linux")]
    let appimage_env = std::env::var_os("APPIMAGE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    #[cfg(not(target_os = "linux"))]
    let appimage_env: Option<PathBuf> = None;

    #[cfg(target_os = "windows")]
    let in_program_files = {
        let exe_lower = exe_path.to_string_lossy().to_ascii_lowercase();
        ["ProgramFiles", "ProgramFiles(x86)"]
            .into_iter()
            .filter_map(|key| std::env::var(key).ok())
            .any(|root| {
                let norm = root.trim_end_matches(['\\', '/']).to_ascii_lowercase();
                !norm.is_empty() && exe_lower.starts_with(&norm)
            })
    };
    #[cfg(not(target_os = "windows"))]
    let in_program_files = false;

    #[cfg(target_os = "linux")]
    let linux_pkg =
        if Path::new("/etc/debian_version").exists() && deskmesh_gui::command_in_path("dpkg") {
            LinuxPkgFormat::Deb
        } else if deskmesh_gui::command_in_path("rpm") {
            LinuxPkgFormat::Rpm
        } else {
            LinuxPkgFormat::TarGz
        };
    #[cfg(not(target_os = "linux"))]
    let linux_pkg = LinuxPkgFormat::TarGz;

    classify_install_kind(
        std::env::consts::OS,
        &exe_path,
        appimage_env.as_deref(),
        dir_writable,
        in_program_files,
        linux_pkg,
    )
}

fn is_valid_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parse a `SHA256SUMS.txt` file and return the lowercase hex digest for `asset_name`.
pub fn parse_sha256_sums(sums_text: &str, asset_name: &str) -> Option<String> {
    for line in sums_text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let hash = parts.next()?.trim();
        let file_part = parts.next()?.trim();
        let file_name = file_part.strip_prefix('*').unwrap_or(file_part).trim();
        if file_name == asset_name && is_valid_sha256_hex(hash) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Extract a compact 1–3 line preview from GitHub Release markdown notes.
pub fn summarize_release_notes(body: &str) -> Option<String> {
    let mut lines = Vec::new();
    for raw in body.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with("<!--")
            || trimmed.starts_with("**Full Changelog**")
        {
            continue;
        }
        let cleaned = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .unwrap_or(trimmed)
            .trim();
        if !cleaned.is_empty() {
            lines.push(cleaned);
        }
        if lines.len() >= 3 {
            break;
        }
    }
    if lines.is_empty() {
        return None;
    }
    let joined = lines.join("\n");
    if joined.chars().count() > 220 {
        let truncated: String = joined.chars().take(217).collect();
        Some(format!("{truncated}..."))
    } else {
        Some(joined)
    }
}

fn candidate_assets(
    tag: &str,
    os: &str,
    arch: &str,
    install_kind: &InstallKind,
) -> Vec<(String, InstallKind)> {
    let version = tag.strip_prefix('v').unwrap_or(tag);
    match (os, arch, install_kind) {
        ("macos", "aarch64", InstallKind::MacAppBundle { exe_path, .. }) => vec![
            (
                format!("DeskMesh-{tag}-aarch64-apple-darwin.dmg"),
                install_kind.clone(),
            ),
            (
                format!("deskmesh-{tag}-aarch64-apple-darwin.tar.gz"),
                InstallKind::StandaloneBinary {
                    exe_path: exe_path.clone(),
                },
            ),
        ],
        ("macos", "aarch64", InstallKind::StandaloneBinary { .. }) => vec![(
            format!("deskmesh-{tag}-aarch64-apple-darwin.tar.gz"),
            install_kind.clone(),
        )],
        ("windows", "x86_64", InstallKind::WindowsMsi { exe_path }) => vec![
            (
                format!("DeskMesh-{tag}-x86_64-pc-windows-msvc.msi"),
                install_kind.clone(),
            ),
            (
                format!("deskmesh-{tag}-x86_64-pc-windows-msvc.zip"),
                InstallKind::StandaloneBinary {
                    exe_path: exe_path.clone(),
                },
            ),
        ],
        ("windows", "x86_64", InstallKind::StandaloneBinary { .. }) => vec![(
            format!("deskmesh-{tag}-x86_64-pc-windows-msvc.zip"),
            install_kind.clone(),
        )],
        ("linux", "x86_64", InstallKind::LinuxAppImage { .. }) => vec![(
            format!("DeskMesh-{tag}-x86_64.AppImage"),
            install_kind.clone(),
        )],
        (
            "linux",
            "x86_64",
            InstallKind::LinuxSystemPackage {
                exe_path,
                format: LinuxPkgFormat::Deb,
            },
        ) => vec![
            (
                format!("deskmesh_{version}_amd64.deb"),
                install_kind.clone(),
            ),
            (
                format!("deskmesh-{tag}-x86_64-unknown-linux-gnu.tar.gz"),
                InstallKind::LinuxSystemPackage {
                    exe_path: exe_path.clone(),
                    format: LinuxPkgFormat::TarGz,
                },
            ),
        ],
        (
            "linux",
            "x86_64",
            InstallKind::LinuxSystemPackage {
                exe_path,
                format: LinuxPkgFormat::Rpm,
            },
        ) => {
            let rpm_version = version.replace('-', "_");
            vec![
                (
                    format!("deskmesh-{rpm_version}-1.x86_64.rpm"),
                    install_kind.clone(),
                ),
                (
                    format!("deskmesh-{tag}-x86_64-unknown-linux-gnu.tar.gz"),
                    InstallKind::LinuxSystemPackage {
                        exe_path: exe_path.clone(),
                        format: LinuxPkgFormat::TarGz,
                    },
                ),
            ]
        }
        (
            "linux",
            "x86_64",
            InstallKind::StandaloneBinary { .. }
            | InstallKind::LinuxSystemPackage {
                format: LinuxPkgFormat::TarGz,
                ..
            },
        ) => vec![(
            format!("deskmesh-{tag}-x86_64-unknown-linux-gnu.tar.gz"),
            install_kind.clone(),
        )],
        _ => Vec::new(),
    }
}

/// Evaluate a GitHub `/releases/latest` payload against `current_version` and `install_kind`.
pub fn select_release_update(
    release_json: &Value,
    current_version: &str,
    os: &str,
    arch: &str,
    install_kind: &InstallKind,
) -> Result<CheckOutcome, String> {
    let tag = release_json
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Release metadata is missing tag_name".to_string())?;
    let latest_version = tag
        .strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag)
        .to_string();

    if !is_newer_version(current_version, tag) {
        return Ok(CheckOutcome::UpToDate { latest_version });
    }

    let assets = release_json
        .get("assets")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("Release {tag} contains no downloadable assets"))?;
    let candidates = candidate_assets(tag, os, arch, install_kind);
    if candidates.is_empty() {
        return Err(format!("In-app updates are not supported for {os}/{arch}"));
    }

    let sums_url = assets.iter().find_map(|asset| {
        let name = asset.get("name").and_then(Value::as_str)?;
        (name == "SHA256SUMS.txt")
            .then(|| asset.get("browser_download_url").and_then(Value::as_str))
            .flatten()
            .map(ToOwned::to_owned)
    });

    for (expected_name, effective_kind) in candidates {
        if let Some(asset) = assets
            .iter()
            .find(|a| a.get("name").and_then(Value::as_str) == Some(expected_name.as_str()))
        {
            let asset_url = asset
                .get("browser_download_url")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("Asset {expected_name} is missing download URL"))?
                .to_string();
            let asset_size = asset.get("size").and_then(Value::as_u64);
            let expected_sha256 = asset
                .get("digest")
                .and_then(Value::as_str)
                .and_then(|d| d.strip_prefix("sha256:"))
                .filter(|hex| is_valid_sha256_hex(hex))
                .map(str::to_ascii_lowercase);
            let html_url = release_json
                .get("html_url")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    format!("https://github.com/{DEFAULT_GITHUB_REPO}/releases/tag/{tag}")
                });
            let notes_summary = release_json
                .get("body")
                .and_then(Value::as_str)
                .and_then(summarize_release_notes);

            return Ok(CheckOutcome::Available(Box::new(ReleaseUpdate {
                tag: tag.to_string(),
                version: latest_version,
                html_url,
                notes_summary,
                asset_name: expected_name,
                asset_url,
                asset_size,
                expected_sha256,
                sums_url,
                install_kind: effective_kind,
            })));
        }
    }

    Err(format!(
        "Release {tag} does not include an installer for {os}/{arch}"
    ))
}

fn http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(format!("deskmesh-desktop/{CURRENT_VERSION}"))
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|err| format!("Failed to build HTTP client: {err}"))
}

fn configured_repo() -> String {
    std::env::var("DESKMESH_UPDATE_REPO")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string())
}

/// Query GitHub Releases for the latest DeskMesh release compatible with `install_kind`.
pub async fn check_for_updates(install_kind: InstallKind) -> Result<CheckOutcome, String> {
    let repo = configured_repo();
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let resp = http_client(15)?
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|err| format!("Update check failed: {err}"))?
        .error_for_status()
        .map_err(|err| format!("GitHub Releases error: {err}"))?;
    let json: Value = resp
        .json()
        .await
        .map_err(|err| format!("Invalid GitHub Releases response: {err}"))?;
    select_release_update(
        &json,
        CURRENT_VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH,
        &install_kind,
    )
}

#[cfg(any(unix, test))]
fn is_safe_archive_path(path: &Path) -> bool {
    path.components().all(|c| {
        !matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

#[cfg(any(unix, test))]
fn extract_binaries_from_tar_gz(
    archive_path: &Path,
    dest_dir: &Path,
    bin_names: &[&str],
) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dest_dir)
        .map_err(|err| format!("Failed to create extract directory: {err}"))?;
    let file =
        File::open(archive_path).map_err(|err| format!("Failed to open update archive: {err}"))?;
    let mut archive = Archive::new(GzDecoder::new(file));
    let mut extracted = Vec::new();
    for entry in archive
        .entries()
        .map_err(|err| format!("Failed to read tar entries: {err}"))?
    {
        let mut entry = entry.map_err(|err| format!("Invalid tar entry: {err}"))?;
        let path = entry
            .path()
            .map_err(|err| format!("Invalid tar entry path: {err}"))?
            .into_owned();
        if !is_safe_archive_path(&path) {
            return Err(format!("Unsafe path in tar archive: {}", path.display()));
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if bin_names.contains(&name) {
            let dest = dest_dir.join(name);
            let mut out = File::create(&dest)
                .map_err(|err| format!("Failed to write extracted binary {name}: {err}"))?;
            std::io::copy(&mut entry, &mut out)
                .map_err(|err| format!("Failed to extract {name}: {err}"))?;
            extracted.push(dest);
        }
    }
    Ok(extracted)
}

#[cfg(any(windows, test))]
fn extract_binaries_from_zip(
    archive_path: &Path,
    dest_dir: &Path,
    bin_names: &[&str],
) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dest_dir)
        .map_err(|err| format!("Failed to create extract directory: {err}"))?;
    let file = std::fs::File::open(archive_path)
        .map_err(|err| format!("Failed to open update archive: {err}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|err| format!("Failed to read zip archive: {err}"))?;
    let mut extracted = Vec::new();
    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|err| format!("Invalid zip entry: {err}"))?;
        let Some(path) = entry.enclosed_name() else {
            return Err(format!(
                "Unsafe path in zip archive: {}",
                entry.name().unwrap_or_default()
            ));
        };
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if bin_names.contains(&name) {
            let dest = dest_dir.join(name);
            let mut out = std::fs::File::create(&dest)
                .map_err(|err| format!("Failed to write extracted binary {name}: {err}"))?;
            std::io::copy(&mut entry, &mut out)
                .map_err(|err| format!("Failed to extract {name}: {err}"))?;
            extracted.push(dest);
        }
    }
    Ok(extracted)
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)
        .map_err(|err| format!("Failed to stat {}: {err}", path.display()))?
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms)
        .map_err(|err| format!("Failed to chmod {}: {err}", path.display()))
}

#[cfg(unix)]
fn replace_file_atomic(src: &Path, dst: &Path, is_current_exe: bool) -> Result<(), String> {
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut staged = NamedTempFile::new_in(parent)
        .map_err(|err| format!("Failed to stage update in {}: {err}", parent.display()))?;
    let mut src_file =
        File::open(src).map_err(|err| format!("Failed to open staged file: {err}"))?;
    std::io::copy(&mut src_file, &mut staged)
        .map_err(|err| format!("Failed to copy update binary: {err}"))?;
    staged
        .as_file()
        .sync_all()
        .map_err(|err| format!("Failed to sync staged file: {err}"))?;
    set_executable(staged.path())?;
    if is_current_exe {
        self_replace::self_replace(staged.path())
            .map_err(|err| format!("Failed to replace running executable: {err}"))?;
    } else {
        staged
            .persist(dst)
            .map_err(|err| format!("Failed to persist {}: {}", dst.display(), err.error))?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn strip_quarantine(target: &Path) {
    let _ = std::process::Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(target)
        .status();
}

#[cfg(target_os = "macos")]
fn restart_background_service_if_active() {
    let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) else {
        return;
    };
    let plist =
        PathBuf::from(home).join("Library/LaunchAgents/io.github.leonezz.deskmesh.node.plist");
    if !plist.exists() {
        return;
    }
    let uid = std::process::Command::new("/usr/bin/id")
        .arg("-u")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "501".to_string());
    let label = format!("gui/{uid}/io.github.leonezz.deskmesh.node");
    let _ = std::process::Command::new("/bin/launchctl")
        .args(["kickstart", "-k", &label])
        .status();
}

#[cfg(target_os = "linux")]
fn restart_background_service_if_active() {
    let active = std::process::Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", "deskmesh-node.service"])
        .status()
        .is_ok_and(|s| s.success());
    if active {
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "restart", "deskmesh-node.service"])
            .status();
    }
}

#[cfg(target_os = "macos")]
fn install_macos_dmg(dmg_path: &Path, app_dir: &Path) -> Result<RestartPlan, String> {
    let temp = tempfile::tempdir().map_err(|err| format!("Failed to create temp dir: {err}"))?;
    let mount_dir = temp.path().join("mount");
    std::fs::create_dir_all(&mount_dir)
        .map_err(|err| format!("Failed to create mount dir: {err}"))?;

    let attach = std::process::Command::new("/usr/bin/hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount_dir)
        .arg(dmg_path)
        .output()
        .map_err(|err| format!("Failed to mount DMG: {err}"))?;
    if !attach.status.success() {
        let stderr = String::from_utf8_lossy(&attach.stderr);
        return Err(format!("Failed to mount update DMG: {}", stderr.trim()));
    }

    let mounted_app = mount_dir.join("DeskMesh.app");
    let staged_app = temp.path().join("DeskMesh.app");
    let copy_res = if mounted_app.is_dir() {
        std::process::Command::new("/usr/bin/ditto")
            .arg(&mounted_app)
            .arg(&staged_app)
            .output()
    } else {
        let _ = std::process::Command::new("/usr/bin/hdiutil")
            .args(["detach", "-quiet"])
            .arg(&mount_dir)
            .status();
        return Err("Update DMG does not contain DeskMesh.app".to_string());
    };
    let _ = std::process::Command::new("/usr/bin/hdiutil")
        .args(["detach", "-quiet"])
        .arg(&mount_dir)
        .status();

    let copy_out = copy_res.map_err(|err| format!("Failed to copy app bundle: {err}"))?;
    if !copy_out.status.success() {
        return Err(format!(
            "Failed to stage DeskMesh.app: {}",
            String::from_utf8_lossy(&copy_out.stderr).trim()
        ));
    }
    strip_quarantine(&staged_app);

    let parent = app_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("/Applications"));
    let pid = std::process::id();
    let local_stage = parent.join(format!(".DeskMesh.app.new.{pid}"));
    let local_backup = parent.join(format!(".DeskMesh.app.bak.{pid}"));

    let direct_result: Result<(), String> = (|| {
        let _ = std::fs::remove_dir_all(&local_stage);
        let _ = std::fs::remove_dir_all(&local_backup);
        let ditto = std::process::Command::new("/usr/bin/ditto")
            .arg(&staged_app)
            .arg(&local_stage)
            .status()
            .map_err(|err| err.to_string())?;
        if !ditto.success() {
            return Err("ditto into install directory failed".to_string());
        }
        std::fs::rename(app_dir, &local_backup).map_err(|err| err.to_string())?;
        if let Err(err) = std::fs::rename(&local_stage, app_dir) {
            let _ = std::fs::rename(&local_backup, app_dir);
            return Err(err.to_string());
        }
        let _ = std::fs::remove_dir_all(&local_backup);
        Ok(())
    })();

    if direct_result.is_err() {
        let _ = std::fs::remove_dir_all(&local_stage);
        let _ = std::fs::remove_dir_all(&local_backup);
        let script = r#"on run argv
  set srcApp to item 1 of argv
  set dstApp to item 2 of argv
  set stagedApp to dstApp & ".new"
  set backupApp to dstApp & ".bak"
  do shell script "/bin/rm -rf " & quoted form of stagedApp & " " & quoted form of backupApp & " && /usr/bin/ditto " & quoted form of srcApp & " " & quoted form of stagedApp & " && /bin/mv " & quoted form of dstApp & " " & quoted form of backupApp & " && /bin/mv " & quoted form of stagedApp & " " & quoted form of dstApp & " && /bin/rm -rf " & quoted form of backupApp with administrator privileges
end run"#;
        let out = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", script, "--"])
            .arg(&staged_app)
            .arg(app_dir)
            .output()
            .map_err(|err| format!("Failed to request macOS admin privileges: {err}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!("Failed to install DeskMesh.app: {}", stderr.trim()));
        }
    }

    restart_background_service_if_active();
    Ok(RestartPlan::MacAppBundle {
        app_dir: app_dir.to_path_buf(),
    })
}

#[cfg(unix)]
fn install_unix_tarball(archive_path: &Path, exe_path: &Path) -> Result<RestartPlan, String> {
    let temp = tempfile::tempdir().map_err(|err| format!("Failed to create temp dir: {err}"))?;
    let extracted =
        extract_binaries_from_tar_gz(archive_path, temp.path(), &["deskmesh-desktop", "deskmesh"])?;
    let desktop_bin = extracted
        .iter()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some("deskmesh-desktop"))
        .ok_or_else(|| "Update archive is missing deskmesh-desktop".to_string())?;
    #[cfg(target_os = "macos")]
    strip_quarantine(desktop_bin);
    replace_file_atomic(desktop_bin, exe_path, true)?;

    if let Some(cli_bin) = extracted
        .iter()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some("deskmesh"))
        && let Some(parent) = exe_path.parent()
    {
        #[cfg(target_os = "macos")]
        strip_quarantine(cli_bin);
        let target_cli = parent.join("deskmesh");
        let _ = replace_file_atomic(cli_bin, &target_cli, false);
    }

    restart_background_service_if_active();
    Ok(RestartPlan::DirectExecutable {
        exe_path: exe_path.to_path_buf(),
    })
}

#[cfg(target_os = "linux")]
fn run_privileged_linux(program: &str, args: &[&str]) -> Result<(), String> {
    let elevated = deskmesh_gui::is_current_process_elevated();
    let mut cmd = if elevated {
        std::process::Command::new(program)
    } else if deskmesh_gui::command_in_path("pkexec") {
        let mut c = std::process::Command::new("pkexec");
        c.arg(program);
        c
    } else {
        return Err("Administrator privileges (pkexec) are required to install this update".into());
    };
    let output = cmd
        .args(args)
        .output()
        .map_err(|err| format!("Failed to run {program}: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("{program} failed: {}", stderr.trim()));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn install_linux_appimage(downloaded: &Path, appimage_path: &Path) -> Result<RestartPlan, String> {
    if replace_file_atomic(downloaded, appimage_path, false).is_err() {
        let src = downloaded.to_string_lossy();
        let dst = appimage_path.to_string_lossy();
        run_privileged_linux("install", &["-m", "0755", &src, &dst])?;
    }
    restart_background_service_if_active();
    Ok(RestartPlan::DirectExecutable {
        exe_path: appimage_path.to_path_buf(),
    })
}

#[cfg(target_os = "linux")]
fn install_linux_system_pkg(
    downloaded: &Path,
    exe_path: &Path,
    format: LinuxPkgFormat,
) -> Result<RestartPlan, String> {
    match format {
        LinuxPkgFormat::Deb => {
            let pkg = downloaded.to_string_lossy();
            run_privileged_linux("dpkg", &["-i", &pkg])?;
        }
        LinuxPkgFormat::Rpm => {
            let pkg = downloaded.to_string_lossy();
            run_privileged_linux("rpm", &["-Uvh", "--replacepkgs", &pkg])?;
        }
        LinuxPkgFormat::TarGz => {
            let temp =
                tempfile::tempdir().map_err(|err| format!("Failed to create temp dir: {err}"))?;
            let extracted = extract_binaries_from_tar_gz(
                downloaded,
                temp.path(),
                &["deskmesh-desktop", "deskmesh"],
            )?;
            let desktop_bin = extracted
                .iter()
                .find(|p| p.file_name().and_then(|n| n.to_str()) == Some("deskmesh-desktop"))
                .ok_or_else(|| "Update archive is missing deskmesh-desktop".to_string())?;
            let src = desktop_bin.to_string_lossy();
            let dst = exe_path.to_string_lossy();
            run_privileged_linux("install", &["-m", "0755", &src, &dst])?;
            if let Some(cli_bin) = extracted
                .iter()
                .find(|p| p.file_name().and_then(|n| n.to_str()) == Some("deskmesh"))
                && let Some(parent) = exe_path.parent()
            {
                let cli_src = cli_bin.to_string_lossy();
                let cli_dst = parent.join("deskmesh");
                let cli_dst_s = cli_dst.to_string_lossy();
                let _ = run_privileged_linux("install", &["-m", "0755", &cli_src, &cli_dst_s]);
            }
        }
    }
    restart_background_service_if_active();
    Ok(RestartPlan::DirectExecutable {
        exe_path: exe_path.to_path_buf(),
    })
}

#[cfg(target_os = "windows")]
fn create_persistent_update_dir(version: &str) -> Result<PathBuf, String> {
    let dir =
        std::env::temp_dir().join(format!("deskmesh-update-{version}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)
        .map_err(|err| format!("Failed to create update staging directory: {err}"))?;
    Ok(dir)
}

#[cfg(target_os = "windows")]
fn install_windows_msi(
    downloaded: &Path,
    version: &str,
    asset_name: &str,
    exe_path: &Path,
) -> Result<RestartPlan, String> {
    let cleanup_dir = create_persistent_update_dir(version)?;
    let msi_path = cleanup_dir.join(asset_name);
    std::fs::copy(downloaded, &msi_path)
        .map_err(|err| format!("Failed to stage MSI installer: {err}"))?;
    Ok(RestartPlan::WindowsMsi {
        msi_path,
        exe_path: exe_path.to_path_buf(),
        cleanup_dir,
    })
}

#[cfg(target_os = "windows")]
fn install_windows_zip(
    downloaded: &Path,
    version: &str,
    exe_path: &Path,
) -> Result<RestartPlan, String> {
    let cleanup_dir = create_persistent_update_dir(version)?;
    let extracted = extract_binaries_from_zip(
        downloaded,
        &cleanup_dir,
        &["deskmesh-desktop.exe", "deskmesh.exe"],
    )?;
    let desktop_bin = extracted
        .iter()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some("deskmesh-desktop.exe"))
        .ok_or_else(|| "Update zip is missing deskmesh-desktop.exe".to_string())?;
    self_replace::self_replace(desktop_bin)
        .map_err(|err| format!("Failed to replace running deskmesh-desktop.exe: {err}"))?;

    let mut staged_companion_cli = None;
    if let Some(cli_bin) = extracted
        .iter()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some("deskmesh.exe"))
        && let Some(parent) = exe_path.parent()
    {
        let target_cli = parent.join("deskmesh.exe");
        let staged = NamedTempFile::new_in(parent).ok().and_then(|mut tmp| {
            let mut src = std::fs::File::open(cli_bin).ok()?;
            std::io::copy(&mut src, &mut tmp).ok()?;
            tmp.as_file().sync_all().ok()?;
            tmp.persist(&target_cli).ok()
        });
        if staged.is_none() {
            staged_companion_cli = Some(cli_bin.clone());
        }
    }

    Ok(RestartPlan::DirectExecutable {
        exe_path: exe_path.to_path_buf(),
        staged_companion_cli,
        cleanup_dir: Some(cleanup_dir),
    })
}

fn apply_downloaded_update(
    release: &ReleaseUpdate,
    downloaded: &Path,
) -> Result<RestartPlan, String> {
    match &release.install_kind {
        #[cfg(target_os = "macos")]
        InstallKind::MacAppBundle { app_dir, .. } => install_macos_dmg(downloaded, app_dir),
        #[cfg(unix)]
        InstallKind::StandaloneBinary { exe_path } => install_unix_tarball(downloaded, exe_path),
        #[cfg(target_os = "linux")]
        InstallKind::LinuxAppImage { appimage_path } => {
            install_linux_appimage(downloaded, appimage_path)
        }
        #[cfg(target_os = "linux")]
        InstallKind::LinuxSystemPackage { exe_path, format } => {
            install_linux_system_pkg(downloaded, exe_path, *format)
        }
        #[cfg(target_os = "windows")]
        InstallKind::WindowsMsi { exe_path } => {
            install_windows_msi(downloaded, &release.version, &release.asset_name, exe_path)
        }
        #[cfg(target_os = "windows")]
        InstallKind::StandaloneBinary { exe_path } => {
            install_windows_zip(downloaded, &release.version, exe_path)
        }
        #[allow(unreachable_patterns)]
        other => Err(format!("Unsupported install layout on this OS: {other:?}")),
    }
}

/// Download, verify SHA-256 checksum, and install `release`, returning how to restart the app.
pub async fn install_release_update<F>(
    release: ReleaseUpdate,
    mut on_stage: F,
) -> Result<RestartPlan, String>
where
    F: FnMut(InstallStage) + Send,
{
    let client = http_client(300)?;

    let expected_sha256 = if let Some(digest) = release.expected_sha256.clone() {
        digest
    } else {
        let sums_url = release
            .sums_url
            .as_deref()
            .ok_or_else(|| "Release is missing SHA256SUMS.txt checksum metadata".to_string())?;
        let sums_text = client
            .get(sums_url)
            .send()
            .await
            .map_err(|err| format!("Failed to fetch SHA256SUMS.txt: {err}"))?
            .error_for_status()
            .map_err(|err| format!("SHA256SUMS.txt download error: {err}"))?
            .text()
            .await
            .map_err(|err| format!("Failed to read SHA256SUMS.txt: {err}"))?;
        parse_sha256_sums(&sums_text, &release.asset_name).ok_or_else(|| {
            format!(
                "Checksum not found for {} in SHA256SUMS.txt",
                release.asset_name
            )
        })?
    };

    let mut resp = client
        .get(&release.asset_url)
        .send()
        .await
        .map_err(|err| format!("Failed to download update: {err}"))?
        .error_for_status()
        .map_err(|err| format!("Update download error: {err}"))?;

    let total = resp.content_length().or(release.asset_size);
    let temp_dir =
        tempfile::tempdir().map_err(|err| format!("Failed to create temp dir: {err}"))?;
    let download_path = temp_dir.path().join(&release.asset_name);
    let mut file = tokio::fs::File::create(&download_path)
        .await
        .map_err(|err| format!("Failed to create temp download file: {err}"))?;

    let mut downloaded: u64 = 0;
    let mut last_report = Instant::now();
    on_stage(InstallStage::Downloading { downloaded, total });

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|err| format!("Download interrupted: {err}"))?
    {
        file.write_all(&chunk)
            .await
            .map_err(|err| format!("Failed to write update chunk: {err}"))?;
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if last_report.elapsed() >= Duration::from_millis(80) {
            last_report = Instant::now();
            on_stage(InstallStage::Downloading { downloaded, total });
        }
    }
    file.flush()
        .await
        .map_err(|err| format!("Failed to flush downloaded file: {err}"))?;
    drop(file);
    on_stage(InstallStage::Downloading { downloaded, total });

    on_stage(InstallStage::Verifying);
    let hash_path = download_path.clone();
    let (_, actual_sha256) = tokio::task::spawn_blocking(move || hash_file_sync(&hash_path))
        .await
        .map_err(|err| format!("Checksum task join failed: {err}"))?
        .map_err(|err| format!("Failed to hash downloaded update: {err}"))?;
    if actual_sha256 != expected_sha256 {
        return Err(format!(
            "SHA-256 mismatch for {} (expected {expected_sha256}, got {actual_sha256})",
            release.asset_name
        ));
    }

    on_stage(InstallStage::Applying);
    let apply_release = release.clone();
    let apply_path = download_path.clone();
    tokio::task::spawn_blocking(move || apply_downloaded_update(&apply_release, &apply_path))
        .await
        .map_err(|err| format!("Install task join failed: {err}"))?
}

#[cfg(target_os = "windows")]
fn powershell_exe() -> PathBuf {
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let candidate = PathBuf::from(sys_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    if candidate.is_file() {
        candidate
    } else {
        PathBuf::from("powershell.exe")
    }
}

/// Spawn a detached helper that waits for this process to exit and relaunches the updated app.
pub fn spawn_relauncher(plan: &RestartPlan) -> Result<(), String> {
    let pid = std::process::id().to_string();

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        let (mode, target) = match plan {
            #[cfg(target_os = "macos")]
            RestartPlan::MacAppBundle { app_dir } => ("bundle", app_dir.as_os_str()),
            RestartPlan::DirectExecutable { exe_path } => ("exec", exe_path.as_os_str()),
        };
        let script = r#"old_pid="$1"; mode="$2"; target="$3"; i=0; while [ "$i" -lt 50 ] && kill -0 "$old_pid" 2>/dev/null; do sleep 0.1; i=$((i + 1)); done; if [ "$mode" = "bundle" ]; then /usr/bin/open "$target"; else exec "$target"; fi"#;
        Command::new("/bin/sh")
            .args(["-c", script, "deskmesh-relaunch", &pid, mode])
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|err| format!("Failed to spawn relauncher: {err}"))?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};

        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let ps_exe = powershell_exe();

        match plan {
            RestartPlan::WindowsMsi {
                msi_path,
                exe_path,
                cleanup_dir,
            } => {
                let script_path = cleanup_dir.join("apply-update.ps1");
                let script = r#"param(
  [Parameter(Mandatory = $true)][int]$WaitPid,
  [Parameter(Mandatory = $true)][string]$MsiPath,
  [Parameter(Mandatory = $true)][string]$ExePath,
  [Parameter(Mandatory = $true)][string]$CleanupDir,
  [switch]$LaunchDirect
)
$ErrorActionPreference = "Continue"
try {
  for ($i = 0; $i -lt 200; $i++) {
    if (-not (Get-Process -Id $WaitPid -ErrorAction SilentlyContinue)) { break }
    Start-Sleep -Milliseconds 100
  }
  $svc = Get-Service -Name "DeskMeshNode" -ErrorAction SilentlyContinue
  $wasRunning = $svc -and ($svc.Status -eq "Running")
  if ($wasRunning) {
    Stop-Service -Name "DeskMeshNode" -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
  }
  $proc = Start-Process -FilePath "msiexec.exe" -ArgumentList @("/i", "`"$MsiPath`"", "/passive", "/norestart") -Wait -PassThru
  if ($wasRunning) {
    Start-Service -Name "DeskMeshNode" -ErrorAction SilentlyContinue
  }
  if ($proc.ExitCode -eq 0 -or $proc.ExitCode -eq 3010) {
    if (Test-Path -LiteralPath $ExePath) {
      if ($LaunchDirect) {
        Start-Process -FilePath $ExePath | Out-Null
      } else {
        Start-Process -FilePath "explorer.exe" -ArgumentList "`"$ExePath`"" | Out-Null
      }
    }
  }
} finally {
  Remove-Item -LiteralPath $CleanupDir -Recurse -Force -ErrorAction SilentlyContinue
}
"#;
                std::fs::write(&script_path, script)
                    .map_err(|err| format!("Failed to write MSI update script: {err}"))?;
                if deskmesh_gui::is_current_process_elevated() {
                    Command::new(&ps_exe)
                        .args([
                            "-NoProfile",
                            "-NonInteractive",
                            "-ExecutionPolicy",
                            "Bypass",
                            "-WindowStyle",
                            "Hidden",
                            "-File",
                        ])
                        .arg(&script_path)
                        .args(["-WaitPid", &pid, "-MsiPath"])
                        .arg(msi_path)
                        .arg("-ExePath")
                        .arg(exe_path)
                        .arg("-CleanupDir")
                        .arg(cleanup_dir)
                        .arg("-LaunchDirect")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
                        .spawn()
                        .map_err(|err| format!("Failed to launch MSI updater: {err}"))?;
                    Ok(())
                } else {
                    let params = format!(
                        "-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{}\" -WaitPid {} -MsiPath \"{}\" -ExePath \"{}\" -CleanupDir \"{}\"",
                        script_path.display(),
                        pid,
                        msi_path.display(),
                        exe_path.display(),
                        cleanup_dir.display()
                    );
                    deskmesh_gui::spawn_elevated_windows(&ps_exe, Some(&params))
                }
            }
            RestartPlan::DirectExecutable {
                exe_path,
                staged_companion_cli,
                cleanup_dir,
            } => {
                let script_dir = cleanup_dir.clone().unwrap_or_else(std::env::temp_dir);
                let script_path = script_dir.join("relaunch.ps1");
                let script = r#"param(
  [Parameter(Mandatory = $true)][int]$WaitPid,
  [Parameter(Mandatory = $true)][string]$ExePath,
  [string]$StagedCli = "",
  [string]$CleanupDir = ""
)
$ErrorActionPreference = "Continue"
try {
  for ($i = 0; $i -lt 200; $i++) {
    if (-not (Get-Process -Id $WaitPid -ErrorAction SilentlyContinue)) { break }
    Start-Sleep -Milliseconds 100
  }
  if ($StagedCli -and (Test-Path -LiteralPath $StagedCli)) {
    $targetCli = Join-Path (Split-Path -Parent $ExePath) "deskmesh.exe"
    Copy-Item -LiteralPath $StagedCli -Destination $targetCli -Force -ErrorAction SilentlyContinue
  }
  $svc = Get-Service -Name "DeskMeshNode" -ErrorAction SilentlyContinue
  if ($svc -and ($svc.Status -eq "Running")) {
    Restart-Service -Name "DeskMeshNode" -ErrorAction SilentlyContinue
  }
  if (Test-Path -LiteralPath $ExePath) {
    Start-Process -FilePath $ExePath | Out-Null
  }
} finally {
  if ($CleanupDir) {
    Remove-Item -LiteralPath $CleanupDir -Recurse -Force -ErrorAction SilentlyContinue
  }
}
"#;
                std::fs::write(&script_path, script)
                    .map_err(|err| format!("Failed to write relaunch script: {err}"))?;
                let mut cmd = Command::new(&ps_exe);
                cmd.args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-WindowStyle",
                    "Hidden",
                    "-File",
                ])
                .arg(&script_path)
                .args(["-WaitPid", &pid, "-ExePath"])
                .arg(exe_path);
                if let Some(cli) = staged_companion_cli {
                    cmd.arg("-StagedCli").arg(cli);
                }
                if let Some(dir) = cleanup_dir {
                    cmd.arg("-CleanupDir").arg(dir);
                }
                cmd.stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
                    .spawn()
                    .map_err(|err| format!("Failed to spawn Windows relauncher: {err}"))?;
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use serde_json::json;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn semver_comparison_handles_tags_and_prereleases() {
        assert!(is_newer_version("0.3.0", "v0.3.1"));
        assert!(is_newer_version("0.3.0", "0.4.0"));
        assert!(is_newer_version("0.3.0", "1.0.0"));
        assert!(is_newer_version("0.3.1-rc.1", "v0.3.1"));
        assert!(!is_newer_version("0.3.1", "v0.3.1"));
        assert!(!is_newer_version("0.4.0", "v0.3.9"));
        assert!(!is_newer_version("0.3.1", "v0.3.1-beta.1"));
        assert!(!is_newer_version("0.3.0", "invalid"));
    }

    #[test]
    fn sha256_sums_parser_extracts_matching_digest() {
        let digest = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let sums = format!(
            "{digest}  DeskMesh-v0.3.1-aarch64-apple-darwin.dmg\n\
             ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff *other.zip\n"
        );
        assert_eq!(
            parse_sha256_sums(&sums, "DeskMesh-v0.3.1-aarch64-apple-darwin.dmg").as_deref(),
            Some(digest)
        );
        assert!(parse_sha256_sums(&sums, "missing.dmg").is_none());
    }

    #[test]
    fn classify_install_kind_and_select_assets_across_all_platforms() {
        let release = json!({
            "tag_name": "v0.3.1",
            "html_url": "https://github.com/Leonezz/deskmesh/releases/tag/v0.3.1",
            "body": "## What's Changed\n- In-app update check\n- One-click restart\n**Full Changelog**: https://example.com",
            "assets": [
                {
                    "name": "DeskMesh-v0.3.1-aarch64-apple-darwin.dmg",
                    "browser_download_url": "https://example.com/mac.dmg",
                    "size": 1000,
                    "digest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                },
                {
                    "name": "deskmesh-v0.3.1-aarch64-apple-darwin.tar.gz",
                    "browser_download_url": "https://example.com/mac.tar.gz",
                    "size": 900
                },
                {
                    "name": "DeskMesh-v0.3.1-x86_64-pc-windows-msvc.msi",
                    "browser_download_url": "https://example.com/win.msi",
                    "size": 2000
                },
                {
                    "name": "deskmesh-v0.3.1-x86_64-pc-windows-msvc.zip",
                    "browser_download_url": "https://example.com/win.zip",
                    "size": 1800
                },
                {
                    "name": "DeskMesh-v0.3.1-x86_64.AppImage",
                    "browser_download_url": "https://example.com/linux.AppImage",
                    "size": 3000
                },
                {
                    "name": "deskmesh_0.3.1_amd64.deb",
                    "browser_download_url": "https://example.com/linux.deb",
                    "size": 2500
                },
                {
                    "name": "deskmesh-0.3.1-1.x86_64.rpm",
                    "browser_download_url": "https://example.com/linux.rpm",
                    "size": 2600
                },
                {
                    "name": "deskmesh-v0.3.1-x86_64-unknown-linux-gnu.tar.gz",
                    "browser_download_url": "https://example.com/linux.tar.gz",
                    "size": 2400
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://example.com/SHA256SUMS.txt",
                    "size": 1200
                }
            ]
        });

        let up_to_date = select_release_update(
            &release,
            "0.3.1",
            "macos",
            "aarch64",
            &InstallKind::StandaloneBinary {
                exe_path: PathBuf::from("/usr/local/bin/deskmesh-desktop"),
            },
        )
        .unwrap();
        assert_eq!(
            up_to_date,
            CheckOutcome::UpToDate {
                latest_version: "0.3.1".to_string()
            }
        );

        let mac_app = classify_install_kind(
            "macos",
            Path::new("/Applications/DeskMesh.app/Contents/MacOS/deskmesh-desktop"),
            None,
            true,
            false,
            LinuxPkgFormat::TarGz,
        );
        match select_release_update(&release, "0.3.0", "macos", "aarch64", &mac_app).unwrap() {
            CheckOutcome::Available(rel) => {
                assert_eq!(rel.asset_name, "DeskMesh-v0.3.1-aarch64-apple-darwin.dmg");
                assert!(rel.expected_sha256.is_some());
                assert!(rel.notes_summary.unwrap().contains("In-app update check"));
            }
            other => panic!("unexpected mac app result: {other:?}"),
        }

        let win_msi = classify_install_kind(
            "windows",
            Path::new(r"C:\Program Files\DeskMesh\deskmesh-desktop.exe"),
            None,
            false,
            true,
            LinuxPkgFormat::TarGz,
        );
        match select_release_update(&release, "0.3.0", "windows", "x86_64", &win_msi).unwrap() {
            CheckOutcome::Available(rel) => {
                assert_eq!(rel.asset_name, "DeskMesh-v0.3.1-x86_64-pc-windows-msvc.msi");
                assert_eq!(
                    rel.sums_url.as_deref(),
                    Some("https://example.com/SHA256SUMS.txt")
                );
            }
            other => panic!("unexpected win msi result: {other:?}"),
        }

        let win_zip = classify_install_kind(
            "windows",
            Path::new(r"C:\Users\me\AppData\Local\DeskMesh\bin\deskmesh-desktop.exe"),
            None,
            true,
            false,
            LinuxPkgFormat::TarGz,
        );
        match select_release_update(&release, "0.3.0", "windows", "x86_64", &win_zip).unwrap() {
            CheckOutcome::Available(rel) => {
                assert_eq!(rel.asset_name, "deskmesh-v0.3.1-x86_64-pc-windows-msvc.zip");
            }
            other => panic!("unexpected win zip result: {other:?}"),
        }

        let linux_appimage = classify_install_kind(
            "linux",
            Path::new("/tmp/.mount_abc/usr/bin/deskmesh-desktop"),
            Some(Path::new("/home/me/DeskMesh.AppImage")),
            false,
            false,
            LinuxPkgFormat::Deb,
        );
        match select_release_update(&release, "0.3.0", "linux", "x86_64", &linux_appimage).unwrap()
        {
            CheckOutcome::Available(rel) => {
                assert_eq!(rel.asset_name, "DeskMesh-v0.3.1-x86_64.AppImage");
            }
            other => panic!("unexpected linux appimage result: {other:?}"),
        }

        let linux_deb = classify_install_kind(
            "linux",
            Path::new("/usr/bin/deskmesh-desktop"),
            None,
            false,
            false,
            LinuxPkgFormat::Deb,
        );
        match select_release_update(&release, "0.3.0", "linux", "x86_64", &linux_deb).unwrap() {
            CheckOutcome::Available(rel) => {
                assert_eq!(rel.asset_name, "deskmesh_0.3.1_amd64.deb");
            }
            other => panic!("unexpected linux deb result: {other:?}"),
        }

        let linux_rpm = classify_install_kind(
            "linux",
            Path::new("/usr/bin/deskmesh-desktop"),
            None,
            false,
            false,
            LinuxPkgFormat::Rpm,
        );
        match select_release_update(&release, "0.3.0", "linux", "x86_64", &linux_rpm).unwrap() {
            CheckOutcome::Available(rel) => {
                assert_eq!(rel.asset_name, "deskmesh-0.3.1-1.x86_64.rpm");
            }
            other => panic!("unexpected linux rpm result: {other:?}"),
        }
    }

    #[test]
    fn archive_extraction_extracts_both_binaries_and_rejects_traversal() {
        let dir = tempfile::tempdir().unwrap();

        let tgz_path = dir.path().join("release.tar.gz");
        {
            let file = File::create(&tgz_path).unwrap();
            let enc = GzEncoder::new(file, Compression::default());
            let mut builder = tar::Builder::new(enc);
            for (name, bytes) in [
                ("deskmesh", b"cli-payload".as_slice()),
                ("deskmesh-desktop", b"desktop-payload".as_slice()),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(bytes.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                builder.append_data(&mut header, name, bytes).unwrap();
            }
            builder.into_inner().unwrap().finish().unwrap();
        }
        let extracted_tgz = extract_binaries_from_tar_gz(
            &tgz_path,
            &dir.path().join("out-tgz"),
            &["deskmesh-desktop", "deskmesh"],
        )
        .unwrap();
        assert_eq!(extracted_tgz.len(), 2);

        let zip_path = dir.path().join("release.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            for (name, bytes) in [
                ("deskmesh.exe", b"win-cli".as_slice()),
                ("deskmesh-desktop.exe", b"win-desktop".as_slice()),
            ] {
                writer
                    .start_file(name, SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(bytes).unwrap();
            }
            writer.finish().unwrap();
        }
        let extracted_zip = extract_binaries_from_zip(
            &zip_path,
            &dir.path().join("out-zip"),
            &["deskmesh-desktop.exe", "deskmesh.exe"],
        )
        .unwrap();
        assert_eq!(extracted_zip.len(), 2);

        let evil_zip = dir.path().join("evil.zip");
        {
            let file = File::create(&evil_zip).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file("../deskmesh-desktop.exe", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"evil").unwrap();
            writer.finish().unwrap();
        }
        assert!(
            extract_binaries_from_zip(
                &evil_zip,
                &dir.path().join("out-evil"),
                &["deskmesh-desktop.exe"]
            )
            .is_err()
        );
    }
}
