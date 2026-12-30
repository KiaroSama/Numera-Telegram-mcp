//! Private, size-bounded runtime logging. Only application events are enabled;
//! dependency protocol traces and tool arguments are never written to this log.
use anyhow::{Context, Result, bail};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tracing_subscriber::fmt::MakeWriter;
#[cfg(test)]
#[path = "../tests/unit/logging.rs"]
mod tests;
struct Destination {
    path: PathBuf,
    file: Option<File>,
    bytes: u64,
    max: u64,
}
#[derive(Clone)]
struct Writer(Arc<Mutex<Destination>>);
impl<'a> MakeWriter<'a> for Writer {
    type Writer = Self;
    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}
impl Write for Writer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut target = self
            .0
            .lock()
            .map_err(|_| io::Error::other("Logging lock unavailable"))?;
        // A previous rotation may have renamed the old file before replacement
        // creation failed. Retry opening the current pathname after recovery,
        // without rotating the already retained generation a second time.
        if target.file.is_none() {
            let file = private_open(&target.path)?;
            target.bytes = file.metadata()?.len();
            target.file = Some(file);
        }
        let text = std::str::from_utf8(bytes).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "Runtime log event is not UTF-8")
        })?;
        let mut offset = 0;
        while offset < bytes.len() {
            let remaining = target.max.saturating_sub(target.bytes);
            let mut count = usize::try_from(remaining)
                .unwrap_or(usize::MAX)
                .min(bytes.len() - offset);
            while count > 0 && !text.is_char_boundary(offset + count) {
                count -= 1;
            }
            if count == 0 {
                if target.bytes == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Log byte budget cannot contain one UTF-8 character",
                    ));
                }
                target.rotate()?;
                continue;
            }
            target
                .file
                .as_mut()
                .ok_or_else(|| io::Error::other("Runtime log is closed"))?
                .write_all(&bytes[offset..offset + count])?;
            target.bytes += count as u64;
            offset += count;
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0
            .lock()
            .map_err(|_| io::Error::other("Logging lock unavailable"))?
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("Runtime log is closed"))?
            .flush()
    }
}
impl Destination {
    fn rotate(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            file.flush()?;
            drop(file);
        }
        for n in (1..3).rev() {
            let source = PathBuf::from(format!("{}.{}", self.path.display(), n));
            let destination = PathBuf::from(format!("{}.{}", self.path.display(), n + 1));
            if source.is_file() {
                if destination.exists() {
                    std::fs::remove_file(&destination)?;
                }
                std::fs::rename(source, destination)?;
            }
        }
        let previous = PathBuf::from(format!("{}.1", self.path.display()));
        if previous.exists() {
            std::fs::remove_file(&previous)?;
        }
        std::fs::rename(&self.path, previous)?;
        self.file = Some(private_open(&self.path)?);
        self.bytes = 0;
        Ok(())
    }
}
fn private_open(path: &std::path::Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    crate::state::storage::restrict(path, false)
        .map_err(|_| io::Error::other("Cannot restrict runtime log permissions"))?;
    Ok(file)
}

#[cfg(test)]
pub(crate) const LOG_FILTER: &str =
    "off,numera_telegram_mcp=info,Numera_Telegram_mcp=info,numera_grammers_secret_chat=warn";

/// Builds a bounded `EnvFilter` string that applies `level_override` only to
/// owned targets and never enables third-party wire-protocol logging.
pub(crate) fn build_log_filter(level_override: Option<&str>) -> String {
    let level = match level_override
        .map(|raw| raw.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("error") => "error",
        Some("warn") => "warn",
        Some("debug") => "debug",
        _ => "info",
    };
    format!(
        "off,numera_telegram_mcp={level},Numera_Telegram_mcp={level},numera_grammers_secret_chat=warn"
    )
}

fn use_json_format() -> bool {
    std::env::var("NUMERA_TELEGRAM_MCP_LOG_FORMAT")
        .ok()
        .is_some_and(|raw| raw.trim().eq_ignore_ascii_case("json"))
}

pub fn initialize() -> Result<()> {
    let filter = build_log_filter(
        std::env::var("NUMERA_TELEGRAM_MCP_LOG_LEVEL")
            .ok()
            .as_deref(),
    );
    let json_format = use_json_format();
    if std::env::var_os("NUMERA_TELEGRAM_MCP_LOG_FILE").is_some_and(|value| {
        value.is_empty()
            || value
                .to_str()
                .is_some_and(|text| text.eq_ignore_ascii_case("off"))
    }) {
        let result = if json_format {
            tracing_subscriber::fmt()
                .json()
                .with_current_span(true)
                .with_ansi(false)
                .with_env_filter(filter)
                .with_writer(std::io::stderr)
                .try_init()
        } else {
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_env_filter(filter)
                .with_writer(std::io::stderr)
                .try_init()
        };
        result.map_err(|_| anyhow::anyhow!("Runtime logging could not be initialized"))?;
        return Ok(());
    }
    let state = crate::state::State::global()?;
    let path = std::env::var_os("NUMERA_TELEGRAM_MCP_LOG_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| state.root().join("mcp.log"));
    crate::state::validate_path_syntax(&path)
        .context("Runtime log must remain in private state")?;
    if !path.is_absolute() {
        bail!("Runtime log must remain in private state");
    }
    let resolved = crate::state::canonical_existing(&path)
        .context("Runtime log must remain in private state")?;
    if !resolved.starts_with(state.root()) {
        bail!("Runtime log must remain in private state");
    }
    let parent = resolved
        .parent()
        .context("Runtime log has no parent directory")?;
    std::fs::create_dir_all(parent)?;
    let parent_meta = parent.symlink_metadata()?;
    if crate::fs_private::is_reparse_or_symlink(&parent_meta) || !parent_meta.is_dir() {
        bail!("Runtime log directory must be a regular directory");
    }
    if !parent.canonicalize()?.starts_with(state.root()) {
        bail!("Runtime log directory escapes private state");
    }
    if resolved
        .symlink_metadata()
        .is_ok_and(|m| crate::fs_private::is_reparse_or_symlink(&m) || !m.is_file())
    {
        bail!("Runtime log must be a regular file");
    }
    let max = std::env::var("NUMERA_TELEGRAM_MCP_LOG_MAX_BYTES")
        .ok()
        .map(|s| s.parse::<u64>())
        .transpose()
        .context("Invalid runtime log byte limit")?
        .unwrap_or(1024 * 1024);
    if !(4096..=100 * 1024 * 1024).contains(&max) {
        bail!("Runtime log limit must be between 4 KiB and 100 MiB");
    }
    let file = private_open(&path)?;
    let bytes = file.metadata()?.len();
    let writer = Writer(Arc::new(Mutex::new(Destination {
        path,
        file: Some(file),
        bytes,
        max,
    })));
    let result = if json_format {
        tracing_subscriber::fmt()
            .json()
            .with_current_span(true)
            .with_ansi(false)
            .with_env_filter(filter)
            .with_writer(writer)
            .try_init()
    } else {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_env_filter(filter)
            .with_writer(writer)
            .try_init()
    };
    result.map_err(|_| anyhow::anyhow!("Runtime logging could not be initialized"))?;
    Ok(())
}

#[cfg(test)]
mod filter_tests {
    use super::LOG_FILTER;

    #[test]
    fn log_filter_surfaces_secret_chat_warnings() {
        assert!(LOG_FILTER.contains("numera_grammers_secret_chat=warn"));
        assert!(!LOG_FILTER.contains("operator_plugin"));
        assert!(tracing_subscriber::EnvFilter::try_new(LOG_FILTER).is_ok());
    }
}
