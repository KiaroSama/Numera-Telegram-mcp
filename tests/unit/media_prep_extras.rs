use super::super::FFMPEG_BIN;
use super::*;
use std::process::{Command, Stdio};

fn build_ogg_opus_header(comments: &[&str]) -> Vec<u8> {
    let mut page = Vec::new();
    let make_page = |serial: u32, seq: u32, packet: &[u8], bos: bool| -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(b"OggS");
        p.push(0);
        p.push(if bos { 2 } else { 0 });
        p.extend_from_slice(&0u64.to_le_bytes());
        p.extend_from_slice(&serial.to_le_bytes());
        p.extend_from_slice(&seq.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes());
        assert!(packet.len() < 255);
        p.push(1);
        p.push(packet.len() as u8);
        p.extend_from_slice(packet);
        p
    };
    let mut opus_head = b"OpusHead".to_vec();
    opus_head.extend_from_slice(&[1, 1, 0, 0, 0x80, 0xBB, 0, 0, 0, 0, 0]);
    page.extend_from_slice(&make_page(42, 0, &opus_head, true));

    let mut tags = b"OpusTags".to_vec();
    let vendor = b"test";
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor);
    tags.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for c in comments {
        tags.extend_from_slice(&(c.len() as u32).to_le_bytes());
        tags.extend_from_slice(c.as_bytes());
    }
    page.extend_from_slice(&make_page(42, 1, &tags, false));
    page
}

#[test]
fn detects_music_tags_in_ogg_opus_header() {
    let tagged = build_ogg_opus_header(&["ENCODER=Lavf", "ARTIST=Someone", "TITLE=Track"]);
    assert!(ogg_opus_has_music_tags(&tagged));

    let clean = build_ogg_opus_header(&["ENCODER=Lavf"]);
    assert!(!ogg_opus_has_music_tags(&clean));

    let empty_artist = build_ogg_opus_header(&["ARTIST=   "]);
    assert!(!ogg_opus_has_music_tags(&empty_artist));
}

