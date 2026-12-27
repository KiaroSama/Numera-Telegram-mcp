use numera_grammers_secret_chat::enums::{DecryptedMessageMedia, DocumentAttribute, MessageEntity};
use serde_json::{Value, json};
use std::path::Path;

pub(super) struct MediaDetails<'a> {
    pub(super) kind: &'static str,
    pub(super) caption: &'a str,
    pub(super) is_external_document: bool,
    pub(super) extra_field: Option<(&'static str, Value)>,
}

pub(super) fn media_details(media: &DecryptedMessageMedia) -> Option<MediaDetails<'_>> {
    use DecryptedMessageMedia as Media;
    match media {
        Media::Empty => None,
        Media::Photo(photo) => Some(MediaDetails {
            kind: "photo",
            caption: photo.caption.as_str(),
            is_external_document: false,
            extra_field: None,
        }),
        Media::PhotoLegacy32798a8c(_) => Some(MediaDetails {
            kind: "photo",
            caption: "",
            is_external_document: false,
            extra_field: None,
        }),
        Media::Video(video) => Some(MediaDetails {
            kind: "video",
            caption: video.caption.as_str(),
            is_external_document: false,
            extra_field: None,
        }),
        Media::VideoLegacy524a415d(_) | Media::VideoLegacy4cee6ef3(_) => Some(MediaDetails {
            kind: "video",
            caption: "",
            is_external_document: false,
            extra_field: None,
        }),
        Media::Audio(_) | Media::AudioLegacy6080758f(_) => Some(MediaDetails {
            kind: "audio",
            caption: "",
            is_external_document: false,
            extra_field: None,
        }),
        Media::Document(document) => Some(MediaDetails {
            kind: document_kind(&document.attributes),
            caption: &document.caption,
            is_external_document: false,
            extra_field: None,
        }),
        Media::DocumentLegacy7afe8ae2(document) => Some(MediaDetails {
            kind: document_kind(&document.attributes),
            caption: &document.caption,
            is_external_document: false,
            extra_field: None,
        }),
        Media::DocumentLegacyb095434b(_) => Some(MediaDetails {
            kind: "document",
            caption: "",
            is_external_document: false,
            extra_field: None,
        }),
        Media::ExternalDocument(ext) => Some(MediaDetails {
            kind: document_kind(&ext.attributes),
            caption: "",
            is_external_document: true,
            extra_field: Some((
                "external_document",
                super::external::external_document_metadata(ext),
            )),
        }),
        Media::GeoPoint(geo) => Some(MediaDetails {
            kind: "geo_point",
            caption: "",
            is_external_document: false,
            extra_field: Some(("geo", json!({"lat": geo.lat, "long": geo.long}))),
        }),
        Media::Venue(venue) => Some(MediaDetails {
            kind: "venue",
            caption: "",
            is_external_document: false,
            extra_field: Some((
                "venue",
                json!({
                    "lat": venue.lat,
                    "long": venue.long,
                    "title": venue.title,
                    "address": venue.address,
                    "provider": venue.provider,
                    "venue_id": venue.venue_id,
                }),
            )),
        }),
        Media::Contact(contact) => Some(MediaDetails {
            kind: "contact",
            caption: "",
            is_external_document: false,
            extra_field: Some((
                "contact",
                json!({
                    "phone_number": contact.phone_number,
                    "first_name": contact.first_name,
                    "last_name": contact.last_name,
                    "user_id": contact.user_id,
                }),
            )),
        }),
        Media::WebPage(page) => Some(MediaDetails {
            kind: "web_page",
            caption: "",
            is_external_document: false,
            extra_field: Some(("web_page", json!({"url": page.url}))),
        }),
    }
}

