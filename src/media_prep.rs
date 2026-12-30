//! Shared pure-Rust media preparation helpers for both normal and secret chats:
//! - Telegram/Android-safe JPEG thumbnail encoding and custom thumbnail auto-downscaling.
//! - Bounded `ffmpeg` video frame extraction (incl. `av01` `.mp4`), Ogg Opus voice-note
//!   transcoding, and square 1:1 H.264 MP4 video-note transcoding.
//!
//! Uses a static `FFMPEG_BIN` literal directly in `Command::new` to avoid env-var taint.
mod extras;
use anyhow::{Context, Result, bail};
pub(crate) use extras::{
    extract_audio_cover_art, ogg_opus_has_music_tags, probe_audio_metadata,
    probe_media_duration_seconds, sniff_audio_file_metadata, sniff_mp4_file_metadata,
    sniff_voice_file_metadata, strip_ogg_opus_metadata, strip_video_note_corner_watermark,
};
use image::{DynamicImage, imageops::FilterType};
use std::{
    io::{Cursor, Read},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tempfile::TempPath;

pub(crate) const PHOTO_THUMB_MAX_DIM: u32 = 90;
#[cfg(test)]
pub(crate) const PHOTO_THUMB_HARD_DIM: u32 = 100;
pub(crate) const PHOTO_THUMB_MAX_BYTES: usize = 6000;
pub(crate) const MEDIA_THUMB_MAX_DIM: u32 = 320;
pub(crate) const MEDIA_THUMB_MAX_BYTES: usize = 20000;
pub(crate) const MAX_RASTER_INPUT_BYTES: u64 = 15 * 1024 * 1024;
pub(super) const MAX_FRAME_PNG_BYTES: usize = 8 * 1024 * 1024;

pub(super) const FFMPEG_BIN: &str = if cfg!(windows) {
    "ffmpeg.exe"
} else {
    "ffmpeg"
};

/// Resize and JPEG-encode `img` preserving aspect ratio until dimensions `<= max_dim`
/// and byte size `<= max_bytes`. Returns `(jpeg_bytes, width, height)`.
pub(crate) fn encode_jpeg_under_limit(
    img: &DynamicImage,
    max_dim: u32,
    max_bytes: usize,
) -> Option<(Vec<u8>, i32, i32)> {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || max_dim == 0 {
        return None;
    }
    let dim_steps: &[u32] = &[
        max_dim,
        (max_dim * 3 / 4).max(32),
        (max_dim / 2).max(24),
        64,
        40,
    ];
    let qualities: &[u8] = &[75, 60, 45, 30, 20, 12];
    let mut last_target = 0u32;
    for &dim in dim_steps {
        let target = dim.min(max_dim);
        if target == last_target {
            continue;
        }
        last_target = target;
        let scaled = if w > target || h > target {
            std::borrow::Cow::Owned(img.resize(target, target, FilterType::Triangle))
        } else {
            std::borrow::Cow::Borrowed(img)
        };
        let (tw, th) = (scaled.width(), scaled.height());
        if tw == 0 || th == 0 || tw > max_dim || th > max_dim {
            continue;
        }
        let rgb_buf;
        let rgb: &image::RgbImage = match scaled.as_ref() {
            DynamicImage::ImageRgb8(buf) => buf,
            other => {
                rgb_buf = other.to_rgb8();
                &rgb_buf
            }
        };
        for &quality in qualities {
            let mut out = Cursor::new(Vec::with_capacity(max_bytes.min(8192)));
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
            if enc
                .encode(rgb.as_raw(), tw, th, image::ExtendedColorType::Rgb8)
                .is_err()
            {
                return None;
            }
            let bytes = out.into_inner();
            if bytes.starts_with(&[0xFF, 0xD8, 0xFF])
                && bytes.len() <= max_bytes
                && let (Ok(iw), Ok(ih)) = (i32::try_from(tw), i32::try_from(th))
            {
                return Some((bytes, iw, ih));
            }
        }
    }
    None
}

/// Load a user-supplied custom thumbnail (`<= 15 MiB`) and guarantee it fits
/// Telegram/Android limits: `<= 90px / 6000 B` for photos, `<= 320px / 20000 B` for media.
/// Already-compliant JPEG thumbnails are returned unchanged without re-encoding.
pub(crate) fn prepare_custom_thumbnail(path: &Path, is_photo: bool) -> Result<(Vec<u8>, i32, i32)> {
    let meta = std::fs::metadata(path).context("Thumbnail file is unavailable")?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_RASTER_INPUT_BYTES {
        bail!("Thumbnail must be a readable image file up to 15 MiB");
    }
    let mut file = std::fs::File::open(path).context("Cannot open thumbnail file")?;
    let mut raw = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0).min(1024 * 1024));
    (&mut file)
        .take(MAX_RASTER_INPUT_BYTES + 1)
        .read_to_end(&mut raw)
        .context("Failed to read thumbnail file")?;
    if (raw.len() as u64) > MAX_RASTER_INPUT_BYTES {
        bail!("Thumbnail exceeds 15 MiB");
    }
    prepare_custom_thumbnail_bytes(&raw, is_photo)
}

