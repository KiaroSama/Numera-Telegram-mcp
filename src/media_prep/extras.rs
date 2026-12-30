//! Pure-Rust Ogg Opus metadata scanning, MP4 box sniffing, bounded `ffprobe`
//! duration probing, lossless `OpusTags` stripping, and circular black corner
//! masking for baked video-note watermarks.
use super::{FFMPEG_BIN, run_bounded_ffmpeg};
use anyhow::{Context, Result, bail};
use std::{
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tempfile::TempPath;

const FFPROBE_BIN: &str = if cfg!(windows) {
    "ffprobe.exe"
} else {
    "ffprobe"
};

const MUSIC_TAG_KEYS: &[&str] = &[
    "TITLE",
    "ARTIST",
    "ALBUM",
    "PERFORMER",
    "ALBUMARTIST",
    "COMPOSER",
    "TRACKNUMBER",
];

/// Inspect Ogg page payloads up to 64 KiB and return `true` if the `OpusTags`
/// packet carries music metadata keys that cause Telegram Android to treat a
/// voice note as music or display `Unknown artist`.
pub(crate) fn ogg_opus_has_music_tags(header: &[u8]) -> bool {
    let mut pos = 0usize;
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    let mut serial: Option<[u8; 4]> = None;

    while pos + 27 <= header.len() && packets.len() < 2 {
        if &header[pos..pos + 4] != b"OggS" {
            break;
        }
        let page_serial: [u8; 4] = match header[pos + 14..pos + 18].try_into() {
            Ok(s) => s,
            Err(_) => break,
        };
        if let Some(expected) = serial {
            if page_serial != expected {
                break;
            }
        } else {
            serial = Some(page_serial);
        }
        let seg_count = header[pos + 26] as usize;
        let seg_table_start = pos + 27;
        let seg_table_end = seg_table_start + seg_count;
        if seg_table_end > header.len() {
            break;
        }
        let body_len: usize = header[seg_table_start..seg_table_end]
            .iter()
            .map(|&b| b as usize)
            .sum();
        let body_start = seg_table_end;
        let body_end = body_start + body_len;
        if body_end > header.len() {
            break;
        }
        let mut cursor = body_start;
        for &lacing in &header[seg_table_start..seg_table_end] {
            let len = lacing as usize;
            current.extend_from_slice(&header[cursor..cursor + len]);
            cursor += len;
            if lacing < 255 {
                packets.push(std::mem::take(&mut current));
                if packets.len() >= 2 {
                    break;
                }
            }
        }
        pos = body_end;
    }

    let Some(tags) = packets.get(1) else {
        return false;
    };
    if tags.len() < 16 || &tags[..8] != b"OpusTags" {
        return false;
    }
    let vendor_len = u32::from_le_bytes([tags[8], tags[9], tags[10], tags[11]]) as usize;
    let count_off = match 12usize.checked_add(vendor_len) {
        Some(off) if off + 4 <= tags.len() => off,
        _ => return false,
    };
    let comment_count = u32::from_le_bytes([
        tags[count_off],
        tags[count_off + 1],
        tags[count_off + 2],
        tags[count_off + 3],
    ]) as usize;
    let mut off = count_off + 4;
    for _ in 0..comment_count.min(256) {
        if off + 4 > tags.len() {
            break;
        }
        let len =
            u32::from_le_bytes([tags[off], tags[off + 1], tags[off + 2], tags[off + 3]]) as usize;
        off += 4;
        let end = match off.checked_add(len) {
            Some(e) if e <= tags.len() => e,
            _ => break,
        };
        if let Ok(entry) = std::str::from_utf8(&tags[off..end])
            && let Some((key, value)) = entry.split_once('=')
            && !value.trim().is_empty()
            && MUSIC_TAG_KEYS.iter().any(|k| key.eq_ignore_ascii_case(k))
        {
            return true;
        }
        off = end;
    }
    false
}

/// Losslessly remux an existing Ogg Opus file stripping container and `OpusTags` metadata.
pub(crate) fn strip_ogg_opus_metadata(input: &Path) -> Result<TempPath> {
    let canon_input = std::fs::canonicalize(input).context("Input audio file is unavailable")?;
    let temp = super::allocate_temp_path(canon_input.parent(), ".voice-clean-", ".ogg")
        .context("Cannot allocate temporary cleaned voice file")?;
    let args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        canon_input.display().to_string(),
        "-vn".into(),
        "-c:a".into(),
        "copy".into(),
        "-map_metadata".into(),
        "-1".into(),
        "-f".into(),
        "ogg".into(),
        temp.display().to_string(),
    ];
    let _ = run_bounded_ffmpeg(&args, Duration::from_secs(30), 64 * 1024)?;
    Ok(temp)
}

