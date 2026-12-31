use super::*;

fn suffix(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}
pub fn allowed_extensions(tool_name: &str) -> Option<&'static [&'static str]> {
    match tool_name {
        "send_voice" => Some(&[
            ".ogg", ".oga", ".opus", ".mp3", ".m4a", ".wav", ".flac", ".aac",
        ]),
        "send_sticker" => Some(&[".webp", ".webm", ".tgs"]),
        "set_profile_photo" | "edit_chat_photo" => Some(&[".jpg", ".jpeg", ".png", ".webp"]),
        _ => None,
    }
}

pub fn ensure_extension_allowed(tool_name: &str, path: &Path) -> Result<()> {
    let Some(allowed) = allowed_extensions(tool_name) else {
        return Ok(());
    };
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    ensure!(
        allowed.contains(&ext.as_str()),
        "File extension is not allowed for {tool_name}. Allowed: {}.",
        allowed.join(", ")
    );
    Ok(())
}

pub fn max_upload_bytes(tool_name: &str) -> Option<u64> {
    match tool_name {
        "send_file"
        | "send_album"
        | "upload_file"
        | "edit_message_media"
        | "send_disappearing_media" => Some(200 * 1024 * 1024),
        "send_voice" => Some(100 * 1024 * 1024),
        "send_sticker" => Some(10 * 1024 * 1024),
        "set_profile_photo" | "edit_chat_photo" => Some(50 * 1024 * 1024),
        _ => None,
    }
}
pub fn ensure_size_within_limit(tool_name: &str, path: &Path) -> Result<()> {
    if let Some(max_bytes) = max_upload_bytes(tool_name) {
        let size = std::fs::metadata(path)
            .with_context(|| format!("File is not readable: {}", path.display()))?
            .len();
        ensure!(
            size <= max_bytes,
            "File is too large for {tool_name}: {size} bytes (limit: {max_bytes} bytes)."
        );
    }
    Ok(())
}
pub fn looks_like_voice(data: &[u8]) -> Option<bool> {
    if !data.starts_with(b"OggS") || data.len() <= 4 {
        return None;
    }
    let start = [b"OpusTags".as_slice(), b"\x03vorbis"]
        .into_iter()
        .filter_map(|header| {
            data.windows(header.len())
                .position(|s| s == header)
                .map(|i| i + header.len())
        })
        .min()?;
    let comment = &data[start..];
    let has_music_tag = [
        b"TITLE=".as_slice(),
        b"ARTIST=",
        b"ALBUM=",
        b"ALBUMARTIST=",
        b"TRACKNUMBER=",
        b"GENRE=",
        b"PERFORMER=",
        b"COMPOSER=",
    ]
    .iter()
    .any(|tag| {
        comment.windows(tag.len()).enumerate().any(|(i, part)| {
            part.eq_ignore_ascii_case(tag) && (i == 0 || !comment[i - 1].is_ascii_alphabetic())
        })
    });
    Some(!has_music_tag)
}
pub fn infer_kind(path: &Path) -> String {
    let ext = suffix(path);
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "bmp" | "heic" | "heif" => "photo",
        "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" => "video",
        "mp3" | "m4a" | "flac" | "wav" | "aac" => "audio",
        "ogg" | "oga" | "opus" => {
            // Ogg music carries title/artist tags. A recording without those defaults to voice.
            let data = std::fs::File::open(path).ok().map(|file| {
                use std::io::Read;
                let mut data = vec![];
                let _ = file.take(65536).read_to_end(&mut data);
                data
            });
            match data.as_deref().and_then(looks_like_voice) {
                Some(false) => "audio",
                Some(true) | None => "voice_note",
            }
        }
        "gif" => "animation",
        "tgs" => "sticker",
        _ => "document",
    }
    .to_owned()
}
pub fn validate_kind(path: &Path, kind: &str, caption: &str) -> Result<()> {
    ensure!(
        matches!(
            kind,
            "photo"
                | "video"
                | "document"
                | "audio"
                | "animation"
                | "sticker"
                | "video_note"
                | "voice_note"
        ),
        "Unsupported media kind"
    );
    ensure!(
        caption.is_empty() || !matches!(kind, "sticker" | "video_note"),
        "Stickers and video notes cannot carry captions"
    );
    let ext = suffix(path);
    let compatible = match kind {
        "photo" => matches!(
            ext.as_str(),
            "jpg" | "jpeg" | "png" | "webp" | "bmp" | "heic" | "heif"
        ),
        "voice_note" => matches!(
            ext.as_str(),
            "ogg" | "oga" | "opus" | "mp3" | "m4a" | "wav" | "flac" | "aac"
        ),
        "audio" => matches!(
            ext.as_str(),
            "mp3" | "m4a" | "flac" | "wav" | "aac" | "ogg" | "oga" | "opus"
        ),
        "video" | "video_note" | "animation" => matches!(
            ext.as_str(),
            "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" | "gif"
        ),
        "sticker" => matches!(
            ext.as_str(),
            "jpg" | "jpeg" | "png" | "webp" | "tgs" | "webm"
        ),
        _ => true,
    };
    ensure!(
        compatible,
        "The selected media kind is incompatible with the file type"
    );
    Ok(())
}
pub(super) fn mime(path: &Path) -> &'static str {
    match suffix(path).as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "mp4" | "m4v" => "video/mp4",
        "avi" => "video/x-msvideo",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "aac" => "audio/aac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "tgs" => "application/x-tgsticker",
        _ => "application/octet-stream",
    }
}