pub(in crate::secret) fn document_kind(attributes: &[DocumentAttribute]) -> &'static str {
    use DocumentAttribute as Attribute;
    if attributes.iter().any(|attribute| {
        matches!(
            attribute,
            Attribute::Sticker(_)
                | Attribute::StickerMasked(_)
                | Attribute::StickerLegacyfb0a5727
                | Attribute::CustomEmoji(_)
        )
    }) {
        return "sticker";
    }
    if attributes
        .iter()
        .any(|attribute| matches!(attribute, Attribute::Animated))
    {
        return "animation";
    }
    if let Some(kind) = attributes.iter().find_map(|attribute| match attribute {
        Attribute::Video(video) => Some(if video.round_message {
            "video_note"
        } else {
            "video"
        }),
        Attribute::VideoModern(video) => Some(if video.round_message {
            "video_note"
        } else {
            "video"
        }),
        Attribute::VideoLegacy5910cccb(_) => Some("video"),
        _ => None,
    }) {
        return kind;
    }
    if let Some(kind) = attributes.iter().find_map(|attribute| match attribute {
        Attribute::Audio(audio) => Some(if audio.voice { "voice_note" } else { "audio" }),
        Attribute::AudioLegacy51448e5(_) | Attribute::AudioLegacyded218e0(_) => Some("audio"),
        _ => None,
    }) {
        return kind;
    }
    if attributes
        .iter()
        .any(|attribute| matches!(attribute, Attribute::ImageSize(_)))
    {
        return "photo";
    }
    "document"
}

pub(super) fn attr_filename(attributes: &[DocumentAttribute]) -> Option<&str> {
    attributes.iter().find_map(|attr| match attr {
        DocumentAttribute::Filename(name) => Some(name.file_name.as_str()),
        _ => None,
    })
}

pub(super) fn attr_sticker_alt(attributes: &[DocumentAttribute]) -> Option<&str> {
    attributes.iter().find_map(|attr| match attr {
        DocumentAttribute::Sticker(sticker) if !sticker.alt.is_empty() => {
            Some(sticker.alt.as_str())
        }
        DocumentAttribute::StickerMasked(sticker) if !sticker.alt.is_empty() => {
            Some(sticker.alt.as_str())
        }
        DocumentAttribute::CustomEmoji(emoji) if !emoji.alt.is_empty() => Some(emoji.alt.as_str()),
        _ => None,
    })
}

pub(crate) fn serialize_entities(entities: &[MessageEntity]) -> Vec<Value> {
    let mut out = Vec::with_capacity(entities.len());
    for entity in entities {
        out.push(match entity {
            MessageEntity::Unknown(e) => {
                json!({"type": "unknown", "offset": e.offset, "length": e.length})
            }
            MessageEntity::Mention(e) => {
                json!({"type": "mention", "offset": e.offset, "length": e.length})
            }
            MessageEntity::Hashtag(e) => {
                json!({"type": "hashtag", "offset": e.offset, "length": e.length})
            }
            MessageEntity::BotCommand(e) => {
                json!({"type": "bot_command", "offset": e.offset, "length": e.length})
            }
            MessageEntity::Url(e) => {
                json!({"type": "url", "offset": e.offset, "length": e.length})
            }
            MessageEntity::Email(e) => {
                json!({"type": "email", "offset": e.offset, "length": e.length})
            }
            MessageEntity::Bold(e) => {
                json!({"type": "bold", "offset": e.offset, "length": e.length})
            }
            MessageEntity::Italic(e) => {
                json!({"type": "italic", "offset": e.offset, "length": e.length})
            }
            MessageEntity::Code(e) => {
                json!({"type": "code", "offset": e.offset, "length": e.length})
            }
            MessageEntity::Pre(e) => json!({
                "type": "pre",
                "offset": e.offset,
                "length": e.length,
                "language": e.language,
            }),
            MessageEntity::TextUrl(e) => json!({
                "type": "text_url",
                "offset": e.offset,
                "length": e.length,
                "url": e.url,
            }),
            MessageEntity::Underline(e) => {
                json!({"type": "underline", "offset": e.offset, "length": e.length})
            }
            MessageEntity::Strike(e) => {
                json!({"type": "strike", "offset": e.offset, "length": e.length})
            }
            MessageEntity::Blockquote(e) => {
                json!({"type": "blockquote", "offset": e.offset, "length": e.length})
            }
            MessageEntity::BlockquoteCollapsible(e) => json!({
                "type": "blockquote",
                "offset": e.offset,
                "length": e.length,
                "collapsed": e.collapsed,
            }),
            MessageEntity::Spoiler(e) => {
                json!({"type": "spoiler", "offset": e.offset, "length": e.length})
            }
            MessageEntity::CustomEmoji(e) => {
                let id = e.document_id.to_string();
                json!({
                    "type": "custom_emoji",
                    "offset": e.offset,
                    "length": e.length,
                    "document_id": id,
                    "custom_emoji_id": id,
                })
            }
            MessageEntity::MentionName(e) => json!({
                "type": "mention_name",
                "offset": e.offset,
                "length": e.length,
                "user_id": e.user_id,
            }),
            MessageEntity::MentionName64(e) => json!({
                "type": "mention_name",
                "offset": e.offset,
                "length": e.length,
                "user_id": e.user_id,
            }),
            MessageEntity::Phone(e) => {
                json!({"type": "phone", "offset": e.offset, "length": e.length})
            }
            MessageEntity::Cashtag(e) => {
                json!({"type": "cashtag", "offset": e.offset, "length": e.length})
            }
            MessageEntity::BankCard(e) => {
                json!({"type": "bank_card", "offset": e.offset, "length": e.length})
            }
            MessageEntity::FormattedDate(e) => json!({
                "type": "formatted_date",
                "offset": e.offset,
                "length": e.length,
                "date": e.date,
                "relative": e.relative,
                "short_time": e.short_time,
                "long_time": e.long_time,
                "short_date": e.short_date,
                "long_date": e.long_date,
                "day_of_week": e.day_of_week,
            }),
        });
    }
    out
}

