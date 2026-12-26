//! Pure-Rust Android-safe outgoing thumbnail generation and VoiceNote Ogg Opus preparation.
//! Official Telegram Android (`DrKLO/Telegram` `SecretChatHelper.java`) discards cached
//! inline thumbnails above 6000 B / 100x100 for Photo and 20000 B / 320x320 for Video/GIF/Document.
use anyhow::{Context, Result, bail};
use image::{DynamicImage, imageops::FilterType};
use numera_grammers_secret_chat::{
    manager::SendFileOptions,
    media::{MediaKind, guess_mime, resolve_kind},
};
use std::{
    io::{Cursor, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tempfile::NamedTempFile;

pub(super) const PHOTO_THUMB_MAX_DIM: u32 = 90;
#[cfg(test)]
pub(super) const PHOTO_THUMB_HARD_DIM: u32 = 100;
pub(super) const PHOTO_THUMB_MAX_BYTES: usize = 6000;
pub(super) const MEDIA_THUMB_MAX_DIM: u32 = 320;
pub(super) const MEDIA_THUMB_MAX_BYTES: usize = 20000;
const MAX_RASTER_INPUT_BYTES: u64 = 15 * 1024 * 1024;
const MAX_FRAME_PNG_BYTES: usize = 8 * 1024 * 1024;

/// Resize and JPEG-encode `img` preserving aspect ratio until dimensions `<= max_dim`
/// and byte size `<= max_bytes`. Returns `(jpeg_bytes, width, height)`.
pub(super) fn encode_jpeg_under_limit(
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
    for &dim in dim_steps {
        let target = dim.min(max_dim);
        let scaled = if w > target || h > target {
            img.resize(target, target, FilterType::Triangle)
        } else {
            img.clone()
        };
        let (tw, th) = (scaled.width(), scaled.height());
        if tw == 0 || th == 0 || tw > max_dim || th > max_dim {
            continue;
        }
        let rgb = DynamicImage::ImageRgb8(scaled.to_rgb8());
        for &quality in qualities {
            let mut out = Cursor::new(Vec::with_capacity(max_bytes.min(8192)));
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
            if enc.encode_image(&rgb).is_err() {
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

/// Check whether `header` begins with an Ogg page carrying an `OpusHead` packet.
pub(super) fn is_ogg_opus(header: &[u8]) -> bool {
    header.len() >= 36 && &header[..4] == b"OggS" && header.windows(8).any(|w| w == b"OpusHead")
}

fn read_prefix(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(limit.min(64 * 1024));
    (&mut file).take(limit as u64).read_to_end(&mut buf).ok()?;
    Some(buf)
}

const FFMPEG_BIN: &str = if cfg!(windows) {
    "ffmpeg.exe"
} else {
    "ffmpeg"
};

fn run_bounded_ffmpeg(args: &[String], timeout: Duration, max_stdout: usize) -> Result<Vec<u8>> {
    let mut cmd = Command::new(FFMPEG_BIN);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().context("Failed to start ffmpeg")?;
    let stdout = child.stdout.take();
    let deadline = std::time::Instant::now() + timeout;
    let reader = std::thread::spawn(move || -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(pipe) = stdout {
            let _ = pipe.take((max_stdout as u64) + 1).read_to_end(&mut out);
        }
        out
    });
    loop {
        if let Some(status) = child.try_wait()? {
            let bytes = reader.join().unwrap_or_default();
            if !status.success() {
                bail!("FFmpeg exited with status {status}");
            }
            if bytes.len() > max_stdout {
                bail!("FFmpeg output exceeded the byte cap");
            }
            return Ok(bytes);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            bail!("FFmpeg operation exceeded its time limit");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Transcode a non-Ogg-Opus audio file to a mono 48 kHz Ogg Opus temporary file
/// so Telegram Android renders it as a Voice Note with duration and waveform.
pub(super) fn transcode_to_ogg_opus(input: &Path) -> Result<NamedTempFile> {
    let canon_input = std::fs::canonicalize(input).context("Input audio file is unavailable")?;
    let temp = tempfile::Builder::new()
        .prefix("voice-")
        .suffix(".ogg")
        .tempfile()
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
        "-f".into(),
        "ogg".into(),
        temp.path().display().to_string(),
    ];
    let _ = run_bounded_ffmpeg(&args, Duration::from_secs(30), 64 * 1024)?;
    Ok(temp)
}

fn extract_video_frame(input: &Path) -> Option<DynamicImage> {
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

/// Prepare outgoing secret-chat media:
/// - Ensures `VoiceNote` carries Ogg Opus (transcoding via `ffmpeg` when needed) and drops `title`/`performer`.
/// - Auto-generates Android-safe JPEG thumbnails when the caller did not supply one.
///
/// Returns `Ok((upload_path, Some(temp_file)))` when a transcoded file should be uploaded instead of `file_path`.
pub(super) fn prepare_outgoing_media(
    file_path: &Path,
    options: &mut SendFileOptions,
) -> Result<(PathBuf, Option<NamedTempFile>)> {
    let name = file_path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or_default();
    let mime = guess_mime(name);
    let header = read_prefix(file_path, 64 * 1024).unwrap_or_default();
    let effective_kind = match options.kind {
        Some(k) => k,
        None => resolve_kind(None, &mime, &options.caption, &header).unwrap_or(MediaKind::Document),
    };

    let mut temp_file: Option<NamedTempFile> = None;
    let mut upload_path = file_path.to_path_buf();

    if effective_kind == MediaKind::VoiceNote {
        options.kind = Some(MediaKind::VoiceNote);
        options.metadata.title = None;
        options.metadata.performer = None;
        if !is_ogg_opus(&header) {
            let transcoded = transcode_to_ogg_opus(file_path)?;
            upload_path = transcoded.path().to_path_buf();
            temp_file = Some(transcoded);
            options.mime_type = Some("audio/ogg".into());
        }
    }

    if options.metadata.thumbnail.is_none() {
        let file_len = std::fs::metadata(file_path).map(|m| m.len()).unwrap_or(0);
        match effective_kind {
            MediaKind::Photo if file_len > 0 && file_len <= MAX_RASTER_INPUT_BYTES => {
                if let Ok(img) = image::open(file_path) {
                    if let (Ok(iw), Ok(ih)) =
                        (i32::try_from(img.width()), i32::try_from(img.height()))
                    {
                        options.metadata.width.get_or_insert(iw);
                        options.metadata.height.get_or_insert(ih);
                    }
                    if let Some((thumb, tw, th)) =
                        encode_jpeg_under_limit(&img, PHOTO_THUMB_MAX_DIM, PHOTO_THUMB_MAX_BYTES)
                    {
                        options.metadata.thumbnail = Some(thumb);
                        options.metadata.thumbnail_size = Some((tw, th));
                    }
                }
            }
            MediaKind::Video | MediaKind::VideoNote | MediaKind::Animation => {
                let frame = if file_len > 0 && file_len <= MAX_RASTER_INPUT_BYTES {
                    image::open(file_path).ok()
                } else {
                    None
                }
                .or_else(|| extract_video_frame(file_path));
                if let Some(img) = frame {
                    if let (Ok(iw), Ok(ih)) =
                        (i32::try_from(img.width()), i32::try_from(img.height()))
                    {
                        options.metadata.width.get_or_insert(iw);
                        options.metadata.height.get_or_insert(ih);
                    }
                    if let Some((thumb, tw, th)) =
                        encode_jpeg_under_limit(&img, MEDIA_THUMB_MAX_DIM, MEDIA_THUMB_MAX_BYTES)
                    {
                        options.metadata.thumbnail = Some(thumb);
                        options.metadata.thumbnail_size = Some((tw, th));
                    }
                }
            }
            MediaKind::Document if file_len > 0 && file_len <= MAX_RASTER_INPUT_BYTES => {
                if let Ok(img) = image::open(file_path)
                    && let Some((thumb, tw, th)) =
                        encode_jpeg_under_limit(&img, MEDIA_THUMB_MAX_DIM, MEDIA_THUMB_MAX_BYTES)
                {
                    options.metadata.thumbnail = Some(thumb);
                    options.metadata.thumbnail_size = Some((tw, th));
                }
            }
            _ => {}
        }
    }

    Ok((upload_path, temp_file))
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
    fn generates_android_safe_photo_and_media_thumbnails() {
        let img = sample_image(1280, 960);
        let (photo_thumb, pw, ph) =
            encode_jpeg_under_limit(&img, PHOTO_THUMB_MAX_DIM, PHOTO_THUMB_MAX_BYTES).unwrap();
        assert!(photo_thumb.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(photo_thumb.len() <= PHOTO_THUMB_MAX_BYTES);
        assert!(pw <= PHOTO_THUMB_HARD_DIM as i32 && ph <= PHOTO_THUMB_HARD_DIM as i32);

        let (media_thumb, mw, mh) =
            encode_jpeg_under_limit(&img, MEDIA_THUMB_MAX_DIM, MEDIA_THUMB_MAX_BYTES).unwrap();
        assert!(media_thumb.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(media_thumb.len() <= MEDIA_THUMB_MAX_BYTES);
        assert!(mw <= MEDIA_THUMB_MAX_DIM as i32 && mh <= MEDIA_THUMB_MAX_DIM as i32);
    }

    #[test]
    fn preserves_explicit_caller_thumbnail_and_detects_ogg_opus() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.png");
        sample_image(640, 480).save(&path).unwrap();
        let explicit = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        let mut opts = SendFileOptions {
            kind: Some(MediaKind::Photo),
            ..Default::default()
        };
        opts.metadata.thumbnail = Some(explicit.clone());
        opts.metadata.thumbnail_size = Some((10, 10));
        let (_, temp) = prepare_outgoing_media(&path, &mut opts).unwrap();
        assert!(temp.is_none());
        assert_eq!(
            opts.metadata.thumbnail.as_deref(),
            Some(explicit.as_slice())
        );

        let mut opus_header = vec![0u8; 40];
        opus_header[..4].copy_from_slice(b"OggS");
        opus_header[28..36].copy_from_slice(b"OpusHead");
        assert!(is_ogg_opus(&opus_header));
        assert!(!is_ogg_opus(b"ID3\x03\x00\x00"));
    }
}