pub(crate) fn prepare_custom_thumbnail_bytes(
    raw: &[u8],
    is_photo: bool,
) -> Result<(Vec<u8>, i32, i32)> {
    let (max_dim, max_bytes) = if is_photo {
        (PHOTO_THUMB_MAX_DIM, PHOTO_THUMB_MAX_BYTES)
    } else {
        (MEDIA_THUMB_MAX_DIM, MEDIA_THUMB_MAX_BYTES)
    };
    let hard_dim = if is_photo { 100 } else { max_dim };
    if raw.starts_with(&[0xFF, 0xD8, 0xFF])
        && raw.len() <= max_bytes
        && let Ok(reader) = image::ImageReader::new(Cursor::new(raw)).with_guessed_format()
        && let Ok((w, h)) = reader.into_dimensions()
        && w > 0
        && h > 0
        && w <= hard_dim
        && h <= hard_dim
        && let (Ok(iw), Ok(ih)) = (i32::try_from(w), i32::try_from(h))
    {
        return Ok((raw.to_vec(), iw, ih));
    }
    let img = image::load_from_memory(raw).context("Thumbnail image could not be decoded")?;
    encode_jpeg_under_limit(&img, max_dim, max_bytes)
        .context("Thumbnail could not be compressed within Telegram size limits")
}

/// Check whether `header` begins with an Ogg page carrying an `OpusHead` packet.
pub(crate) fn is_ogg_opus(header: &[u8]) -> bool {
    header.len() >= 36 && &header[..4] == b"OggS" && header.windows(8).any(|w| w == b"OpusHead")
}

pub(crate) fn read_prefix(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(limit.min(64 * 1024));
    (&mut file).take(limit as u64).read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Allocate a temporary file path whose handle is closed immediately so external
/// tools (such as `ffmpeg -y`) can write to it on Windows without locking conflicts.
/// Falls back through `hint_dir`, the first configured file root, and `std::env::temp_dir()`.
pub(crate) fn allocate_temp_path(
    hint_dir: Option<&Path>,
    prefix: &str,
    suffix: &str,
) -> Result<TempPath> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::with_capacity(3);
    if let Some(dir) = hint_dir {
        candidates.push(dir.to_path_buf());
    }
    if let Ok(state) = crate::state::State::global()
        && let Some(root) = state.file_roots().first()
    {
        candidates.push(root.clone());
    }
    candidates.push(std::env::temp_dir());
    let mut last_err = None;
    for dir in candidates {
        match tempfile::Builder::new()
            .prefix(prefix)
            .suffix(suffix)
            .tempfile_in(&dir)
        {
            Ok(file) => {
                let path = file.into_temp_path();
                let _ = crate::state::storage::restrict(&path, false);
                return Ok(path);
            }
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err
        .map(anyhow::Error::from)
        .unwrap_or_else(|| anyhow::anyhow!("No writable temporary directory available")))
    .context("Cannot allocate temporary media file")
}

pub(crate) const MEDIA_SUBPROCESS_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "SystemRoot",
    "WINDIR",
    "COMSPEC",
    "TEMP",
    "TMP",
    "HOME",
    "USERPROFILE",
    "LOCALAPPDATA",
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "XDG_RUNTIME_DIR",
    "FONTCONFIG_PATH",
    "FONTCONFIG_FILE",
];