#[test]
fn strips_corner_watermark_while_preserving_center_circle() {
    // Skip gracefully if ffmpeg is not installed in the test environment.
    let has_ffmpeg = Command::new(FFMPEG_BIN)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !has_ffmpeg {
        assert!(
            std::env::var_os("TELEGRAM_REQUIRE_MEDIA_TOOLS").is_none(),
            "ffmpeg is required when TELEGRAM_REQUIRE_MEDIA_TOOLS is set"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mp4 = dir.path().join("vnote.mp4");
    // Generate a 128x128 bright white square with a saturated red circle center.
    let args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        "color=c=white:s=128x128:d=0.5".into(),
        "-vf".into(),
        "drawbox=x=32:y=32:w=64:h=64:color=red@1:t=fill".into(),
        "-c:v".into(),
        "libx264".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-f".into(),
        "mp4".into(),
        mp4.display().to_string(),
    ];
    run_bounded_ffmpeg(&args, Duration::from_secs(15), 4096).unwrap();

    strip_video_note_corner_watermark(&mp4).unwrap();

    let raw = run_bounded_ffmpeg(
        &[
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-i".into(),
            mp4.display().to_string(),
            "-frames:v".into(),
            "1".into(),
            "-f".into(),
            "rawvideo".into(),
            "-pix_fmt".into(),
            "rgb24".into(),
            "pipe:1".into(),
        ],
        Duration::from_secs(10),
        128 * 128 * 3 + 16,
    )
    .unwrap();
    assert_eq!(raw.len(), 128 * 128 * 3);
    let corner = &raw[0..3];
    assert!(
        corner[0] < 20 && corner[1] < 20 && corner[2] < 20,
        "corner pixel should be masked black, got {corner:?}"
    );
    let center_idx = (64 * 128 + 64) * 3;
    let center = &raw[center_idx..center_idx + 3];
    assert!(
        center[0] > 180 && center[1] < 60 && center[2] < 60,
        "center pixel should remain red, got {center:?}"
    );
}

#[test]
fn strips_ogg_opus_metadata_and_sniffs_voice_and_mp4_files() {
    let has_ffmpeg = Command::new(FFMPEG_BIN)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !has_ffmpeg {
        assert!(
            std::env::var_os("TELEGRAM_REQUIRE_MEDIA_TOOLS").is_none(),
            "ffmpeg is required when TELEGRAM_REQUIRE_MEDIA_TOOLS is set"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ogg = dir.path().join("tagged.ogg");
    run_bounded_ffmpeg(
        &[
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            "sine=frequency=440:duration=1".into(),
            "-c:a".into(),
            "libopus".into(),
            "-metadata".into(),
            "title=Song".into(),
            "-metadata".into(),
            "artist=Singer".into(),
            ogg.display().to_string(),
        ],
        Duration::from_secs(15),
        4096,
    )
    .unwrap();
    let raw_hdr = super::super::read_prefix(&ogg, 64 * 1024).unwrap();
    assert!(ogg_opus_has_music_tags(&raw_hdr));

    let cleaned = strip_ogg_opus_metadata(&ogg).unwrap();
    let clean_hdr = super::super::read_prefix(&cleaned, 64 * 1024).unwrap();
    assert!(!ogg_opus_has_music_tags(&clean_hdr));

    let (v_dur, wf) = sniff_voice_file_metadata(&cleaned).unwrap();
    assert!(v_dur >= 1);
    assert!(!wf.is_empty() && wf.len() <= 63);
    assert!(probe_media_duration_seconds(&cleaned).is_some_and(|d| d >= 1));

    let mp4 = dir.path().join("clip.mp4");
    run_bounded_ffmpeg(
        &[
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            "color=c=blue:s=64x64:d=1".into(),
            "-c:v".into(),
            "libx264".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            "-movflags".into(),
            "+faststart".into(),
            mp4.display().to_string(),
        ],
        Duration::from_secs(15),
        4096,
    )
    .unwrap();
    let sniffed = sniff_mp4_file_metadata(&mp4).unwrap();
    assert!(sniffed.duration.is_some_and(|d| d >= 1));
    assert_eq!(sniffed.dimensions, Some((64, 64)));
    assert!(probe_media_duration_seconds(&mp4).is_some_and(|d| d >= 1));
}

#[test]
fn probes_audio_metadata_and_cover_art_with_ffmpeg() {
    let has_ffmpeg = Command::new(FFMPEG_BIN)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let has_ffprobe = Command::new(FFPROBE_BIN)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !has_ffmpeg || !has_ffprobe {
        assert!(
            std::env::var_os("TELEGRAM_REQUIRE_MEDIA_TOOLS").is_none(),
            "ffmpeg and ffprobe are required when TELEGRAM_REQUIRE_MEDIA_TOOLS is set"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cover = dir.path().join("cover.png");
    let img = image::ImageBuffer::from_fn(96, 96, |x, y| {
        image::Rgb([(x * 2) as u8, (y * 2) as u8, 128u8])
    });
    image::DynamicImage::ImageRgb8(img).save(&cover).unwrap();

    let m4a = dir.path().join("track.m4a");
    run_bounded_ffmpeg(
        &[
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            "sine=frequency=440:duration=2".into(),
            "-i".into(),
            cover.display().to_string(),
            "-map".into(),
            "0:a".into(),
            "-map".into(),
            "1:v".into(),
            "-c:a".into(),
            "aac".into(),
            "-c:v".into(),
            "png".into(),
            "-disposition:v".into(),
            "attached_pic".into(),
            "-metadata".into(),
            "title=Track".into(),
            "-metadata".into(),
            "artist=Band".into(),
            m4a.display().to_string(),
        ],
        Duration::from_secs(15),
        4096,
    )
    .unwrap();

    let probed = probe_audio_metadata(&m4a).unwrap();
    assert!(probed.duration.is_some_and(|d| d >= 1));
    assert_eq!(probed.title.as_deref(), Some("Track"));
    assert_eq!(probed.performer.as_deref(), Some("Band"));

    let extracted = extract_audio_cover_art(&m4a).unwrap();
    assert_eq!(extracted.width(), 96);
    assert_eq!(extracted.height(), 96);
}
