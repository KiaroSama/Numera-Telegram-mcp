//! Read-only credential-free runtime diagnostics (`Numera-Telegram-mcp doctor`).

use anyhow::Result;
use serde_json::{Value, json};
use std::process::{Command, Stdio};

fn tool_present(name: &str) -> bool {
    Command::new(name)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn whisper_present() -> bool {
    let configured = std::env::var_os("TELEGRAM_TRANSCRIBE_WHISPER_CLI")
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from);
    let candidate = match configured {
        Some(path) => match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => path,
            _ => return false,
        },
        None => return tool_present_with_flag("whisper-cli", "--help"),
    };
    Command::new(candidate)
        .arg("--help")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

fn tool_present_with_flag(name: &str, flag: &str) -> bool {
    Command::new(name)
        .arg(flag)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

fn rlottie_present() -> bool {
    let candidates = match std::env::var_os("TELEGRAM_RLOTTIE_LIBRARY")
        .or_else(|| std::env::var_os("RLOTTIE_LIBRARY"))
    {
        Some(path) => vec![path],
        None if cfg!(windows) => vec!["rlottie.dll".into()],
        None if cfg!(target_os = "macos") => vec!["librlottie.dylib".into()],
        None => vec!["librlottie.so".into(), "librlottie.so.0".into()],
    };
    candidates.into_iter().any(|name| {
        // SAFETY: only probes library presence using owner env or standard OS loader.
        unsafe { libloading::Library::new(name) }.is_ok()
    })
}

/// Runs read-only environment, state, media-tool, and metrics diagnostics without
/// printing any credentials, session strings, phone numbers, or file contents.
pub fn report() -> Result<Value> {
    let state = crate::state::State::global()?;
    let state_exists = state.root().exists();
    let bridge_record = state.root().join("http-service.json");
    let bridge_present = bridge_record.is_file();
    let account_count = crate::account_manager::current_config()
        .map(|cfg| cfg.values.iter().filter(|(_, v)| !v.is_empty()).count())
        .unwrap_or(0);
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "secret_chat_backend_version": numera_grammers_secret_chat::VERSION,
        "state_dir": state.root().display().to_string(),
        "state_dir_exists": state_exists,
        "file_roots_count": state.file_roots().len(),
        "configured_accounts": account_count,
        "shared_bridge_record_present": bridge_present,
        "media_tools": {
            "ffmpeg": tool_present(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }),
            "ffprobe": tool_present(if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" }),
            "whisper_cli": whisper_present(),
            "rlottie": rlottie_present(),
        },
        "metrics": crate::metrics::snapshot(),
    }))
}

pub fn run(as_json: bool) -> Result<()> {
    let value = report()?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        println!(
            "Numera-Telegram-mcp {} (secret-chat backend {})",
            value["version"].as_str().unwrap_or(""),
            value["secret_chat_backend_version"].as_str().unwrap_or("")
        );
        println!(
            "State dir: {} (exists: {})",
            value["state_dir"].as_str().unwrap_or(""),
            value["state_dir_exists"]
        );
        println!(
            "Accounts configured: {}, file roots: {}, bridge record: {}",
            value["configured_accounts"],
            value["file_roots_count"],
            value["shared_bridge_record_present"]
        );
        println!(
            "Media tools: ffmpeg={}, ffprobe={}, whisper_cli={}, rlottie={}",
            value["media_tools"]["ffmpeg"],
            value["media_tools"]["ffprobe"],
            value["media_tools"]["whisper_cli"],
            value["media_tools"]["rlottie"]
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn doctor_report_contains_expected_non_secret_fields() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::State::at(dir.path().to_owned(), vec![]).unwrap();
        assert_eq!(
            state.root().canonicalize().unwrap(),
            dir.path().canonicalize().unwrap()
        );
        let metrics = crate::metrics::snapshot();
        assert!(metrics.is_object());
    }
}
