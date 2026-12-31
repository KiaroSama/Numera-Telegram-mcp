//! Secret-chat outgoing media preparation delegating shared codecs/thumbnails
//! to `crate::media_prep` (Ogg Opus voice notes, square video notes, safe thumbnails).
use crate::media_prep::MAX_RASTER_INPUT_BYTES;
pub(super) use crate::media_prep::{
    MEDIA_THUMB_MAX_BYTES, MEDIA_THUMB_MAX_DIM, PHOTO_THUMB_MAX_BYTES, PHOTO_THUMB_MAX_DIM,
    encode_jpeg_under_limit, extract_audio_cover_art, extract_video_frame, is_ogg_opus,
    ogg_opus_has_music_tags, probe_audio_metadata, probe_media_duration_seconds, read_prefix,
    sniff_audio_file_metadata, sniff_mp4_file_metadata, sniff_voice_file_metadata,
    strip_ogg_opus_metadata, transcode_to_ogg_opus, transcode_to_video_note,
};
use anyhow::Result;
use numera_grammers_secret_chat::{
    manager::SendFileOptions,
    media::{MediaKind, guess_mime, resolve_kind},
};
use std::path::{Path, PathBuf};
use tempfile::TempPath;

fn is_blank_meta(value: &Option<String>) -> bool {
    value.as_deref().is_none_or(|s| s.trim().is_empty())
}

/// Resolve the effective `MediaKind` using the exact same rules as `prepare_outgoing_media`.
pub(super) fn effective_media_kind(
    file_path: &Path,
    options_kind: Option<MediaKind>,
    mime_override: Option<&str>,
    caption: &str,
) -> MediaKind {
    if let Some(k) = options_kind {
        return k;
    }
    let name = file_path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or_default();
    let guessed = guess_mime(name);
    let mime = mime_override
        .filter(|m| !m.trim().is_empty())
        .unwrap_or(&guessed);
    let header = read_prefix(file_path, 64 * 1024).unwrap_or_default();
    resolve_kind(None, mime, caption, &header).unwrap_or(MediaKind::Document)
}

