//! Pure metadata helpers for incoming secret-chat filenames and Telegram 5-bit waveforms.
use numera_grammers_secret_chat::enums::{DecryptedMessageMedia, DocumentAttribute};
use serde_json::{Value, json};
use std::path::Path;

const MAX_FILENAME_CHARS: usize = 120;
const MAX_WAVEFORM_BYTES: usize = 63;

fn is_windows_reserved_name(name: &str) -> bool {
    let normalized = name.replace('¹', "1").replace('²', "2").replace('³', "3");
    let stem = normalized
        .split('.')
        .next()
        .unwrap_or(&normalized)
        .trim_end();
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM0", "COM1", "COM2", "COM3", "COM4",
        "COM5", "COM6", "COM7", "COM8", "COM9", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5",
        "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    RESERVED.iter().any(|r| stem.eq_ignore_ascii_case(r))
}

fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Sanitize a sender-provided incoming filename while preserving its original name
/// and extension. Rejects path traversal components, control characters, Windows
/// reserved characters/device names, bidi overrides, and empty names.
pub(crate) fn sanitize_incoming_filename(raw: &str) -> Option<String> {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let mut cleaned = String::with_capacity(base.len().min(MAX_FILENAME_CHARS));
    for ch in base.chars() {
        if !ch.is_control()
            && !is_bidi_control(ch)
            && !matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }
    if is_windows_reserved_name(trimmed) {
        return None;
    }
    if trimmed.chars().count() <= MAX_FILENAME_CHARS {
        return Some(trimmed.to_owned());
    }
    // Preserve extension when capping length.
    let path = Path::new(trimmed);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !ext.is_empty() && ext.len() + 1 < MAX_FILENAME_CHARS {
        let keep = MAX_FILENAME_CHARS - ext.len() - 1;
        let stem: String = trimmed.chars().take(keep).collect();
        let stem = stem.trim().trim_end_matches('.');
        if !stem.is_empty() && !is_windows_reserved_name(stem) {
            return Some(format!("{stem}.{ext}"));
        }
    }
    let capped: String = trimmed.chars().take(MAX_FILENAME_CHARS).collect();
    let capped = capped.trim().trim_matches('.');
    (!capped.is_empty() && !is_windows_reserved_name(capped)).then(|| capped.to_owned())
}

/// Disambiguate a sanitized filename with `-{suffix}` before its extension.
pub(crate) fn disambiguate_filename(filename: &str, suffix: &str) -> String {
    if let Some((stem, ext)) = filename.rsplit_once('.')
        && !stem.is_empty()
        && !ext.is_empty()
    {
        format!("{stem}-{suffix}.{ext}")
    } else {
        format!("{filename}-{suffix}")
    }
}

/// Extract the original sender-supplied filename from a decrypted media object.
pub(crate) fn media_original_filename(media: &DecryptedMessageMedia) -> Option<String> {
    use DecryptedMessageMedia as Media;
    let raw = match media {
        Media::Document(d) => super::format::attr_filename(&d.attributes),
        Media::DocumentLegacy7afe8ae2(d) => super::format::attr_filename(&d.attributes),
        Media::ExternalDocument(d) => super::format::attr_filename(&d.attributes),
        Media::DocumentLegacyb095434b(d) => Some(d.file_name.as_str()),
        _ => None,
    }?;
    sanitize_incoming_filename(raw)
}

/// Unpack Telegram's bitpacked 5-bit waveform bytes (`<= 63` bytes) into `0..=31` samples.
pub(crate) fn unpack_waveform(packed: &[u8]) -> Vec<u8> {
    let capped = &packed[..packed.len().min(MAX_WAVEFORM_BYTES)];
    let sample_count = (capped.len() * 8 / 5).min(100);
    let mut samples = Vec::with_capacity(sample_count);
    for i in 0..sample_count {
        let bit_pos = i * 5;
        let byte_idx = bit_pos / 8;
        let bit_off = bit_pos % 8;
        let mut val = (capped[byte_idx] >> bit_off) & 0x1F;
        if bit_off > 3 && byte_idx + 1 < capped.len() {
            val |= (capped[byte_idx + 1] << (8 - bit_off)) & 0x1F;
        }
        samples.push(val);
    }
    samples
}

/// Pack `1..=100` 5-bit waveform samples (`0..=31`) into Telegram's `<= 63`-byte wire format.
pub(crate) fn pack_waveform_samples(samples: &[u8]) -> Vec<u8> {
    let count = samples.len().min(100);
    if count == 0 {
        return Vec::new();
    }
    let byte_len = (count * 5).div_ceil(8).min(MAX_WAVEFORM_BYTES);
    let mut packed = vec![0u8; byte_len];
    for (i, &raw) in samples.iter().take(count).enumerate() {
        let sample = raw.min(31);
        let bit_pos = i * 5;
        let byte_idx = bit_pos / 8;
        let bit_off = bit_pos % 8;
        packed[byte_idx] |= sample << bit_off;
        if bit_off > 3 && byte_idx + 1 < byte_len {
            packed[byte_idx + 1] |= sample >> (8 - bit_off);
        }
    }
    packed
}