/// Sniff Ogg Opus voice metadata (`duration >= 1` seconds and `<= 63`-byte 5-bit waveform)
/// using `numera-grammers-secret-chat`'s pure-Rust reader.
pub(crate) fn sniff_voice_file_metadata(path: &Path) -> Option<(i32, Vec<u8>)> {
    let mut file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    if size == 0 {
        return None;
    }
    let _ = file.seek(SeekFrom::Start(0)).ok()?;
    let (duration, mut waveform) =
        numera_grammers_secret_chat::ogg::sniff_voice_metadata_reader(&mut file, size)?;
    let duration = duration.max(1);
    if waveform.len() > 63 {
        waveform.truncate(63);
    }
    Some((duration, waveform))
}

pub(crate) struct Mp4Sniffed {
    pub duration: Option<i32>,
    pub dimensions: Option<(i32, i32)>,
}

/// Sniff ISOBMFF MP4 duration (`>= 1` when present) and dimensions using the crate's pure-Rust box reader.
pub(crate) fn sniff_mp4_file_metadata(path: &Path) -> Option<Mp4Sniffed> {
    let mut file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    if size == 0 {
        return None;
    }
    let _ = file.seek(SeekFrom::Start(0)).ok()?;
    let meta = numera_grammers_secret_chat::media::sniff_mp4_metadata_reader(&mut file, size)?;
    let duration = meta.duration.filter(|&d| d > 0);
    let dimensions = meta.width.zip(meta.height).filter(|&(w, h)| w > 0 && h > 0);
    Some(Mp4Sniffed {
        duration,
        dimensions,
    })
}