fn safe_extension(candidate: &str) -> Option<String> {
    let ext = candidate
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    if ext.is_empty()
        || ext.len() > 8
        || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
        || ext.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    if matches!(
        ext.as_str(),
        "exe"
            | "bat"
            | "cmd"
            | "ps1"
            | "psm1"
            | "sh"
            | "js"
            | "mjs"
            | "cjs"
            | "vbs"
            | "msi"
            | "dll"
            | "scr"
            | "com"
            | "hta"
            | "json"
    ) {
        return None;
    }
    Some(ext)
}

fn ext_from_mime(mime: &str) -> Option<&'static str> {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    Some(match base.as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/heic" => "heic",
        "image/heif" => "heif",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "audio/ogg" | "audio/opus" => "ogg",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "m4a",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/flac" => "flac",
        "application/pdf" => "pdf",
        "application/x-tgsticker" => "tgs",
        "text/plain" => "txt",
        "application/zip" => "zip",
        _ => return None,
    })
}

fn ext_from_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        Some("mp4")
    } else if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        Some("webm")
    } else if bytes.starts_with(b"OggS") {
        Some("ogg")
    } else if bytes.starts_with(b"fLaC") {
        Some("flac")
    } else if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)
    {
        Some("mp3")
    } else if bytes.starts_with(b"%PDF-") {
        Some("pdf")
    } else if bytes.starts_with(b"PK\x03\x04") {
        Some("zip")
    } else if bytes.starts_with(&[0x1F, 0x8B]) {
        Some("tgs")
    } else {
        None
    }
}

pub(crate) fn media_extension(
    media: Option<&DecryptedMessageMedia>,
    bytes: Option<&[u8]>,
) -> String {
    use DecryptedMessageMedia as Media;
    if let Some(media) = media {
        let filename = match media {
            Media::Document(d) => attr_filename(&d.attributes),
            Media::DocumentLegacy7afe8ae2(d) => attr_filename(&d.attributes),
            Media::ExternalDocument(d) => attr_filename(&d.attributes),
            Media::DocumentLegacyb095434b(d) => Some(d.file_name.as_str()),
            _ => None,
        };
        if let Some(ext) = filename
            .and_then(|name| Path::new(name).extension()?.to_str())
            .and_then(safe_extension)
        {
            return ext;
        }
        let mime = match media {
            Media::Video(v) => Some(v.mime_type.as_str()),
            Media::VideoLegacy524a415d(v) => Some(v.mime_type.as_str()),
            Media::Audio(a) => Some(a.mime_type.as_str()),
            Media::Document(d) => Some(d.mime_type.as_str()),
            Media::DocumentLegacy7afe8ae2(d) => Some(d.mime_type.as_str()),
            Media::DocumentLegacyb095434b(d) => Some(d.mime_type.as_str()),
            Media::ExternalDocument(d) => Some(d.mime_type.as_str()),
            _ => None,
        };
        if let Some(ext) = mime.and_then(ext_from_mime) {
            return ext.to_owned();
        }
        match media {
            Media::Photo(_) | Media::PhotoLegacy32798a8c(_) => return "jpg".to_owned(),
            Media::Video(_) | Media::VideoLegacy524a415d(_) | Media::VideoLegacy4cee6ef3(_) => {
                return "mp4".to_owned();
            }
            Media::Audio(_) | Media::AudioLegacy6080758f(_) => return "ogg".to_owned(),
            _ => {}
        }
    }
    if let Some(ext) = bytes.and_then(ext_from_magic) {
        return ext.to_owned();
    }
    "bin".to_owned()
}

