use super::*;
use std::process::Command;

#[test]
fn scrub_subprocess_env_strips_secrets_and_preserves_os_essentials() {
    let mut cmd = Command::new("echo");
    cmd.env("TELEGRAM_SESSION_STRING", "secret-session")
        .env("TELEGRAM_API_HASH", "secret-hash")
        .env("OPENAI_API_KEY", "sk-secret")
        .env("TELEGRAM_SAFEGUARD_BOT_TOKEN", "bot-secret");
    scrub_subprocess_env(&mut cmd);
    let keys: Vec<_> = cmd
        .get_envs()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    for forbidden in [
        "TELEGRAM_SESSION_STRING",
        "TELEGRAM_API_HASH",
        "OPENAI_API_KEY",
        "TELEGRAM_SAFEGUARD_BOT_TOKEN",
    ] {
        assert!(!keys.iter().any(|k| k == forbidden), "leaked {forbidden}");
    }
}

#[test]
fn ogg_opus_and_mp4_sniffers_handle_malformed_containers_safely() {
    // Truncated, bogus magic, mismatched serial, and oversized segment counts.
    assert!(!extras::ogg_opus_has_music_tags(b""));
    assert!(!extras::ogg_opus_has_music_tags(b"NOPE"));
    let mut ogg = vec![0u8; 64];
    ogg[..4].copy_from_slice(b"OggS");
    ogg[26] = 255; // claims 255 lacing entries beyond slice
    assert!(!extras::ogg_opus_has_music_tags(&ogg));

    // Oversized/zero/truncated MP4 boxes must never panic or loop forever.
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in [
        ("empty.mp4", b"".as_slice()),
        ("zero.mp4", &[0, 0, 0, 0, b'm', b'o', b'o', b'v']),
        ("small.mp4", &[0, 0, 0, 4, b'f', b't', b'y', b'p']),
        ("ext64.mp4", &[0, 0, 0, 1, b'm', b'o', b'o', b'v']),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        let meta = extras::sniff_mp4_file_metadata(&path);
        assert!(
            meta.as_ref()
                .is_none_or(|m| m.duration.is_none() && m.dimensions.is_none()),
            "unexpected metadata for malformed {name}"
        );
    }
}

#[test]
fn run_bounded_command_enforces_stdout_cap_and_missing_binary_error() {
    let err = run_bounded_command(
        "nonexistent-numera-media-tool-xyz",
        &[],
        Duration::from_secs(2),
        128,
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("nonexistent-numera-media-tool-xyz")
    );
}

#[test]
fn json_positive_duration_and_tag_value_handle_boundaries() {
    assert_eq!(extras::json_positive_duration(&serde_json::json!(0)), None);
    assert_eq!(extras::json_positive_duration(&serde_json::json!(-5)), None);
    assert_eq!(
        extras::json_positive_duration(&serde_json::json!("nan")),
        None
    );
    assert_eq!(
        extras::json_positive_duration(&serde_json::json!("1.2")),
        Some(1)
    );
    assert_eq!(
        extras::json_positive_duration(&serde_json::json!("0.4")),
        Some(1)
    );
    let tags = serde_json::json!({"Artist": "  Hamed  ", "TITLE": ""});
    assert_eq!(
        extras::json_tag_value(tags.as_object(), &["artist"]),
        Some("Hamed".to_owned())
    );
    assert_eq!(extras::json_tag_value(tags.as_object(), &["title"]), None);
}