pub(super) fn scrub_subprocess_env(cmd: &mut Command) {
    cmd.env_clear();
    for key in MEDIA_SUBPROCESS_ENV_ALLOWLIST {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
}

/// Runs a bounded subprocess with scrubbed env, stdout byte cap, and non-hanging
/// `mpsc::recv_timeout` on the stdout reader thread.
pub(super) fn run_bounded_command(
    program: &str,
    args: &[String],
    timeout: Duration,
    max_stdout: usize,
) -> Result<Vec<u8>> {
    let mut cmd = Command::new(program);
    scrub_subprocess_env(&mut cmd);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd
        .spawn()
        .with_context(|| format!("{program} is required for this media operation"))?;
    let stdout = child.stdout.take();
    let deadline = std::time::Instant::now() + timeout;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(pipe) = stdout {
            let _ = pipe.take((max_stdout as u64) + 1).read_to_end(&mut out);
        }
        let _ = tx.send(out);
    });
    loop {
        if let Some(status) = child.try_wait()? {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let bytes = rx
                .recv_timeout(remaining.max(Duration::from_millis(200)))
                .unwrap_or_default();
            if !status.success() {
                bail!("{program} exited with status {status}");
            }
            if bytes.len() > max_stdout {
                bail!("{program} output exceeded the byte cap");
            }
            return Ok(bytes);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{program} operation exceeded its time limit");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub(super) fn run_bounded_ffmpeg(
    args: &[String],
    timeout: Duration,
    max_stdout: usize,
) -> Result<Vec<u8>> {
    let mut full = vec![
        "-nostdin".into(),
        "-protocol_whitelist".into(),
        "file,pipe".into(),
        "-max_alloc".into(),
        "67108864".into(),
        "-threads".into(),
        "1".into(),
        "-filter_threads".into(),
        "1".into(),
    ];
    full.extend_from_slice(args);
    run_bounded_command(FFMPEG_BIN, &full, timeout, max_stdout)
}

/// Transcode a non-Ogg-Opus audio file to a mono 48 kHz Ogg Opus temporary file
/// so Telegram clients render it as a Voice Note with duration and waveform.
pub(crate) fn transcode_to_ogg_opus(input: &Path) -> Result<TempPath> {
    let canon_input = std::fs::canonicalize(input).context("Input audio file is unavailable")?;
    let temp = allocate_temp_path(canon_input.parent(), ".voice-", ".ogg")
        .context("Cannot allocate temporary voice file")?;
    let args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        canon_input.display().to_string(),
        "-vn".into(),
        "-c:a".into(),
        "libopus".into(),
        "-b:a".into(),
        "32k".into(),
        "-vbr".into(),
        "on".into(),
        "-ac".into(),
        "1".into(),
        "-ar".into(),
        "48000".into(),
        "-map_metadata".into(),
        "-1".into(),
        "-f".into(),
        "ogg".into(),
        temp.display().to_string(),
    ];
    let _ = run_bounded_ffmpeg(&args, Duration::from_secs(30), 64 * 1024)?;
    Ok(temp)
}