pub(crate) fn media_filename(
    chat_id: i32,
    message_id: i64,
    media: Option<&DecryptedMessageMedia>,
    bytes: Option<&[u8]>,
) -> String {
    if let Some(original) = media.and_then(super::meta::media_original_filename) {
        return original;
    }
    let kind_prefix = match media.and_then(media_details).map(|d| d.kind) {
        Some("photo") => "photo",
        Some("video") => "video",
        Some("video_note") => "video-note",
        Some("voice_note") => "voice-note",
        Some("audio") => "audio",
        Some("animation") => "animation",
        Some("sticker") => "sticker",
        _ => "secret",
    };
    let id_tag = if message_id < 0 {
        format!("n{}", message_id.unsigned_abs())
    } else {
        message_id.to_string()
    };
    format!(
        "{kind_prefix}-{chat_id}-{id_tag}.{}",
        media_extension(media, bytes)
    )
}

pub(super) fn parse_saved_media_id(prefix: &str, filename: &str) -> Option<i64> {
    let rest = filename.strip_prefix(prefix)?;
    let (id_part, ext) = rest.rsplit_once('.')?;
    if ext.eq_ignore_ascii_case("json")
        || ext.is_empty()
        || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    if let Some(digits) = id_part.strip_prefix('n') {
        return digits.parse::<u64>().ok().and_then(|abs| {
            i64::try_from(abs)
                .ok()
                .map(|n| -n)
                .or_else(|| (abs == (i64::MAX as u64) + 1).then_some(i64::MIN))
        });
    }
    id_part.parse::<i64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use numera_grammers_secret_chat::types::{
        DecryptedMessageMediaContact, DecryptedMessageMediaExternalDocument,
        DecryptedMessageMediaGeoPoint, DecryptedMessageMediaVenue, DecryptedMessageMediaWebPage,
        DocumentAttributeAnimated, DocumentAttributeFilename, DocumentAttributeSticker,
        MessageEntityCustomEmoji, PhotoSizeEmpty,
    };

    #[test]
    fn maps_external_and_non_encrypted_media_without_empty_fallback() {
        let ext_gif =
            DecryptedMessageMedia::ExternalDocument(DecryptedMessageMediaExternalDocument {
                id: 987_654_321_012_345_678,
                access_hash: 11,
                date: 1_700_000_000,
                mime_type: "video/mp4".into(),
                size: 1234,
                thumb: PhotoSizeEmpty { r#type: "s".into() }.into(),
                dc_id: 2,
                attributes: vec![DocumentAttributeAnimated {}.into()],
            });
        let gif = media_details(&ext_gif).unwrap();
        assert_eq!(gif.kind, "animation");
        assert!(gif.is_external_document);
        let (_, meta) = gif.extra_field.unwrap();
        assert_eq!(meta["id"], "987654321012345678");
        assert_eq!(meta["storage"], "cloud_external");
        assert_eq!(meta["access_hash"], "11");

        let geo = media_details(&DecryptedMessageMedia::GeoPoint(
            DecryptedMessageMediaGeoPoint {
                lat: 35.6892,
                long: 51.3890,
            },
        ))
        .unwrap();
        assert_eq!(geo.kind, "geo_point");
        assert!(!geo.is_external_document);

        let venue_media = DecryptedMessageMedia::Venue(DecryptedMessageMediaVenue {
            lat: 35.0,
            long: 51.0,
            title: "Cafe".into(),
            address: "Main St".into(),
            provider: "foursquare".into(),
            venue_id: "v1".into(),
        });
        let venue = media_details(&venue_media).unwrap();
        assert_eq!(venue.kind, "venue");

        let contact_media = DecryptedMessageMedia::Contact(DecryptedMessageMediaContact {
            phone_number: "+1000000".into(),
            first_name: "Ada".into(),
            last_name: "Lovelace".into(),
            user_id: 42,
        });
        let contact = media_details(&contact_media).unwrap();
        assert_eq!(contact.kind, "contact");

        let page_media = DecryptedMessageMedia::WebPage(DecryptedMessageMediaWebPage {
            url: "https://example.org".into(),
        });
        let page = media_details(&page_media).unwrap();
        assert_eq!(page.kind, "web_page");
    }

    #[test]
    fn serializes_custom_emoji_with_decimal_string_id() {
        let out = serialize_entities(&[MessageEntityCustomEmoji {
            offset: 2,
            length: 2,
            document_id: 5_368_324_170_671_202_286,
        }
        .into()]);
        assert_eq!(out[0]["type"], "custom_emoji");
        assert_eq!(out[0]["document_id"], "5368324170671202286");
        assert_eq!(out[0]["custom_emoji_id"], "5368324170671202286");
    }

    #[test]
    fn derives_real_extensions_and_parses_saved_media_ids() {
        let ext_sticker =
            DecryptedMessageMedia::ExternalDocument(DecryptedMessageMediaExternalDocument {
                id: 1,
                access_hash: 2,
                date: 3,
                mime_type: "image/webp".into(),
                size: 4,
                thumb: PhotoSizeEmpty { r#type: "s".into() }.into(),
                dc_id: 2,
                attributes: vec![
                    DocumentAttributeSticker {
                        alt: "👍".into(),
                        stickerset: numera_grammers_secret_chat::types::InputStickerSetEmpty {}
                            .into(),
                    }
                    .into(),
                    DocumentAttributeFilename {
                        file_name: "sticker.WEBP".into(),
                    }
                    .into(),
                ],
            });
        assert_eq!(media_extension(Some(&ext_sticker), None), "webp");
        assert_eq!(
            media_extension(None, Some(&[0xFF, 0xD8, 0xFF, 0xE0])),
            "jpg"
        );
        assert_eq!(
            media_extension(None, Some(b"\x00\x00\x00\x18ftypmp42")),
            "mp4"
        );
        assert_eq!(media_extension(None, Some(b"OggS\x00")), "ogg");
        assert_eq!(media_extension(None, Some(b"unknown")), "bin");
        let prefix = ["secret", "-7-"].concat();
        let sample_id = -837_796_895_516_704_230_i64;
        let sample_jpg = format!("{prefix}{sample_id}.jpg");
        let sample_clean = format!("{prefix}n{}.jpg", sample_id.unsigned_abs());
        let sample_bin = format!("{prefix}42.bin");
        let sample_json = format!("{prefix}42.json");
        assert_eq!(
            media_filename(7, sample_id, None, Some(&[0xFF, 0xD8, 0xFF])),
            sample_clean
        );
        assert_eq!(
            parse_saved_media_id(&prefix, &sample_clean),
            Some(sample_id)
        );
        assert_eq!(parse_saved_media_id(&prefix, &sample_jpg), Some(sample_id));
        assert_eq!(parse_saved_media_id(&prefix, &sample_bin), Some(42));
        assert_eq!(parse_saved_media_id(&prefix, &sample_json), None);
    }

    #[test]
    fn maps_layer151_attributes_entities_and_protocol_pause_reason() {
        use numera_grammers_secret_chat::custody::PauseReason;
        use numera_grammers_secret_chat::types::{
            DocumentAttributeCustomEmoji, DocumentAttributeStickerMasked,
            DocumentAttributeVideoModern, InputStickerSetEmpty, MessageEntityBankCard,
            MessageEntityBlockquoteCollapsible, MessageEntityCashtag, MessageEntityFormattedDate,
            MessageEntityMentionName, MessageEntityMentionName64, MessageEntityPhone,
        };
        let masked: DocumentAttribute = DocumentAttributeStickerMasked {
            mask: false,
            alt: "🎭".into(),
            stickerset: InputStickerSetEmpty {}.into(),
            mask_coords: None,
        }
        .into();
        let emoji: DocumentAttribute = DocumentAttributeCustomEmoji {
            free: true,
            text_color: false,
            alt: "✨".into(),
            stickerset: InputStickerSetEmpty {}.into(),
        }
        .into();
        let video_note: DocumentAttribute = DocumentAttributeVideoModern {
            round_message: true,
            supports_streaming: true,
            nosound: false,
            duration: 3.5,
            w: 240,
            h: 240,
            preload_prefix_size: None,
            video_start_ts: None,
            video_codec: Some("h264".into()),
        }
        .into();
        let video: DocumentAttribute = DocumentAttributeVideoModern {
            round_message: false,
            supports_streaming: true,
            nosound: false,
            duration: 5.0,
            w: 640,
            h: 360,
            preload_prefix_size: None,
            video_start_ts: None,
            video_codec: None,
        }
        .into();
        assert_eq!(document_kind(std::slice::from_ref(&masked)), "sticker");
        assert_eq!(attr_sticker_alt(&[masked]), Some("🎭"));
        assert_eq!(document_kind(std::slice::from_ref(&emoji)), "sticker");
        assert_eq!(attr_sticker_alt(&[emoji]), Some("✨"));
        assert_eq!(document_kind(&[video_note]), "video_note");
        assert_eq!(document_kind(&[video]), "video");
        let entities = serialize_entities(&[
            MessageEntityMentionName {
                offset: 0,
                length: 3,
                user_id: 77,
            }
            .into(),
            MessageEntityMentionName64 {
                offset: 4,
                length: 3,
                user_id: 5_000_000_000,
            }
            .into(),
            MessageEntityPhone {
                offset: 8,
                length: 6,
            }
            .into(),
            MessageEntityCashtag {
                offset: 15,
                length: 4,
            }
            .into(),
            MessageEntityBankCard {
                offset: 20,
                length: 4,
            }
            .into(),
            MessageEntityBlockquoteCollapsible {
                collapsed: true,
                offset: 25,
                length: 5,
            }
            .into(),
            MessageEntityFormattedDate {
                relative: true,
                short_time: false,
                long_time: false,
                short_date: true,
                long_date: false,
                day_of_week: false,
                offset: 31,
                length: 4,
                date: 1_700_000_000,
            }
            .into(),
        ]);
        assert_eq!(entities.len(), 7);
        assert_eq!(entities[0]["type"], "mention_name");
        assert_eq!(entities[0]["user_id"], 77);
        assert_eq!(entities[1]["user_id"], 5_000_000_000_i64);
        assert_eq!(entities[2]["type"], "phone");
        assert_eq!(entities[3]["type"], "cashtag");
        assert_eq!(entities[4]["type"], "bank_card");
        assert_eq!(entities[5]["type"], "blockquote");
        assert_eq!(entities[5]["collapsed"], true);
        assert_eq!(entities[6]["type"], "formatted_date");
        assert_eq!(entities[6]["date"], 1_700_000_000);
        assert_eq!(entities[6]["relative"], true);
        assert_eq!(entities[6]["short_date"], true);
        assert_eq!(format!("{:?}", PauseReason::Protocol), "Protocol");
    }

    #[test]
    fn clean_fallback_filenames_avoid_double_dash_and_map_contact_metadata() {
        use numera_grammers_secret_chat::types::{
            DecryptedMessageMediaContact, DecryptedMessageMediaPhoto,
        };
        let photo = DecryptedMessageMedia::Photo(DecryptedMessageMediaPhoto {
            thumb: Vec::new(),
            thumb_w: 0,
            thumb_h: 0,
            w: 10,
            h: 10,
            size: 5,
            key: Vec::new(),
            iv: Vec::new(),
            caption: String::new(),
        });
        let name = media_filename(1807265573, -987654321, Some(&photo), None);
        assert_eq!(name, "photo-1807265573-n987654321.jpg");
        assert!(!name.contains("--"));

        let contact = DecryptedMessageMedia::Contact(DecryptedMessageMediaContact {
            phone_number: "+15550100".into(),
            first_name: "Ada".into(),
            last_name: "Lovelace".into(),
            user_id: 42,
        });
        let details = media_details(&contact).unwrap();
        assert_eq!(details.kind, "contact");
        let (_, payload) = details.extra_field.unwrap();
        assert_eq!(payload["phone_number"], "+15550100");
        assert_eq!(payload["first_name"], "Ada");
    }
}
