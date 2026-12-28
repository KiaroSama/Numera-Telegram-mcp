//! Secret-chat outgoing media preparation delegating shared codecs/thumbnails
//! to `crate::media_prep` (Ogg Opus voice notes, square video notes, safe thumbnails).
use crate::media_prep::MAX_RASTER_INPUT_BYTES;
pub(super) use crate::media_prep::{
    MEDIA_THUMB_MAX_BYTES, MEDIA_THUMB_MAX_DIM, PHOTO_THUMB_MAX_BYTES, PHOTO_THUMB_MAX_DIM,
    encode_jpeg_under_limit, extract_video_frame, is_ogg_opus, ogg_opus_has_music_tags,
    probe_media_duration_seconds, read_prefix, sniff_mp4_file_metadata, sniff_voice_file_metadata,
    strip_ogg_opus_metadata, transcode_to_ogg_opus, transcode_to_video_note,
};
use anyhow::Result;
use numera_grammers_secret_chat::{
    manager::SendFileOptions,
    media::{MediaKind, guess_mime, resolve_kind},
};
use std::path::{Path, PathBuf};
use tempfile::TempPath;

/// Prepare outgoing secret-chat media:
/// - Ensures `VoiceNote` carries Ogg Opus (transcoding via `ffmpeg` when needed) and drops `title`/`performer`.
/// - Transcodes ordinary videos into square 1:1 H.264 MP4 when `MediaKind::VideoNote` is requested.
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
    let mime = guess_mime(name);
    let header = read_prefix(file_path, 64 * 1024).unwrap_or_default();
    let effective_kind = match options.kind {
        Some(k) => k,
        None => resolve_kind(None, &mime, &options.caption, &header).unwrap_or(MediaKind::Document),
    };

    let mut temp_file: Option<TempPath> = None;
    let mut upload_path = file_path.to_path_buf();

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
}