/// Prepare outgoing secret-chat media:
/// - Ensures `VoiceNote` carries Ogg Opus (transcoding via `ffmpeg` when needed) and drops `title`/`performer`.
/// - Transcodes ordinary videos into square 1:1 H.264 MP4 when `MediaKind::VideoNote` is requested.
/// - Fills missing `duration`/`title`/`performer` and cover-art JPEG thumbnails on `MediaKind::Audio`.
/// - Auto-generates Android-safe JPEG thumbnails when the caller did not supply one.
///
/// Returns `Ok((upload_path, Some(temp_file)))` when a transcoded file should be uploaded instead of `file_path`.
pub(super) fn prepare_outgoing_media(
    file_path: &Path,
    options: &mut SendFileOptions,
) -> Result<(PathBuf, Option<TempPath>)> {
    let name = file_path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or_default();
    let guessed = guess_mime(name);
    let mime = options
        .mime_type
        .as_deref()
        .filter(|m| !m.trim().is_empty())
        .unwrap_or(&guessed);
    let header = read_prefix(file_path, 64 * 1024).unwrap_or_default();
    let effective_kind = match options.kind {
        Some(k) => k,
        None => resolve_kind(None, mime, &options.caption, &header).unwrap_or(MediaKind::Document),
    };

    let mut temp_file: Option<TempPath> = None;
    let mut upload_path = file_path.to_path_buf();
    let mut audio_cover_art: Option<Vec<u8>> = None;

    if effective_kind == MediaKind::VoiceNote {
        options.kind = Some(MediaKind::VoiceNote);
        options.metadata.title = None;
        options.metadata.performer = None;
        if options.metadata.duration == Some(0) {
            options.metadata.duration = None;
        }
        if !is_ogg_opus(&header) {
            let transcoded = transcode_to_ogg_opus(file_path)?;
            upload_path = transcoded.to_path_buf();
            temp_file = Some(transcoded);
            options.mime_type = Some("audio/ogg".into());
        } else if ogg_opus_has_music_tags(&header) {
            let cleaned = strip_ogg_opus_metadata(file_path)?;
            upload_path = cleaned.to_path_buf();
            temp_file = Some(cleaned);
            options.mime_type = Some("audio/ogg".into());
        }
        if let Some((duration, waveform)) = sniff_voice_file_metadata(&upload_path) {
            options.metadata.duration.get_or_insert(duration.max(1));
            if options.metadata.waveform.as_ref().is_none_or(Vec::is_empty) && !waveform.is_empty()
            {
                options.metadata.waveform = Some(waveform);
            }
        }
        if options.metadata.duration.is_none()
            && let Some(duration) = probe_media_duration_seconds(&upload_path)
        {
            options.metadata.duration = Some(duration.max(1));
        }
    } else if effective_kind == MediaKind::VideoNote {
        options.kind = Some(MediaKind::VideoNote);
        options.metadata.title = None;
        options.metadata.performer = None;
        if options.metadata.duration == Some(0) {
            options.metadata.duration = None;
        }
        let transcoded = transcode_to_video_note(file_path)?;
        upload_path = transcoded.to_path_buf();
        temp_file = Some(transcoded);
        options.mime_type = Some("video/mp4".into());
        if let Some(sniffed) = sniff_mp4_file_metadata(&upload_path) {
            if let Some(d) = sniffed.duration {
                options.metadata.duration.get_or_insert(d.max(1));
            }
            if let Some((w, h)) = sniffed.dimensions {
                options.metadata.width.get_or_insert(w);
                options.metadata.height.get_or_insert(h);
            }
        }
        if options.metadata.duration.is_none()
            && let Some(duration) = probe_media_duration_seconds(&upload_path)
        {
            options.metadata.duration = Some(duration.max(1));
        }
    } else if effective_kind == MediaKind::Audio {
        if options.metadata.duration == Some(0) {
            options.metadata.duration = None;
        }
        if let Some(mut meta) = sniff_audio_file_metadata(file_path) {
            if options.metadata.duration.is_none() {
                options.metadata.duration = meta.duration.filter(|&d| d > 0);
            }
            if is_blank_meta(&options.metadata.title) {
                options.metadata.title = meta
                    .title
                    .take()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
            }
            if is_blank_meta(&options.metadata.performer) {
                options.metadata.performer = meta
                    .performer
                    .take()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
            }
            audio_cover_art = meta.cover_art.take();
        }
        if (options.metadata.duration.is_none()
            || is_blank_meta(&options.metadata.title)
            || is_blank_meta(&options.metadata.performer))
            && let Some(probed) = probe_audio_metadata(file_path)
        {
            if options.metadata.duration.is_none() {
                options.metadata.duration = probed.duration.filter(|&d| d > 0);
            }
            if is_blank_meta(&options.metadata.title) {
                options.metadata.title = probed.title;
            }
            if is_blank_meta(&options.metadata.performer) {
                options.metadata.performer = probed.performer;
            }
        }
    }

    if options.metadata.thumbnail.is_none() {
        let thumb_source = upload_path.as_path();
        let file_len = std::fs::metadata(thumb_source)
            .map(|m| m.len())
            .unwrap_or(0);
        match effective_kind {
            MediaKind::Photo if file_len > 0 && file_len <= MAX_RASTER_INPUT_BYTES => {
                if let Ok(img) = image::open(thumb_source) {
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
                    image::open(thumb_source).ok()
                } else {
                    None
                }
                .or_else(|| extract_video_frame(thumb_source));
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
            MediaKind::Audio => {
                let art = audio_cover_art
                    .filter(|b| !b.is_empty() && (b.len() as u64) <= MAX_RASTER_INPUT_BYTES)
                    .and_then(|b| image::load_from_memory(&b).ok())
                    .or_else(|| extract_audio_cover_art(thumb_source));
                if let Some(img) = art
                    && let Some((thumb, tw, th)) =
                        encode_jpeg_under_limit(&img, MEDIA_THUMB_MAX_DIM, MEDIA_THUMB_MAX_BYTES)
                {
                    options.metadata.thumbnail = Some(thumb);
                    options.metadata.thumbnail_size = Some((tw, th));
                }
            }
            MediaKind::Document if file_len > 0 && file_len <= MAX_RASTER_INPUT_BYTES => {
                if let Ok(img) = image::open(thumb_source)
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

    fn sample_image(w: u32, h: u32) -> image::DynamicImage {
        let img = ImageBuffer::from_fn(w, h, |x, y| {
            Rgb([(x % 256) as u8, (y % 256) as u8, ((x ^ y) % 256) as u8])
        });
        image::DynamicImage::ImageRgb8(img)
    }

    #[test]
    fn generates_android_safe_photo_and_media_thumbnails() {
        let img = sample_image(1280, 960);
        let (photo_thumb, pw, ph) =
            encode_jpeg_under_limit(&img, PHOTO_THUMB_MAX_DIM, PHOTO_THUMB_MAX_BYTES).unwrap();
        assert!(photo_thumb.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(photo_thumb.len() <= PHOTO_THUMB_MAX_BYTES);
        assert!(pw <= 100 && ph <= 100);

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
        assert!(!is_ogg_opus(b"not-ogg"));
    }

    fn build_id3v23_frame(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(10 + payload.len());
        frame.extend_from_slice(id);
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(&[0, 0]);
        frame.extend_from_slice(payload);
        frame
    }

    fn encode_synchsafe(n: u32) -> [u8; 4] {
        [
            ((n >> 21) & 0x7f) as u8,
            ((n >> 14) & 0x7f) as u8,
            ((n >> 7) & 0x7f) as u8,
            (n & 0x7f) as u8,
        ]
    }

    fn build_sample_id3v23_mp3(title: &str, artist: &str, cover_png: &[u8]) -> Vec<u8> {
        let mut tit2 = vec![0x00];
        tit2.extend_from_slice(title.as_bytes());
        let mut tpe1 = vec![0x00];
        tpe1.extend_from_slice(artist.as_bytes());
        let mut apic = vec![0x00];
        apic.extend_from_slice(b"image/png\0");
        apic.push(0x03);
        apic.push(0x00);
        apic.extend_from_slice(cover_png);

        let mut body = Vec::new();
        body.extend_from_slice(&build_id3v23_frame(b"TIT2", &tit2));
        body.extend_from_slice(&build_id3v23_frame(b"TPE1", &tpe1));
        body.extend_from_slice(&build_id3v23_frame(b"APIC", &apic));

        let mut out = Vec::new();
        out.extend_from_slice(b"ID3");
        out.extend_from_slice(&[3, 0, 0]);
        out.extend_from_slice(&encode_synchsafe(body.len() as u32));
        out.extend_from_slice(&body);

        // 80 MPEG-1 Layer III CBR frames (128 kbps, 44.1 kHz, 417 bytes each -> ~2.09s).
        for _ in 0..80 {
            let mut frame = vec![0u8; 417];
            frame[0] = 0xFF;
            frame[1] = 0xFB;
            frame[2] = 0x90;
            frame[3] = 0x00;
            out.extend_from_slice(&frame);
        }
        out
    }

    #[test]
    fn populates_audio_metadata_and_cover_art_thumbnail_from_id3v2_mp3() {
        let dir = tempfile::tempdir().unwrap();
        let mut cover_png = std::io::Cursor::new(Vec::new());
        sample_image(640, 480)
            .write_to(&mut cover_png, image::ImageFormat::Png)
            .unwrap();
        let mp3_bytes = build_sample_id3v23_mp3("Be To Madyoonam", "Moein", cover_png.get_ref());
        let path = dir.path().join("sample.mp3");
        std::fs::write(&path, mp3_bytes).unwrap();

        let mut opts = SendFileOptions {
            kind: Some(MediaKind::Audio),
            ..Default::default()
        };
        opts.metadata.duration = Some(0);
        let (_, temp) = prepare_outgoing_media(&path, &mut opts).unwrap();
        assert!(temp.is_none());
        assert_eq!(opts.metadata.title.as_deref(), Some("Be To Madyoonam"));
        assert_eq!(opts.metadata.performer.as_deref(), Some("Moein"));
        assert!(opts.metadata.duration.is_some_and(|d| d >= 1));
        let thumb = opts.metadata.thumbnail.as_ref().expect("cover thumbnail");
        assert!(thumb.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(thumb.len() <= MEDIA_THUMB_MAX_BYTES);
        let (tw, th) = opts.metadata.thumbnail_size.expect("thumbnail size");
        assert!(tw <= MEDIA_THUMB_MAX_DIM as i32 && th <= MEDIA_THUMB_MAX_DIM as i32);
    }

    #[test]
    fn preserves_explicit_caller_audio_metadata_and_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let mut cover_png = std::io::Cursor::new(Vec::new());
        sample_image(640, 480)
            .write_to(&mut cover_png, image::ImageFormat::Png)
            .unwrap();
        let mp3_bytes =
            build_sample_id3v23_mp3("Embedded Title", "Embedded Artist", cover_png.get_ref());
        let path = dir.path().join("sample.mp3");
        std::fs::write(&path, mp3_bytes).unwrap();

        let explicit_thumb = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        let mut opts = SendFileOptions {
            kind: Some(MediaKind::Audio),
            ..Default::default()
        };
        opts.metadata.duration = Some(42);
        opts.metadata.title = Some("Custom Title".into());
        opts.metadata.performer = Some("Custom Artist".into());
        opts.metadata.thumbnail = Some(explicit_thumb.clone());
        opts.metadata.thumbnail_size = Some((12, 12));

        let (_, temp) = prepare_outgoing_media(&path, &mut opts).unwrap();
        assert!(temp.is_none());
        assert_eq!(opts.metadata.duration, Some(42));
        assert_eq!(opts.metadata.title.as_deref(), Some("Custom Title"));
        assert_eq!(opts.metadata.performer.as_deref(), Some("Custom Artist"));
        assert_eq!(
            opts.metadata.thumbnail.as_deref(),
            Some(explicit_thumb.as_slice())
        );
        assert_eq!(opts.metadata.thumbnail_size, Some((12, 12)));
    }

    #[test]
    fn resolves_effective_media_kind_and_auto_generates_photo_and_document_thumbnails() {
        let dir = tempfile::tempdir().unwrap();
        let photo_path = dir.path().join("pic.png");
        sample_image(500, 300).save(&photo_path).unwrap();

        assert_eq!(
            effective_media_kind(&photo_path, Some(MediaKind::Audio), None, ""),
            MediaKind::Audio
        );
        assert_eq!(
            effective_media_kind(&photo_path, None, Some("image/png"), ""),
            MediaKind::Photo
        );
        assert_eq!(
            effective_media_kind(&photo_path, None, None, ""),
            MediaKind::Photo
        );

        let mut photo_opts = SendFileOptions {
            kind: Some(MediaKind::Photo),
            ..Default::default()
        };
        let (upload, temp) = prepare_outgoing_media(&photo_path, &mut photo_opts).unwrap();
        assert_eq!(upload, photo_path);
        assert!(temp.is_none());
        assert_eq!(photo_opts.metadata.width, Some(500));
        assert_eq!(photo_opts.metadata.height, Some(300));
        let thumb = photo_opts.metadata.thumbnail.as_ref().unwrap();
        assert!(thumb.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(thumb.len() <= PHOTO_THUMB_MAX_BYTES);

        let mut doc_opts = SendFileOptions {
            kind: Some(MediaKind::Document),
            ..Default::default()
        };
        let (_, temp) = prepare_outgoing_media(&photo_path, &mut doc_opts).unwrap();
        assert!(temp.is_none());
        let doc_thumb = doc_opts.metadata.thumbnail.as_ref().unwrap();
        assert!(doc_thumb.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(doc_thumb.len() <= MEDIA_THUMB_MAX_BYTES);

        let mut anim_opts = SendFileOptions {
            kind: Some(MediaKind::Animation),
            ..Default::default()
        };
        let (_, temp) = prepare_outgoing_media(&photo_path, &mut anim_opts).unwrap();
        assert!(temp.is_none());
        assert!(anim_opts.metadata.thumbnail.is_some());
    }
}
