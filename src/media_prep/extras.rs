//! Pure-Rust Ogg Opus metadata scanning, MP4 box sniffing, bounded `ffprobe`
//! duration probing, lossless `OpusTags` stripping, and circular black corner
//! masking for baked video-note watermarks.
use super::run_bounded_ffmpeg;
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
        // An OpusTags packet spilling past the 64 KiB prefix typically holds
        // embedded cover art or large comment metadata; strip it defensively.
        return packets.len() == 1 && current.starts_with(b"OpusTags");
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
        "-protocol_whitelist",
        "file,pipe",
        "-max_alloc",
        "67108864",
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
        "-protocol_whitelist",
        "file,pipe",
        "-max_alloc",
        "67108864",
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
        "-vf".into(),
        "scale=min(320\\,iw):min(320\\,ih):force_original_aspect_ratio=decrease".into(),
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

fn probe_video_dimensions(path: &Path) -> Option<(u32, u32)> {
    let mut cmd = Command::new(FFPROBE_BIN);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height",
        "-of",
        "csv=p=0:s=x",
    ])
    .arg(path)
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&out.stdout).ok()?.trim();
    let (w, h) = text.split_once('x')?;
    let w = w.trim().parse::<u32>().ok()?;
    let h = h.trim().parse::<u32>().ok()?;
    (w > 0 && h > 0 && w <= 4096 && h <= 4096).then_some((w, h))
}

fn write_circular_mask_png(w: u32, h: u32) -> Option<tempfile::TempPath> {
    let mut img = image::GrayImage::new(w, h);
    let cx = (w as f64) / 2.0;
    let cy = (h as f64) / 2.0;
    let r = (w.min(h) as f64) / 2.0 - 1.0;
    let r2 = r * r;
    for (x, y, px) in img.enumerate_pixels_mut() {
        let dx = (x as f64) - cx;
        let dy = (y as f64) - cy;
        px[0] = if dx * dx + dy * dy <= r2 { 255 } else { 0 };
    }
    let temp = tempfile::Builder::new()
        .prefix(".vnote-mask-")
        .suffix(".png")
        .tempfile()
        .ok()?;
    img.write_to(
        &mut std::io::BufWriter::new(temp.as_file()),
        image::ImageFormat::Png,
    )
    .ok()?;
    Some(temp.into_temp_path())
}

/// Clear baked outer-corner watermark pixels on a square video note by applying
/// a circular black mask (`yuv420p` `lum=16, cb=128, cr=128` outside
/// `hypot(X-W/2, Y-H/2) <= min(W,H)/2 - 1`) without cropping the circular center.
/// Replaces `path` only after `ffmpeg` succeeds with a non-empty output file.
pub(crate) fn strip_video_note_corner_watermark(path: &Path) -> Result<()> {
    let canon = std::fs::canonicalize(path).context("Video-note file is unavailable")?;
    let temp = super::allocate_temp_path(canon.parent(), ".clean-vnote-", ".mp4")
        .context("Cannot allocate temporary watermark-cleaned video note")?;
    let filter = if let Some((w, h)) = probe_video_dimensions(&canon)
        && let Some(mask_path) = write_circular_mask_png(w, h)
    {
        (
            Some(mask_path),
            vec![
                "-i".into(),
                "PLACEHOLDER".into(),
                "-filter_complex".into(),
                "[0:v]format=yuv420p,split=2[bg_src][fg_src];[bg_src]drawbox=x=0:y=0:w=iw:h=ih:color=black@1.0:t=fill[bg];[1:v]format=gray,loop=-1:size=1:start=0[mask];[fg_src][mask]alphamerge[fg];[bg][fg]overlay=0:0:format=yuv420:shortest=1[v]".into(),
                "-map".into(),
                "[v]".into(),
                "-map".into(),
                "0:a?".into(),
            ],
        )
    } else {
        (
            None,
            vec![
                "-vf".into(),
                "format=yuv420p,geq=lum='if(lte(hypot(X-W/2,Y-H/2),min(W,H)/2-1),p(X,Y),16)':cb='if(lte(hypot(X-W/2,Y-H/2),min(W,H)/2-1),p(X,Y),128)':cr='if(lte(hypot(X-W/2,Y-H/2),min(W,H)/2-1),p(X,Y),128)'".into(),
            ],
        )
    };
    let (mask_guard, mut vf_args) = filter;
    if let Some(ref mask) = mask_guard {
        vf_args[1] = mask.to_path_buf().display().to_string();
    }
    let mut args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        canon.display().to_string(),
    ];
    args.extend(vf_args);
    args.extend([
        "-map_metadata".into(),
        "-1".into(),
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
    ]);
    let _ = run_bounded_ffmpeg(&args, Duration::from_secs(60), 64 * 1024)?;
    let out_len = std::fs::metadata(&temp)
        .context("Cleaned video-note output is missing")?
        .len();
    if out_len == 0 {
        bail!("Cleaned video-note output was empty");
    }
    // Replace atomically inside the same directory after ffmpeg verified non-empty output.
    if let Err(err) = temp.persist(&canon) {
        let _ = std::fs::copy(&err.path, &canon)
            .context("Could not replace video note with cleaned copy")?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/media_prep_extras.rs"]
mod tests;