/// Bounded `ffprobe` fallback returning rounded integer seconds (`>= 1` when `> 0.0`).
pub(crate) fn probe_media_duration_seconds(path: &Path) -> Option<i32> {
    let canon = std::fs::canonicalize(path).ok()?;
    let mut cmd = Command::new(FFPROBE_BIN);
    super::scrub_subprocess_env(&mut cmd);
    cmd.args([
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-of",
        "default=noprint_wrappers=1:nokey=1",
    ])
    .arg(canon)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let reader = std::thread::spawn(move || -> Vec<u8> {
        let mut out = Vec::new();
        let _ = stdout.take(1024).read_to_end(&mut out);
        out
    });
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            let bytes = reader.join().unwrap_or_default();
            if !status.success() {
                return None;
            }
            let text = std::str::from_utf8(&bytes).ok()?.trim();
            let secs = text.parse::<f64>().ok()?;
            if secs.is_finite() && secs > 0.0 {
                return Some((secs.round().max(1.0)).min(i32::MAX as f64) as i32);
            }
            return None;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub(crate) struct AudioProbeMetadata {
    pub duration: Option<i32>,
    pub title: Option<String>,
    pub performer: Option<String>,
}

/// Sniff audio metadata (`duration`, `title`, `performer`, `cover_art`) using
/// the crate's pure-Rust bounded ID3v2/MP3/FLAC/MP4 reader.
pub(crate) fn sniff_audio_file_metadata(
    path: &Path,
) -> Option<numera_grammers_secret_chat::media::AudioMetadata> {
    let mut file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    if size == 0 {
        return None;
    }
    let _ = file.seek(SeekFrom::Start(0)).ok()?;
    numera_grammers_secret_chat::media::sniff_audio_metadata_reader(&mut file, size)
}

fn json_positive_duration(value: &serde_json::Value) -> Option<i32> {
    let secs = value
        .as_str()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .or_else(|| value.as_f64())?;
    if secs.is_finite() && secs > 0.0 {
        Some((secs.round().max(1.0)).min(i32::MAX as f64) as i32)
    } else {
        None
    }
}

fn json_tag_value(
    tags: Option<&serde_json::Map<String, serde_json::Value>>,
    keys: &[&str],
) -> Option<String> {
    let map = tags?;
    for target in keys {
        for (k, v) in map {
            if k.eq_ignore_ascii_case(target)
                && let Some(text) = v.as_str().map(str::trim).filter(|s| !s.is_empty())
            {
                return Some(text.to_string());
            }
        }
    }
    None
}

/// Bounded `ffprobe` JSON fallback for audio codecs outside ID3v2/FLAC (e.g. `.m4a`, `.opus`, `.wma`).
pub(crate) fn probe_audio_metadata(path: &Path) -> Option<AudioProbeMetadata> {
    let canon = std::fs::canonicalize(path).ok()?;
    let mut cmd = Command::new(FFPROBE_BIN);
    super::scrub_subprocess_env(&mut cmd);
    cmd.args([
        "-v",
        "error",
        "-show_entries",
        "format=duration:format_tags=title,artist,performer:stream=duration:stream_tags=title,artist,performer",
        "-of",
        "json",
    ])
    .arg(canon)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let reader = std::thread::spawn(move || -> Vec<u8> {
        let mut out = Vec::new();
        let _ = stdout.take(64 * 1024).read_to_end(&mut out);
        out
    });
    let bytes = loop {
        if let Ok(Some(status)) = child.try_wait() {
            let out = reader.join().unwrap_or_default();
            if !status.success() {
                return None;
            }
            break out;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let parsed: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let format = parsed.get("format");
    let format_tags = format
        .and_then(|f| f.get("tags"))
        .and_then(|t| t.as_object());
    let streams = parsed.get("streams").and_then(|s| s.as_array());

    let mut duration = format
        .and_then(|f| f.get("duration"))
        .and_then(json_positive_duration);
    let mut title = json_tag_value(format_tags, &["title"]);
    let mut performer = json_tag_value(format_tags, &["artist", "performer"]);

    if let Some(list) = streams {
        for stream in list {
            if duration.is_none() {
                duration = stream.get("duration").and_then(json_positive_duration);
            }
            let stags = stream.get("tags").and_then(|t| t.as_object());
            if title.is_none() {
                title = json_tag_value(stags, &["title"]);
            }
            if performer.is_none() {
                performer = json_tag_value(stags, &["artist", "performer"]);
            }
        }
    }

    if duration.is_none() && title.is_none() && performer.is_none() {
        return None;
    }
    Some(AudioProbeMetadata {
        duration,
        title,
        performer,
    })
}

/// Extract embedded cover art (`attached_pic` / first video stream) as a decoded image via bounded `ffmpeg`.
pub(crate) fn extract_audio_cover_art(path: &Path) -> Option<image::DynamicImage> {
    let canon = std::fs::canonicalize(path).ok()?;
    let args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-i".into(),
        canon.display().to_string(),
        "-map".into(),
        "0:v:0".into(),
        "-frames:v".into(),
        "1".into(),
        "-f".into(),
        "image2pipe".into(),
        "-vcodec".into(),
        "png".into(),
        "pipe:1".into(),
    ];
    let bytes =
        run_bounded_ffmpeg(&args, Duration::from_secs(5), super::MAX_FRAME_PNG_BYTES).ok()?;
    if bytes.is_empty() {
        return None;
    }
    image::load_from_memory(&bytes).ok()
}

/// Clear baked outer-corner watermark pixels on a square video note by applying
/// a circular black mask (`yuv420p` `lum=16, cb=128, cr=128` outside
/// `hypot(X-W/2, Y-H/2) <= min(W,H)/2 - 1`) without cropping the circular center.
/// Replaces `path` only after `ffmpeg` succeeds with a non-empty output file.
pub(crate) fn strip_video_note_corner_watermark(path: &Path) -> Result<()> {
    let canon = std::fs::canonicalize(path).context("Video-note file is unavailable")?;
    let temp = super::allocate_temp_path(canon.parent(), ".clean-vnote-", ".mp4")
        .context("Cannot allocate temporary watermark-cleaned video note")?;
    let args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        canon.display().to_string(),
        "-map_metadata".into(),
        "-1".into(),
        "-vf".into(),
        "format=yuv420p,geq=lum='if(lte(hypot(X-W/2,Y-H/2),min(W,H)/2-1),p(X,Y),16)':cb='if(lte(hypot(X-W/2,Y-H/2),min(W,H)/2-1),p(X,Y),128)':cr='if(lte(hypot(X-W/2,Y-H/2),min(W,H)/2-1),p(X,Y),128)'".into(),
        "-c:v".into(),
        "libx264".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-preset".into(),
        "veryfast".into(),
        "-crf".into(),
        "18".into(),
        "-c:a".into(),
        "copy".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-f".into(),
        "mp4".into(),
        temp.display().to_string(),
    ];
    let _ = run_bounded_ffmpeg(&args, Duration::from_secs(60), 64 * 1024)?;
    let out_len = std::fs::metadata(&temp)
        .context("Cleaned video-note output is missing")?
        .len();
    if out_len == 0 {
        bail!("Cleaned video-note output was empty");
    }
    // Windows refuses `rename` over an existing file; write cleanly into a sibling
    // only after `ffmpeg` succeeded and verified non-empty output.
    std::fs::copy(&temp, &canon).context("Could not replace video note with cleaned copy")?;
    let _ = FFMPEG_BIN;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
