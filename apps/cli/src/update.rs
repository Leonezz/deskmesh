use anyhow::{Context, Result, bail};
use deskmesh_transport::hash_file_sync;
use flate2::read::GzDecoder;
use serde_json::Value;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
#[cfg(unix)]
use std::process::Command;
use tar::Archive;
use tempfile::NamedTempFile;
use zip::ZipArchive;

/// Result summary returned after an atomic binary self-update.
#[derive(Debug, Clone)]
pub struct UpdateReport {
    pub target_bin: PathBuf,
    pub sha256: String,
    pub bytes: u64,
    pub backup_path: Option<PathBuf>,
}

/// Compute lowercase hex SHA-256 digest and byte size via `deskmesh_transport::hash_file_sync`.
pub fn compute_file_sha256(path: &Path) -> Result<(u64, String)> {
    hash_file_sync(path).map_err(|err| anyhow::anyhow!(err))
}

/// Map `(os, arch, is_musl)` to the release archive suffix emitted by `.github/workflows/release.yml`.
pub fn asset_suffix_for_target(os: &str, arch: &str, is_musl: bool) -> Result<&'static str> {
    match (os, arch, is_musl) {
        ("macos", "aarch64", _) => Ok("aarch64-apple-darwin.tar.gz"),
        ("linux", "x86_64", true) => Ok("x86_64-unknown-linux-musl.tar.gz"),
        ("linux", "x86_64", false) => Ok("x86_64-unknown-linux-gnu.tar.gz"),
        ("windows", "x86_64", _) => Ok("x86_64-pc-windows-msvc.zip"),
        _ => bail!("unsupported platform for GitHub release OTA: {os}/{arch}"),
    }
}

/// Map `(os, arch)` to the release archive suffix emitted by `.github/workflows/release.yml`.
pub fn asset_suffix_for_platform(os: &str, arch: &str) -> Result<&'static str> {
    asset_suffix_for_target(os, arch, cfg!(target_env = "musl"))
}

/// Return the expected archive name for a given release tag and platform.
#[cfg(test)]
pub fn asset_name_for_platform(tag: &str, os: &str, arch: &str) -> Result<String> {
    let suffix = asset_suffix_for_platform(os, arch)?;
    Ok(format!("deskmesh-{tag}-{suffix}"))
}

