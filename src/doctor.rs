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
    match configured {
        Some(path) => {
            if !path.is_absolute() {
                return false;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                return false;
            };
            let ok = meta.is_file() && !crate::fs_private::is_reparse_or_symlink(&meta);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                ok && (meta.permissions().mode() & 0o111) != 0
            }
            #[cfg(not(unix))]
            {
                ok
            }
        }
        None => tool_present_with_flag("whisper-cli", "--help"),
    }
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
    Ok(report_for_state(&state))
}

pub(crate) fn report_for_state(state: &crate::state::State) -> Value {
    let state_exists = state.root().exists();
    let bridge_record = state.root().join("http-service.json");
    let bridge_present = bridge_record.is_file();
    let account_count = crate::backend::account_labels()
        .map(|labels| labels.len())
        .unwrap_or(0);
    json!({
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
    })
}

pub(crate) fn format_report(value: &Value, as_json: bool) -> Result<String> {
    if as_json {
        return Ok(serde_json::to_string_pretty(value)?);
    }
    Ok(format!(
        "Numera-Telegram-mcp {} (secret-chat backend {})\nState dir: {} (exists: {})\nAccounts configured: {}, file roots: {}, bridge record: {}\nMedia tools: ffmpeg={}, ffprobe={}, whisper_cli={}, rlottie={}",
        value["version"].as_str().unwrap_or(""),
        value["secret_chat_backend_version"].as_str().unwrap_or(""),
        value["state_dir"].as_str().unwrap_or(""),
        value["state_dir_exists"],
        value["configured_accounts"],
        value["file_roots_count"],
        value["shared_bridge_record_present"],
        value["media_tools"]["ffmpeg"],
        value["media_tools"]["ffprobe"],
        value["media_tools"]["whisper_cli"],
        value["media_tools"]["rlottie"]
    ))
}

pub fn run(as_json: bool) -> Result<()> {
    let value = report()?;
    println!("{}", format_report(&value, as_json)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{format_report, report_for_state, tool_present, tool_present_with_flag};

    #[test]
    fn doctor_report_contains_expected_non_secret_fields() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::State::at(dir.path().to_owned(), vec![]).unwrap();
        let value = report_for_state(&state);
        assert_eq!(value["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(
            value["secret_chat_backend_version"],
            numera_grammers_secret_chat::VERSION
        );
        assert_eq!(value["state_dir_exists"], true);
        assert_eq!(value["shared_bridge_record_present"], false);
        assert!(value["media_tools"]["ffmpeg"].is_boolean());
        assert!(value["media_tools"]["ffprobe"].is_boolean());
        assert!(value["media_tools"]["whisper_cli"].is_boolean());
        assert!(value["media_tools"]["rlottie"].is_boolean());
        assert!(value["metrics"].is_object());
        let json_text = format_report(&value, true).unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(&json_text).is_ok());
        let human_text = format_report(&value, false).unwrap();
        assert!(human_text.contains("Numera-Telegram-mcp"));
        assert!(human_text.contains("Media tools:"));
        assert!(!tool_present("nonexistent-numera-probe-binary-xyz"));
        assert!(!tool_present_with_flag(
            "nonexistent-numera-probe-binary-xyz",
            "--help"
        ));
    }
}
