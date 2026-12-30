//! Pure leaf filesystem privacy guards shared across state, secret, session, and CLI layers.
//!
//! Unifies symlink and Windows NTFS reparse-point (`FILE_ATTRIBUTE_REPARSE_POINT`, `0x0400`)
//! checks, atomic private writes, and a single audited Windows read-only attribute clearer.

use anyhow::{Context, Result, bail, ensure};
use std::fs::{self, Metadata};
use std::io::Write;
use std::path::Path;

/// Windows `FILE_ATTRIBUTE_REPARSE_POINT` bit matching NTFS junctions and symlinks.
#[cfg(windows)]
pub const WINDOWS_REPARSE_POINT_ATTR: u32 = 0x0400;

/// Returns `true` if `meta` represents a symbolic link or (on Windows) a reparse point/junction.
pub fn is_reparse_or_symlink(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & WINDOWS_REPARSE_POINT_ATTR != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Validates that an existing path is neither a symlink nor a Windows reparse point,
/// and matches the expected directory vs regular-file kind. Returns `Ok(None)` if absent.
pub fn plain_metadata(path: &Path, label: &str) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                !meta.file_type().is_symlink(),
                "{label} path contains a symbolic link"
            );
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    meta.file_attributes() & WINDOWS_REPARSE_POINT_ATTR == 0,
                    "{label} path contains a reparse point"
                );
            }
            Ok(Some(meta))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Cannot inspect {label} path")),
    }
}

/// Ensures an existing entry at `path` is a plain directory (`expect_dir = true`)
/// or plain regular file (`expect_dir = false`), rejecting symlinks and junctions.
pub fn ensure_plain_entry(path: &Path, expect_dir: bool, label: &str) -> Result<Option<Metadata>> {
    let Some(meta) = plain_metadata(path, label)? else {
        return Ok(None);
    };
    if expect_dir {
        ensure!(meta.is_dir(), "{label} path is not a regular directory");
    } else {
        ensure!(meta.is_file(), "{label} path is not a regular file");
    }
    Ok(Some(meta))
}

/// Rejects any symlink or Windows reparse point at `path` when present (errors on `NotFound` ignored).
pub fn reject_link_if_present(path: &Path, message: &str) -> Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|meta| is_reparse_or_symlink(&meta)) {
        bail!("{message}");
    }
    Ok(())
}

/// Writes `bytes` atomically via a private temp file in `path`'s parent directory,
/// syncing file bytes before rename and syncing the parent directory afterward.
/// Callers supply `restrict_file` and `sync_dir` so this leaf module stays cycle-free.
pub fn write_private_atomic(
    path: &Path,
    bytes: &[u8],
    replace: bool,
    label: &str,
    restrict_file: impl Fn(&Path) -> Result<()>,
    sync_dir: impl Fn(&Path) -> Result<()>,
) -> Result<()> {
    let parent = path
        .parent()
        .with_context(|| format!("{label} output has no parent"))?;
    ensure_plain_entry(path, false, label)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    restrict_file(temp.path())?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    if replace {
        temp.persist(path).map_err(|error| error.error)?;
    } else {
        temp.persist_noclobber(path).map_err(|error| error.error)?;
    }
    sync_dir(parent).with_context(|| {
        format!("{label} file was published but directory durability could not be confirmed")
    })?;
    Ok(())
}

/// Clears the Windows `FILE_ATTRIBUTE_READONLY` bit on a test/migration fixture file
/// so atomic cleanup/replacement succeeds. POSIX uses owner-write mode bits instead.
#[cfg(windows)]
#[allow(clippy::permissions_set_readonly_false)]
pub(crate) fn clear_private_readonly(path: &Path) -> std::io::Result<()> {
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_readonly(false);
    fs::set_permissions(path, perms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_plain_entry_accepts_regular_file_and_dir_and_handles_missing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let missing = dir.path().join("missing.json");
        assert!(ensure_plain_entry(&missing, false, "test")?.is_none());
        let file = dir.path().join("plain.json");
        fs::write(&file, b"{}")?;
        assert!(ensure_plain_entry(&file, false, "test")?.is_some());
        assert!(ensure_plain_entry(&file, true, "test").is_err());
        assert!(ensure_plain_entry(dir.path(), true, "test")?.is_some());
        assert!(ensure_plain_entry(dir.path(), false, "test").is_err());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn rejects_windows_ntfs_junction() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("target");
        let link = dir.path().join("junction");
        fs::create_dir(&target)?;
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if !status.success() {
            return Ok(());
        }
        assert!(ensure_plain_entry(&link, true, "test").is_err());
        assert!(reject_link_if_present(&link, "junction rejected").is_err());
        let _ = fs::remove_dir(&link);
        Ok(())
    }
}