fn is_safe_archive_path(path: &Path) -> bool {
    path.components().all(|c| {
        !matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

/// Safely extract `bin_name` from a `.tar.gz` archive using pure Rust (`flate2` + `tar`).
pub fn extract_binary_from_tar_gz(
    archive_path: &Path,
    bin_name: &str,
    dest_dir: &Path,
) -> Result<PathBuf> {
    fs::create_dir_all(dest_dir)?;
    let file = File::open(archive_path)
        .with_context(|| format!("failed to open archive {}", archive_path.display()))?;
    let mut archive = Archive::new(GzDecoder::new(file));

    for entry in archive.entries().context("failed to read tar entries")? {
        let mut entry = entry.context("invalid tar entry")?;
        let path = entry.path().context("invalid tar entry path")?.into_owned();
        if !is_safe_archive_path(&path) {
            bail!("unsafe path in tar archive: {}", path.display());
        }
        if path.file_name().and_then(|n| n.to_str()) == Some(bin_name) {
            let dest = dest_dir.join(bin_name);
            let mut out = File::create(&dest)?;
            io::copy(&mut entry, &mut out)?;
            return Ok(dest);
        }
    }

    bail!(
        "binary '{bin_name}' not found in {}",
        archive_path.display()
    )
}

/// Safely extract `bin_name` from a `.zip` archive using pure Rust (`zip`).
pub fn extract_binary_from_zip(
    archive_path: &Path,
    bin_name: &str,
    dest_dir: &Path,
) -> Result<PathBuf> {
    fs::create_dir_all(dest_dir)?;
    let file = File::open(archive_path)
        .with_context(|| format!("failed to open archive {}", archive_path.display()))?;
    let mut archive = ZipArchive::new(file).context("failed to read zip archive")?;

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).context("invalid zip entry")?;
        let Some(path) = entry.enclosed_name() else {
            bail!(
                "unsafe path in zip archive: {}",
                entry.name().unwrap_or_default()
            );
        };
        if path.file_name().and_then(|n| n.to_str()) == Some(bin_name) {
            let dest = dest_dir.join(bin_name);
            let mut out = File::create(&dest)?;
            io::copy(&mut entry, &mut out)?;
            return Ok(dest);
        }
    }

    bail!(
        "binary '{bin_name}' not found in {}",
        archive_path.display()
    )
}

fn is_current_executable(target_bin: &Path) -> bool {
    let Ok(current) = std::env::current_exe() else {
        return false;
    };
    match (fs::canonicalize(&current), fs::canonicalize(target_bin)) {
        (Ok(a), Ok(b)) => a == b,
        _ => current == target_bin,
    }
}

/// Atomically replace `target_bin` with `new_bin`, verifying optional SHA-256 first.
///
/// Uses `self_replace` when replacing the currently executing binary so running-file locks
/// (especially on Windows) are handled safely.
pub fn apply_binary_update(
    new_bin: &Path,
    target_bin: &Path,
    expected_sha256: Option<&str>,
) -> Result<UpdateReport> {
    if !new_bin.exists() {
        bail!("update binary does not exist: {}", new_bin.display());
    }
    let (bytes, actual_sha256) = compute_file_sha256(new_bin)?;
    if bytes == 0 {
        bail!("update binary is empty: {}", new_bin.display());
    }
    if let Some(expected) = expected_sha256 {
        let normalized = expected.trim().to_ascii_lowercase();
        if actual_sha256 != normalized {
            bail!(
                "SHA-256 mismatch for {}: expected {normalized}, got {actual_sha256}",
                new_bin.display()
            );
        }
    }

    if target_bin
        .to_string_lossy()
        .contains(".app/Contents/MacOS/")
    {
        eprintln!(
            "Warning: replacing a binary inside a signed macOS .app bundle ({}) can invalidate code signatures and TCC permissions. Prefer updating via the signed DMG.",
            target_bin.display()
        );
    }

    let parent = target_bin
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("failed to create directory {}", parent.display()))?;

    let file_name = target_bin
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("deskmesh");
    let backup_path = parent.join(format!("{file_name}.bak"));

    let mut staged = NamedTempFile::new_in(parent).context("failed to create staged temp file")?;
    let mut src = File::open(new_bin)?;
    io::copy(&mut src, &mut staged)
        .with_context(|| format!("failed to stage {}", new_bin.display()))?;
    staged.as_file().sync_all()?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(staged.path())?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(staged.path(), perms)?;
    }

    let created_backup = if target_bin.exists() {
        if backup_path.exists() {
            let _ = fs::remove_file(&backup_path);
        }
        fs::copy(target_bin, &backup_path).with_context(|| {
            format!(
                "failed to back up {} -> {}",
                target_bin.display(),
                backup_path.display()
            )
        })?;
        Some(backup_path)
    } else {
        None
    };

    if is_current_executable(target_bin) {
        self_replace::self_replace(staged.path()).with_context(|| {
            format!(
                "failed to self-replace running executable {}",
                target_bin.display()
            )
        })?;
    } else {
        staged.persist(target_bin).map_err(|err| {
            anyhow::anyhow!(
                "failed to atomically replace {}: {}",
                target_bin.display(),
                err.error
            )
        })?;
    }

    Ok(UpdateReport {
        target_bin: target_bin.to_path_buf(),
        sha256: actual_sha256,
        bytes,
        backup_path: created_backup,
    })
}

fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent("deskmesh-updater")
        .build()
        .context("failed to build HTTP client")
}

async fn fetch_release_json(repo: &str, tag: Option<&str>) -> Result<Value> {
    let url = match tag {
        Some(t) => format!("https://api.github.com/repos/{repo}/releases/tags/{t}"),
        None => format!("https://api.github.com/repos/{repo}/releases/latest"),
    };
    let resp = http_client()?
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .with_context(|| format!("failed to query GitHub Releases ({url})"))?;
    let resp = resp
        .error_for_status()
        .with_context(|| format!("GitHub Releases returned error for {url}"))?;
    resp.json::<Value>()
        .await
        .context("invalid JSON from GitHub Releases API")
}

fn find_matching_asset_url(release: &Value, os: &str, arch: &str) -> Result<Option<String>> {
    let suffix = asset_suffix_for_platform(os, arch)?;
    let Some(assets) = release.get("assets").and_then(|v| v.as_array()) else {
        return Ok(None);
    };
    for asset in assets {
        let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name.starts_with("deskmesh-")
            && name.ends_with(suffix)
            && let Some(url) = asset.get("browser_download_url").and_then(|v| v.as_str())
        {
            return Ok(Some(url.to_string()));
        }
    }
    Ok(None)
}