/// Collect structured fields (filename, duration, waveform, voice, title, performer, w/h)
/// from a decrypted media object for `read_secret_messages`.
pub(crate) fn populate_media_fields(row: &mut Value, media: &DecryptedMessageMedia) {
    use DecryptedMessageMedia as Media;
    if let Some(name) = media_original_filename(media) {
        row["file_name"] = json!(name);
    }
    match media {
        Media::Photo(p) => {
            if p.w > 0 && p.h > 0 {
                row["width"] = json!(p.w);
                row["height"] = json!(p.h);
            }
        }
        Media::Video(v) => {
            row["duration"] = json!(v.duration);
            if v.w > 0 && v.h > 0 {
                row["width"] = json!(v.w);
                row["height"] = json!(v.h);
            }
        }
        Media::VideoLegacy524a415d(v) => {
            row["duration"] = json!(v.duration);
            if v.w > 0 && v.h > 0 {
                row["width"] = json!(v.w);
                row["height"] = json!(v.h);
            }
        }
        Media::Audio(a) => {
            row["duration"] = json!(a.duration);
        }
        Media::AudioLegacy6080758f(a) => {
            row["duration"] = json!(a.duration);
        }
        Media::Document(d) => apply_document_attributes(row, &d.attributes),
        Media::DocumentLegacy7afe8ae2(d) => apply_document_attributes(row, &d.attributes),
        Media::ExternalDocument(d) => apply_document_attributes(row, &d.attributes),
        _ => {}
    }
}

fn apply_document_attributes(row: &mut Value, attributes: &[DocumentAttribute]) {
    for attr in attributes {
        match attr {
            DocumentAttribute::Audio(a) => {
                row["duration"] = json!(a.duration);
                if a.voice {
                    row["voice"] = json!(true);
                }
                if let Some(title) = a.title.as_deref().filter(|s| !s.is_empty()) {
                    row["title"] = json!(title);
                }
                if let Some(performer) = a.performer.as_deref().filter(|s| !s.is_empty()) {
                    row["performer"] = json!(performer);
                }
                if let Some(wf) = a.waveform.as_deref().filter(|b| !b.is_empty()) {
                    row["waveform"] = json!(unpack_waveform(wf));
                }
            }
            DocumentAttribute::AudioLegacy51448e5(a) => {
                row["duration"] = json!(a.duration);
            }
            DocumentAttribute::AudioLegacyded218e0(a) => {
                row["duration"] = json!(a.duration);
                if !a.title.is_empty() {
                    row["title"] = json!(a.title);
                }
                if !a.performer.is_empty() {
                    row["performer"] = json!(a.performer);
                }
            }
            DocumentAttribute::Video(v) => {
                row["duration"] = json!(v.duration);
                if v.w > 0 && v.h > 0 {
                    row["width"] = json!(v.w);
                    row["height"] = json!(v.h);
                }
            }
            DocumentAttribute::VideoModern(v) => {
                row["duration"] = json!(v.duration.round() as i32);
                if v.w > 0 && v.h > 0 {
                    row["width"] = json!(v.w);
                    row["height"] = json!(v.h);
                }
            }
            DocumentAttribute::ImageSize(s) if s.w > 0 && s.h > 0 => {
                row["width"] = json!(s.w);
                row["height"] = json!(s.h);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use numera_grammers_secret_chat::types::{
        DecryptedMessageMediaDocument, DocumentAttributeAudio, DocumentAttributeFilename,
        PhotoSizeEmpty,
    };

    #[test]
    fn sanitizes_incoming_filenames_and_rejects_traversal_or_device_names() {
        assert_eq!(
            sanitize_incoming_filename("report 2026.pdf"),
            Some("report 2026.pdf".to_owned())
        );
        assert_eq!(
            sanitize_incoming_filename("../../evil/path/photo.png"),
            Some("photo.png".to_owned())
        );
        assert_eq!(
            sanitize_incoming_filename("a:b*c?d<e>f|g.mp3"),
            Some("abcdefg.mp3".to_owned())
        );
        assert_eq!(sanitize_incoming_filename("CON.txt"), None);
        assert_eq!(sanitize_incoming_filename("..."), None);
        assert_eq!(
            disambiguate_filename("sticker.webm", "12345"),
            "sticker-12345.webm"
        );
    }

    #[test]
    fn packs_and_unpacks_5bit_waveform_and_surfaces_voice_metadata() {
        let samples: Vec<u8> = (0..100).map(|i| (i * 7 % 32) as u8).collect();
        let packed = pack_waveform_samples(&samples);
        assert_eq!(packed.len(), 63);
        let unpacked = unpack_waveform(&packed);
        assert_eq!(unpacked, samples);

        let media = DecryptedMessageMedia::Document(DecryptedMessageMediaDocument {
            thumb: Vec::new(),
            thumb_w: 0,
            thumb_h: 0,
            mime_type: "audio/ogg".into(),
            size: 4096,
            key: vec![0; 32],
            iv: vec![0; 32],
            attributes: vec![
                DocumentAttributeAudio {
                    voice: true,
                    duration: 12,
                    title: None,
                    performer: None,
                    waveform: Some(packed),
                }
                .into(),
                DocumentAttributeFilename {
                    file_name: "note.ogg".into(),
                }
                .into(),
            ],
            caption: String::new(),
        });
        let mut row = json!({"type": "voice_note"});
        populate_media_fields(&mut row, &media);
        assert_eq!(row["duration"], 12);
        assert_eq!(row["voice"], true);
        assert_eq!(row["file_name"], "note.ogg");
        assert_eq!(row["waveform"].as_array().unwrap().len(), 100);
        let _ = PhotoSizeEmpty { r#type: "s".into() };
    }
}
