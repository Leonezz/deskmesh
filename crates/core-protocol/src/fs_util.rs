use std::fs;
use std::io::{self, Write};
use std::path::Path;
use tempfile::NamedTempFile;

/// Atomically write `bytes` to `path` using a unique temporary file in the same directory.
///
/// When `secret` is `true`, Unix permissions are restricted to `0o600` before persisting.
pub fn atomic_write(path: &Path, bytes: &[u8], secret: bool) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;

    #[cfg(unix)]
    if secret {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o600))?;
    }

    #[cfg(not(unix))]
    let _ = secret;

    tmp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_creates_and_overwrites_safely() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("nested").join("secret.txt");

        atomic_write(&target, b"first", true).expect("first write");
        assert_eq!(fs::read(&target).expect("read"), b"first");

        atomic_write(&target, b"second", true).expect("overwrite");
        assert_eq!(fs::read(&target).expect("read"), b"second");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
