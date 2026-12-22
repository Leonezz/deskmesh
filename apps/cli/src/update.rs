use anyhow::{Context, Result, bail};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Result summary returned after an atomic binary self-update.
#[derive(Debug, Clone)]
pub struct UpdateReport {
    pub target_bin: PathBuf,
    pub sha256: String,
    pub bytes: u64,
    pub backup_path: Option<PathBuf>,
}

/// Compute lowercase hex SHA-256 digest and byte size of a file.
pub fn compute_file_sha256(path: &Path) -> Result<(u64, String)> {
    let mut file =
        File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .with_context(|| format!("failed to read {}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((total, hex::encode(hasher.finalize())))
}

/// Map `(os, arch)` to the release archive suffix emitted by `.github/workflows/release.yml`.
pub fn asset_suffix_for_platform(os: &str, arch: &str) -> Result<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("aarch64-apple-darwin.tar.gz"),
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu.tar.gz"),
        ("windows", "x86_64") => Ok("x86_64-pc-windows-msvc.zip"),
        _ => bail!("unsupported platform for GitHub release OTA: {os}/{arch}"),
    }
}

/// Return the expected archive name for a given release tag and platform.
#[cfg(test)]
pub fn asset_name_for_platform(tag: &str, os: &str, arch: &str) -> Result<String> {
    let suffix = asset_suffix_for_platform(os, arch)?;
    Ok(format!("deskmesh-{tag}-{suffix}"))
}

/// Atomically replace `target_bin` with `new_bin`, verifying optional SHA-256 first.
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
    let staged_path = parent.join(format!("{file_name}.new.{}", std::process::id()));
    let backup_path = parent.join(format!("{file_name}.bak"));

    fs::copy(new_bin, &staged_path).with_context(|| {
        format!(
            "failed to stage {} -> {}",
            new_bin.display(),
            staged_path.display()
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&staged_path)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&staged_path, perms)?;
    }

    let created_backup = if target_bin.exists() {
        if backup_path.exists() {
            let _ = fs::remove_file(&backup_path);
        }
        // Copy backup on Unix so replacement works even if target is currently executing;
        // on Windows rename the running executable aside first.
        #[cfg(unix)]
        {
            fs::copy(target_bin, &backup_path).with_context(|| {
                format!(
                    "failed to back up {} -> {}",
                    target_bin.display(),
                    backup_path.display()
                )
            })?;
        }
        #[cfg(windows)]
        {
            fs::rename(target_bin, &backup_path).with_context(|| {
                format!(
                    "failed to move running binary {} -> {}",
                    target_bin.display(),
                    backup_path.display()
                )
            })?;
        }
        Some(backup_path)
    } else {
        None
    };

    if let Err(err) = fs::rename(&staged_path, target_bin) {
        let _ = fs::remove_file(&staged_path);
        #[cfg(windows)]
        if let Some(ref bak) = created_backup {
            let _ = fs::rename(bak, target_bin);
        }
        return Err(err).with_context(|| {
            format!(
                "failed to atomically replace {} with {}",
                target_bin.display(),
                staged_path.display()
            )
        });
    }

    Ok(UpdateReport {
        target_bin: target_bin.to_path_buf(),
        sha256: actual_sha256,
        bytes,
        backup_path: created_backup,
    })
}

fn fetch_release_json(repo: &str, tag: Option<&str>) -> Result<Value> {
    let url = match tag {
        Some(t) => format!("https://api.github.com/repos/{repo}/releases/tags/{t}"),
        None => format!("https://api.github.com/repos/{repo}/releases/latest"),
    };
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: deskmesh-updater",
            &url,
        ])
        .output()
        .context("failed to execute curl to query GitHub Releases")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("GitHub Releases query failed ({url}): {}", stderr.trim());
    }
    serde_json::from_slice(&output.stdout).context("invalid JSON from GitHub Releases API")
}

fn find_matching_asset_url(release: &Value, os: &str, arch: &str) -> Result<Option<String>> {
    let suffix = asset_suffix_for_platform(os, arch)?;
    let Some(assets) = release.get("assets").and_then(|v| v.as_array()) else {
        return Ok(None);
    };
    for asset in assets {
        let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name.starts_with("deskmesh-") && name.ends_with(suffix) {
            if let Some(url) = asset.get("browser_download_url").and_then(|v| v.as_str()) {
                return Ok(Some(url.to_string()));
            }
        }
    }
    Ok(None)
}