/// Query GitHub Releases for the latest release tag and matching asset download URL.
pub async fn check_github_latest(repo: &str) -> Result<(String, Option<String>)> {
    let release = fetch_release_json(repo, None).await?;
    let tag = release
        .get("tag_name")
        .and_then(|v| v.as_str())
        .context("release JSON missing tag_name")?
        .to_string();
    let asset_url =
        find_matching_asset_url(&release, std::env::consts::OS, std::env::consts::ARCH)?;
    Ok((tag, asset_url))
}

/// Download a release archive from GitHub Releases over pure-Rust TLS, extract `deskmesh`, and
/// apply it atomically.
pub async fn update_from_github(
    repo: &str,
    tag: Option<&str>,
    target_bin: &Path,
) -> Result<(String, UpdateReport)> {
    let release = fetch_release_json(repo, tag).await?;
    let release_tag = release
        .get("tag_name")
        .and_then(|v| v.as_str())
        .context("release JSON missing tag_name")?
        .to_string();
    let asset_url =
        find_matching_asset_url(&release, std::env::consts::OS, std::env::consts::ARCH)?
            .with_context(|| {
                format!(
                    "release {release_tag} has no asset for {}/{}",
                    std::env::consts::OS,
                    std::env::consts::ARCH
                )
            })?;

    let tmp_dir = tempfile::tempdir().context("failed to create temp dir for OTA download")?;
    let archive_name = asset_url.rsplit('/').next().unwrap_or("release-archive");
    let archive_path = tmp_dir.path().join(archive_name);

    let bytes = http_client()?
        .get(&asset_url)
        .send()
        .await
        .with_context(|| format!("failed to download release asset: {asset_url}"))?
        .error_for_status()
        .with_context(|| format!("release download returned error: {asset_url}"))?
        .bytes()
        .await
        .context("failed to read release archive body")?;
    tokio::fs::write(&archive_path, &bytes).await?;

    let extract_dir = tmp_dir.path().join("extracted");
    let bin_name = if cfg!(windows) {
        "deskmesh.exe"
    } else {
        "deskmesh"
    };
    let archive_clone = archive_path.clone();
    let target_clone = target_bin.to_path_buf();
    let is_zip = archive_name.ends_with(".zip");

    let report = tokio::task::spawn_blocking(move || {
        let extracted_bin = if is_zip {
            extract_binary_from_zip(&archive_clone, bin_name, &extract_dir)?
        } else {
            extract_binary_from_tar_gz(&archive_clone, bin_name, &extract_dir)?
        };
        apply_binary_update(&extracted_bin, &target_clone, None)
    })
    .await
    .context("OTA extract/apply task join failed")??;

    Ok((release_tag, report))
}