/// Transcode an ordinary video into a Telegram-compliant square 1:1 H.264 MP4
/// video note (max 480x480, max 60 seconds, faststart) in a temporary file.
fn preferred_h264_encoder() -> &'static str {
    use std::sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    };
    static FORCE_CPU: AtomicBool = AtomicBool::new(false);
    static PROBED: OnceLock<&'static str> = OnceLock::new();
    if FORCE_CPU.load(Ordering::Relaxed)
        || cfg!(test)
        || std::env::var("TELEGRAM_MEDIA_FORCE_CPU")
            .ok()
            .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes"))
    {
        return "libx264";
    }
    PROBED.get_or_init(|| {
        let Ok(out) = Command::new(FFMPEG_BIN)
            .args(["-hide_banner", "-encoders"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        else {
            return "libx264";
        };
        if !out.status.success() {
            return "libx264";
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let candidates: &[&str] = if cfg!(windows) {
            &["h264_nvenc", "h264_qsv", "h264_amf"]
        } else if cfg!(target_os = "macos") {
            &["h264_videotoolbox"]
        } else {
            &["h264_nvenc", "h264_vaapi", "h264_qsv"]
        };
        candidates
            .iter()
            .copied()
            .find(|enc| text.contains(enc))
            .unwrap_or("libx264")
    })
}

fn mark_gpu_encoder_failed() {
    // Only invoked when a hardware encoder fails at runtime; next call uses libx264 directly.
    GPU_ENCODER_FALLBACK.store(true, std::sync::atomic::Ordering::Relaxed);
}

static GPU_ENCODER_FALLBACK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn video_note_ffmpeg_args(canon_input: &Path, temp: &Path, encoder: &str) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        canon_input.display().to_string(),
        "-t".into(),
        "59.5".into(),
        "-vf".into(),
        "crop=min(iw\\,ih):min(iw\\,ih),scale='min(480,iw)':'min(480,ih)'".into(),
        "-c:v".into(),
        encoder.into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
    ];
    if encoder == "libx264" {
        args.extend([
            "-preset".into(),
            "veryfast".into(),
            "-crf".into(),
            "26".into(),
        ]);
    } else {
        args.extend(["-b:v".into(), "800k".into()]);
    }
    args.extend([
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "64k".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-map_metadata".into(),
        "-1".into(),
        "-f".into(),
        "mp4".into(),
        temp.display().to_string(),
    ]);
    args
}

pub(crate) fn transcode_to_video_note(input: &Path) -> Result<TempPath> {
    let canon_input = std::fs::canonicalize(input).context("Input video file is unavailable")?;
    let temp = allocate_temp_path(canon_input.parent(), ".vnote-", ".mp4")
        .context("Cannot allocate temporary video-note file")?;
    let encoder = if GPU_ENCODER_FALLBACK.load(std::sync::atomic::Ordering::Relaxed) {
        "libx264"
    } else {
        preferred_h264_encoder()
    };
    let args = video_note_ffmpeg_args(&canon_input, &temp, encoder);
    if let Err(err) = run_bounded_ffmpeg(&args, Duration::from_secs(60), 64 * 1024) {
        if encoder != "libx264" {
            mark_gpu_encoder_failed();
            let fallback = video_note_ffmpeg_args(&canon_input, &temp, "libx264");
            let _ = run_bounded_ffmpeg(&fallback, Duration::from_secs(60), 64 * 1024)?;
        } else {
            return Err(err);
        }
    }
    Ok(temp)
}

/// Extract a single video frame as a `DynamicImage` (handles `av01` `.mp4` via `ffmpeg`).
pub(crate) fn extract_video_frame(input: &Path) -> Option<DynamicImage> {
    let canon_input = std::fs::canonicalize(input).ok()?;
    let args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-ss".into(),
        "0".into(),
        "-i".into(),
        canon_input.display().to_string(),
        "-frames:v".into(),
        "1".into(),
        "-f".into(),
        "image2pipe".into(),
        "-vcodec".into(),
        "png".into(),
        "pipe:1".into(),
    ];
    let bytes = run_bounded_ffmpeg(&args, Duration::from_secs(5), MAX_FRAME_PNG_BYTES).ok()?;
    if bytes.is_empty() {
        return None;
    }
    image::load_from_memory(&bytes).ok()
}