/// Query GitHub Releases for the latest release tag and matching asset download URL.
pub fn check_github_latest(repo: &str) -> Result<(String, Option<String>)> {
    let release = fetch_release_json(repo, None)?;
    let tag = release
        .get("tag_name")
        .and_then(|v| v.as_str())
        .context("release JSON missing tag_name")?
        .to_string();
    let asset_url = find_matching_asset_url(&release, std::env::consts::OS, std::env::consts::ARCH)?;
    Ok((tag, asset_url))
}

/// Download a release archive from GitHub Releases, extract `deskmesh`, and apply it atomically.
pub fn update_from_github(
    repo: &str,
    tag: Option<&str>,
    target_bin: &Path,
) -> Result<(String, UpdateReport)> {
    let release = fetch_release_json(repo, tag)?;
    let release_tag = release
        .get("tag_name")
        .and_then(|v| v.as_str())
        .context("release JSON missing tag_name")?
        .to_string();
    let asset_url = find_matching_asset_url(&release, std::env::consts::OS, std::env::consts::ARCH)?
        .with_context(|| {
            format!(
                "release {release_tag} has no asset for {}/{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        })?;

    let tmp_dir = std::env::temp_dir().join(format!("deskmesh-ota-{}", std::process::id()));
    if tmp_dir.exists() {
        let _ = fs::remove_dir_all(&tmp_dir);
    }
    fs::create_dir_all(&tmp_dir)?;

    let archive_name = asset_url.rsplit('/').next().unwrap_or("release-archive");
    let archive_path = tmp_dir.join(archive_name);

    let dl_status = Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&archive_path)
        .arg(&asset_url)
        .status()
        .context("failed to run curl to download release archive")?;
    if !dl_status.success() {
        let _ = fs::remove_dir_all(&tmp_dir);
        bail!("failed to download release asset: {asset_url}");
    }

    let extract_dir = tmp_dir.join("extracted");
    fs::create_dir_all(&extract_dir)?;

    #[cfg(unix)]
    {
        let status = Command::new("tar")
            .args(["-xzf"])
            .arg(&archive_path)
            .arg("-C")
            .arg(&extract_dir)
            .status()
            .context("failed to run tar to extract release archive")?;
        if !status.success() {
            let _ = fs::remove_dir_all(&tmp_dir);
            bail!("tar extraction failed for {}", archive_path.display());
        }
    }

    #[cfg(windows)]
    {
        let script = format!(
            "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
            archive_path.display(),
            extract_dir.display()
        );
        let status = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .status()
            .context("failed to run PowerShell Expand-Archive")?;
        if !status.success() {
            let _ = fs::remove_dir_all(&tmp_dir);
            bail!(
                "Expand-Archive failed for {}",
                archive_path.display()
            );
        }
    }

    let bin_name = if cfg!(windows) {
        "deskmesh.exe"
    } else {
        "deskmesh"
    };
    let extracted_bin = extract_dir.join(bin_name);
    let report = apply_binary_update(&extracted_bin, target_bin, None);
    let _ = fs::remove_dir_all(&tmp_dir);
    Ok((release_tag, report?))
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
        let label = format!("gui/{uid}/com.deskmesh.node");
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
        println!("Service restart on Windows: restart the DeskMesh Node service or scheduled task manually.");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_name_matches_release_workflow() {
        assert_eq!(
            asset_name_for_platform("v0.2.0", "macos", "aarch64").unwrap(),
            "deskmesh-v0.2.0-aarch64-apple-darwin.tar.gz"
        );
        assert_eq!(
            asset_name_for_platform("v0.2.0", "linux", "x86_64").unwrap(),
            "deskmesh-v0.2.0-x86_64-unknown-linux-gnu.tar.gz"
        );
        assert_eq!(
            asset_name_for_platform("v0.2.0", "windows", "x86_64").unwrap(),
            "deskmesh-v0.2.0-x86_64-pc-windows-msvc.zip"
        );
        assert!(asset_name_for_platform("v0.2.0", "linux", "arm").is_err());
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

        assert_eq!(fs::read(&target).expect("read target"), b"new-binary-payload");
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
