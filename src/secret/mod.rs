#![forbid(unsafe_code)]

mod export;
mod history;
pub(crate) use history::meta::sanitize_incoming_filename;
mod migration;
mod receipts;
mod runtime;

pub use export::ExportFormat;
pub use history::SecretHistory;
pub(crate) use history::external::parse_external_document_value;
#[cfg(test)]
pub(crate) use migration::open_store;
pub use migration::{
    CustodyUpgrade, CustodyUpgradeRefusal, migrate_legacy, open_store_with_legacy,
    restore_pre_upgrade_v2_snapshot,
};
pub(crate) use migration::{
    custody_dir, custody_startup_error, has_legacy, legacy_owner, migrate_legacy_with_v1,
};
pub(crate) use runtime::{Prepared, legacy_session_binding, session_binding};
pub use runtime::{SecretRuntime, auth_key_tag};

use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

const MAX_BYTES: usize = 64 * 1024 * 1024;

#[doc(hidden)]
pub const HISTORY_HANDLER_LABEL: &str = "mcp_history";

pub(crate) const CHAT_OFFSET: i64 = 2_000_000_000_000;

pub(crate) fn wire_chat_id(value: i64) -> Option<i32> {
    let wire = match value {
        ..=-1_000_000_000_000 => value + CHAT_OFFSET,
        1_000_000_000_000.. => value - CHAT_OFFSET,
        _ => value,
    };
    i32::try_from(wire).ok().filter(|id| *id != 0)
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                !metadata.file_type().is_symlink(),
                "Secret-chat path contains a symbolic link"
            );
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    metadata.file_attributes() & 0x400 == 0,
                    "Secret-chat path contains a reparse point"
                );
            }
            Ok(Some(metadata))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).context("Cannot inspect secret-chat path"),
    }
}

fn plain_file(path: &Path) -> Result<bool> {
    let Some(metadata) = metadata(path)? else {
        return Ok(false);
    };
    ensure!(metadata.is_file(), "Secret-chat path is not a regular file");
    Ok(true)
}

fn private_directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => {
            crate::state::storage::restrict(path, true)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error).context("Cannot create secret-chat directory"),
    }
    crate::state::storage::sync_directory(
        path.parent()
            .context("Secret-chat directory has no parent")?,
    )?;
    ensure!(
        metadata(path)?.is_some_and(|m| m.is_dir()),
        "Secret-chat directory is not a regular directory"
    );
    Ok(())
}

fn read_private(path: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    if !plain_file(path)? {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= limit,
        "Secret-chat file exceeds its byte budget"
    );
    Ok(Some(bytes))
}

pub(super) fn read_independent_private(path: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    if !plain_file(path)? {
        return Ok(None);
    }
    let mut file = migration::locks::open_private_options(false)
        .open(path)
        .context("Cannot open secret-chat backup")?;
    crate::state::storage::ensure_independent_regular_file(&file)?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(limit.saturating_add(1) as u64)
        .read_to_end(&mut bytes)?;
    crate::state::storage::ensure_independent_regular_file(&file)?;
    ensure!(
        bytes.len() <= limit,
        "Secret-chat file exceeds its byte budget"
    );
    Ok(Some(bytes))
}

fn write_atomic(path: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    let parent = path.parent().context("Secret-chat output has no parent")?;
    plain_file(path)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    crate::state::storage::restrict(temp.path(), false)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    if replace {
        temp.persist(path).map_err(|error| error.error)?;
    } else {
        temp.persist_noclobber(path).map_err(|error| error.error)?;
    }
    crate::state::storage::sync_directory(parent).context(
        "Secret-chat file was published but directory durability could not be confirmed",
    )?;
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/secret_mod.rs"]
mod tests;