/// Restart the background DeskMesh node service on supported platforms.
pub fn restart_local_service() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let status = Command::new("systemctl")
            .args(["--user", "restart", "deskmesh-node.service"])
            .status()
            .context("failed to invoke systemctl --user restart deskmesh-node.service")?;
        if !status.success() {
            bail!("systemctl --user restart deskmesh-node.service failed with status {status}");
        }
        println!("Restarted systemd user service: deskmesh-node.service");
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let uid = Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "501".to_string());
        let home = std::env::var("HOME").unwrap_or_default();
        let canonical = "io.github.leonezz.deskmesh.node";
        let canonical_plist =
            PathBuf::from(&home).join(format!("Library/LaunchAgents/{canonical}.plist"));
        let legacy_plist =
            PathBuf::from(&home).join("Library/LaunchAgents/com.deskmesh.node.plist");
        let selected = if canonical_plist.exists() {
            Some(canonical)
        } else if legacy_plist.exists() {
            Some("com.deskmesh.node")
        } else {
            None
        };
        let Some(svc_label) = selected else {
            println!(
                "No DeskMesh LaunchAgent found; run `deskmesh service install` or relaunch DeskMesh.app to apply the update."
            );
            return Ok(());
        };
        let label = format!("gui/{uid}/{svc_label}");
        let status = Command::new("launchctl")
            .args(["kickstart", "-k", &label])
            .status()
            .context("failed to invoke launchctl kickstart")?;
        if !status.success() {
            bail!("launchctl kickstart -k {label} failed with status {status}");
        }
        println!("Restarted launchd service: {label}");
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        use std::process::Command;

        let installed = Command::new("sc.exe")
            .args(["query", "DeskMeshNode"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !installed {
            println!(
                "Windows service 'DeskMeshNode' is not installed; restart DeskMesh.app or run `deskmesh service install --elevate`."
            );
            return Ok(());
        }
        let _ = Command::new("sc.exe")
            .args(["stop", "DeskMeshNode"])
            .status();
        std::thread::sleep(std::time::Duration::from_millis(800));
        let status = Command::new("sc.exe")
            .args(["start", "DeskMeshNode"])
            .status()
            .context("failed to invoke sc.exe start DeskMeshNode")?;
        if !status.success() {
            bail!("sc.exe start DeskMeshNode failed with status {status}");
        }
        println!("Restarted Windows service: DeskMeshNode");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn asset_name_matches_release_workflow() {
        assert_eq!(
            asset_name_for_platform("v0.2.0", "macos", "aarch64").unwrap(),
            "deskmesh-v0.2.0-aarch64-apple-darwin.tar.gz"
        );
        assert_eq!(
            asset_suffix_for_target("linux", "x86_64", false).unwrap(),
            "x86_64-unknown-linux-gnu.tar.gz"
        );
        assert_eq!(
            asset_suffix_for_target("linux", "x86_64", true).unwrap(),
            "x86_64-unknown-linux-musl.tar.gz"
        );
        assert_eq!(
            asset_name_for_platform("v0.2.0", "windows", "x86_64").unwrap(),
            "deskmesh-v0.2.0-x86_64-pc-windows-msvc.zip"
        );
        assert!(asset_name_for_platform("v0.2.0", "linux", "arm").is_err());
    }

    #[test]
    fn extract_tar_gz_and_zip_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");

        // Build tar.gz archive in pure Rust.
        let tgz_path = dir.path().join("release.tar.gz");
        {
            let file = File::create(&tgz_path).unwrap();
            let enc = GzEncoder::new(file, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let data = b"tar-binary-payload";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "deskmesh", &data[..])
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let extracted_tgz =
            extract_binary_from_tar_gz(&tgz_path, "deskmesh", &dir.path().join("out-tgz"))
                .expect("extract tar.gz");
        assert_eq!(fs::read(extracted_tgz).unwrap(), b"tar-binary-payload");

        // Build zip archive in pure Rust.
        let zip_path = dir.path().join("release.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file("deskmesh.exe", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"zip-binary-payload").unwrap();
            writer.finish().unwrap();
        }
        let extracted_zip =
            extract_binary_from_zip(&zip_path, "deskmesh.exe", &dir.path().join("out-zip"))
                .expect("extract zip");
        assert_eq!(fs::read(extracted_zip).unwrap(), b"zip-binary-payload");
    }

    #[test]
    fn extract_zip_rejects_path_traversal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let zip_path = dir.path().join("evil.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file("../deskmesh.exe", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"evil").unwrap();
            writer.finish().unwrap();
        }
        assert!(extract_binary_from_zip(&zip_path, "deskmesh.exe", dir.path()).is_err());
    }

    #[test]
    fn apply_binary_update_swaps_and_creates_backup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("deskmesh");
        let candidate = dir.path().join("deskmesh-new");

        fs::write(&target, b"old-binary").expect("write old");
        fs::write(&candidate, b"new-binary-payload").expect("write new");

        let (_, sha) = compute_file_sha256(&candidate).expect("sha256");
        let report = apply_binary_update(&candidate, &target, Some(&sha)).expect("apply update");

        assert_eq!(
            fs::read(&target).expect("read target"),
            b"new-binary-payload"
        );
        assert_eq!(report.bytes, b"new-binary-payload".len() as u64);
        assert_eq!(report.sha256, sha);

        let backup = report.backup_path.expect("backup created");
        assert_eq!(fs::read(&backup).expect("read backup"), b"old-binary");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).expect("meta").permissions().mode();
            assert_eq!(mode & 0o111, 0o111);
        }
    }

    #[test]
    fn apply_binary_update_rejects_sha256_mismatch_without_touching_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("deskmesh");
        let candidate = dir.path().join("deskmesh-new");

        fs::write(&target, b"original").expect("write original");
        fs::write(&candidate, b"tampered").expect("write tampered");

        let err = apply_binary_update(
            &candidate,
            &target,
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
        )
        .expect_err("must fail on sha mismatch");

        assert!(err.to_string().contains("SHA-256 mismatch"));
        assert_eq!(fs::read(&target).expect("read target"), b"original");
    }
}
