use super::*;
use numera_grammers_secret_chat::media::{MediaKind, Metadata};

#[test]
fn capacity_error_reports_limit_not_paused_and_protected_mode_explained() {
    let cap = map_media_error(SecretError::Capacity, 4096, false).to_string();
    assert!(cap.contains("4096"));
    assert!(cap.contains("max_bytes"));
    assert!(!cap.to_ascii_lowercase().contains("paused"));

    let protected = map_media_error(SecretError::Paused, 4096, true).to_string();
    assert!(protected.contains("protected mode"));
}

#[test]
fn outgoing_media_kind_resolves_photo_video_animation_and_document() {
    let mut opts = SendFileOptions {
        kind: Some(MediaKind::Photo),
        ..Default::default()
    };
    assert_eq!(
        resolve_outgoing_media_kind(Path::new("pic.png"), &opts),
        Some("photo")
    );

    opts.kind = Some(MediaKind::Animation);
    opts.metadata = Metadata {
        duration: Some(4),
        ..Default::default()
    };
    assert_eq!(opts.metadata.validate(MediaKind::Animation).ok(), Some(()));
    assert_eq!(
        resolve_outgoing_media_kind(Path::new("clip.mp4"), &opts),
        Some("animation")
    );

    opts.kind = None;
    assert_eq!(
        resolve_outgoing_media_kind(Path::new("movie.mp4"), &opts),
        Some("video")
    );
    assert_eq!(
        resolve_outgoing_media_kind(Path::new("report.pdf"), &opts),
        Some("document")
    );
}