/// Generate a Telegram-safe JPEG thumbnail (`<= 320x320`, `<= 20000 B`) from a video file.
pub(crate) fn auto_video_thumbnail(input: &Path) -> Option<(Vec<u8>, i32, i32)> {
    let frame = extract_video_frame(input)?;
    encode_jpeg_under_limit(&frame, MEDIA_THUMB_MAX_DIM, MEDIA_THUMB_MAX_BYTES)
}

/// Derive a Telegram extension from `mime_type` / attributes when `file_name` is absent.
pub(crate) fn mime_to_extension(mime: &str, is_video_note: bool, is_voice: bool) -> &'static str {
    if is_video_note {
        return "mp4";
    }
    if is_voice {
        return "ogg";
    }
    match mime.to_ascii_lowercase().as_str() {
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "video/x-matroska" => "mkv",
        "audio/ogg" | "audio/opus" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/flac" => "flac",
        "audio/wav" => "wav",
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "application/pdf" => "pdf",
        "application/x-tgsticker" => "tgs",
        "application/zip" => "zip",
        _ => "bin",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb};

    fn sample_image(w: u32, h: u32) -> DynamicImage {
        let img = ImageBuffer::from_fn(w, h, |x, y| {
            Rgb([(x % 256) as u8, (y % 256) as u8, ((x ^ y) % 256) as u8])
        });
        DynamicImage::ImageRgb8(img)
    }

    #[test]
    fn auto_downscales_oversized_custom_thumbnail_for_photo_and_media() {
        let big = sample_image(1024, 768);
        let mut raw = Cursor::new(Vec::new());
        big.write_to(&mut raw, image::ImageFormat::Png).unwrap();
        let bytes = raw.into_inner();
        assert!(bytes.len() > 56_000, "fixture should exceed 56 KB");

        let (p_thumb, pw, ph) = prepare_custom_thumbnail_bytes(&bytes, true).unwrap();
        assert!(p_thumb.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(p_thumb.len() <= PHOTO_THUMB_MAX_BYTES);
        assert!(pw <= PHOTO_THUMB_HARD_DIM as i32 && ph <= PHOTO_THUMB_HARD_DIM as i32);

        let (m_thumb, mw, mh) = prepare_custom_thumbnail_bytes(&bytes, false).unwrap();
        assert!(m_thumb.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(m_thumb.len() <= MEDIA_THUMB_MAX_BYTES);
        assert!(mw <= MEDIA_THUMB_MAX_DIM as i32 && mh <= MEDIA_THUMB_MAX_DIM as i32);

        // Already-compliant JPEG passes through unchanged.
        let (same, sw, sh) = prepare_custom_thumbnail_bytes(&m_thumb, false).unwrap();
        assert_eq!(same, m_thumb);
        assert_eq!((sw, sh), (mw, mh));
    }

    #[test]
    fn detects_ogg_opus_and_maps_mime_extensions() {
        let mut header = b"OggS\x00\x02".to_vec();
        header.resize(28, 0);
        header.extend_from_slice(b"OpusHead");
        assert!(is_ogg_opus(&header));
        assert!(!is_ogg_opus(b"ID3\x04\x00"));
        assert_eq!(mime_to_extension("video/mp4", true, false), "mp4");
        assert_eq!(
            mime_to_extension("application/octet-stream", true, false),
            "mp4"
        );
        assert_eq!(mime_to_extension("audio/ogg", false, true), "ogg");
        assert_eq!(mime_to_extension("image/webp", false, false), "webp");
    }

    #[test]
    fn allocates_temp_path_in_hint_dir_and_cleans_up_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let temp = allocate_temp_path(Some(dir.path()), ".vtest-", ".tmp").unwrap();
        let path = temp.to_path_buf();
        assert_eq!(path.parent(), Some(dir.path()));
        std::fs::write(&path, b"ok").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"ok");
        drop(temp);
        assert!(!path.exists());
    }
}

#[cfg(test)]
#[path = "../tests/unit/media_prep.rs"]
mod extra_tests;
