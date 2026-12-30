use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use grammers_tl_types::{Deserializable, Serializable};
use numera_grammers_secret_chat::{
    enums::{DecryptedMessageMedia, DocumentAttribute, InputStickerSet, PhotoSize},
    manager::MessageReceived,
    media::MediaReference,
    types,
};
use serde_json::{Value, json};

#[derive(Clone)]
pub(crate) enum StoredSecretMedia {
    Encrypted(MediaReference),
    ExternalDocument(types::DecryptedMessageMediaExternalDocument),
}

impl StoredSecretMedia {
    pub(crate) fn from_received(message: &MessageReceived) -> Option<Self> {
        if let Some(reference) = &message.media_reference {
            return Some(Self::Encrypted(reference.clone()));
        }
        if let Some(DecryptedMessageMedia::ExternalDocument(ext)) = &message.media {
            return Some(Self::ExternalDocument(ext.clone()));
        }
        None
    }

    pub(crate) fn from_decrypted_media(
        media: Option<&DecryptedMessageMedia>,
        reference: Option<MediaReference>,
    ) -> Option<Self> {
        if let Some(reference) = reference {
            return Some(Self::Encrypted(reference));
        }
        if let Some(DecryptedMessageMedia::ExternalDocument(ext)) = media {
            return Some(Self::ExternalDocument(ext.clone()));
        }
        None
    }

    pub(crate) fn kind_label(&self) -> Option<&'static str> {
        match self {
            Self::Encrypted(reference) => {
                let media = DecryptedMessageMedia::from_bytes(reference.media_bytes()).ok()?;
                super::format::media_details(&media).map(|details| details.kind)
            }
            Self::ExternalDocument(ext) => Some(super::format::document_kind(&ext.attributes)),
        }
    }
}

pub(in crate::secret) fn external_document_metadata(
    ext: &types::DecryptedMessageMediaExternalDocument,
) -> Value {
    let mut meta = json!({
        "id": ext.id.to_string(),
        "access_hash": ext.access_hash.to_string(),
        "dc_id": ext.dc_id,
        "mime_type": ext.mime_type,
        "size": ext.size,
        "date": ext.date,
        "storage": "cloud_external",
    });
    if let Some((w, h)) = attr_dimensions(&ext.attributes) {
        meta["w"] = json!(w);
        meta["h"] = json!(h);
    }
    if let Some(file_name) = super::format::attr_filename(&ext.attributes) {
        meta["file_name"] = json!(file_name);
    }
    if let Some(alt) = super::format::attr_sticker_alt(&ext.attributes) {
        meta["sticker_alt"] = json!(alt);
    }
    let attrs = serialize_attributes(&ext.attributes);
    if !attrs.is_empty() {
        meta["attributes"] = Value::Array(attrs);
    }
    meta
}

fn attr_dimensions(attributes: &[DocumentAttribute]) -> Option<(i32, i32)> {
    attributes.iter().find_map(|attr| match attr {
        DocumentAttribute::ImageSize(size) => Some((size.w, size.h)),
        DocumentAttribute::Video(video) => Some((video.w, video.h)),
        DocumentAttribute::VideoModern(video) => Some((video.w, video.h)),
        DocumentAttribute::VideoLegacy5910cccb(video) => Some((video.w, video.h)),
        _ => None,
    })
}

fn serialize_stickerset(set: &InputStickerSet) -> Value {
    match set {
        InputStickerSet::Empty => json!({"type": "empty"}),
        InputStickerSet::Id(s) => json!({
            "type": "id",
            "id": s.id.to_string(),
            "access_hash": s.access_hash.to_string(),
        }),
        InputStickerSet::ShortName(s) => json!({
            "type": "short_name",
            "short_name": s.short_name,
        }),
        InputStickerSet::Dice(s) => json!({"type": "dice", "emoticon": s.emoticon}),
        InputStickerSet::AnimatedEmoji => json!({"type": "animated_emoji"}),
        InputStickerSet::AnimatedEmojiAnimations => json!({"type": "animated_emoji_animations"}),
        InputStickerSet::PremiumGifts => json!({"type": "premium_gifts"}),
        InputStickerSet::EmojiGenericAnimations => json!({"type": "emoji_generic_animations"}),
        InputStickerSet::EmojiDefaultStatuses => json!({"type": "emoji_default_statuses"}),
        InputStickerSet::EmojiDefaultTopicIcons => json!({"type": "emoji_default_topic_icons"}),
        InputStickerSet::EmojiChannelDefaultStatuses => {
            json!({"type": "emoji_channel_default_statuses"})
        }
        InputStickerSet::TonGifts => json!({"type": "ton_gifts"}),
    }
}

fn serialize_attributes(attributes: &[DocumentAttribute]) -> Vec<Value> {
    attributes
        .iter()
        .map(|attr| match attr {
            DocumentAttribute::ImageSize(s) => {
                json!({"type": "image_size", "w": s.w, "h": s.h})
            }
            DocumentAttribute::Animated => json!({"type": "animated"}),
            DocumentAttribute::Filename(f) => {
                json!({"type": "filename", "file_name": f.file_name})
            }
            DocumentAttribute::Sticker(s) => json!({
                "type": "sticker",
                "alt": s.alt,
                "stickerset": serialize_stickerset(&s.stickerset),
            }),
            DocumentAttribute::StickerMasked(s) => json!({
                "type": "sticker_masked",
                "mask": s.mask,
                "alt": s.alt,
                "stickerset": serialize_stickerset(&s.stickerset),
            }),
            DocumentAttribute::StickerLegacyfb0a5727 => json!({"type": "sticker"}),
            DocumentAttribute::CustomEmoji(e) => json!({
                "type": "custom_emoji",
                "free": e.free,
                "text_color": e.text_color,
                "alt": e.alt,
                "stickerset": serialize_stickerset(&e.stickerset),
            }),
            DocumentAttribute::Video(v) => json!({
                "type": "video",
                "round_message": v.round_message,
                "duration": v.duration,
                "w": v.w,
                "h": v.h,
            }),
            DocumentAttribute::VideoModern(v) => json!({
                "type": "video",
                "round_message": v.round_message,
                "supports_streaming": v.supports_streaming,
                "nosound": v.nosound,
                "duration": v.duration,
                "w": v.w,
                "h": v.h,
            }),
            DocumentAttribute::VideoLegacy5910cccb(v) => json!({
                "type": "video",
                "duration": v.duration,
                "w": v.w,
                "h": v.h,
            }),
            DocumentAttribute::Audio(a) => json!({
                "type": "audio",
                "voice": a.voice,
                "duration": a.duration,
                "title": a.title,
                "performer": a.performer,
            }),
            DocumentAttribute::AudioLegacy51448e5(a) => {
                json!({"type": "audio", "duration": a.duration})
            }
            DocumentAttribute::AudioLegacyded218e0(a) => json!({
                "type": "audio",
                "duration": a.duration,
                "title": a.title,
                "performer": a.performer,
            }),
            DocumentAttribute::HasStickers => json!({"type": "has_stickers"}),
        })
        .collect()
}

pub(crate) fn encode_external_document(
    doc: &types::DecryptedMessageMediaExternalDocument,
) -> String {
    STANDARD.encode(DecryptedMessageMedia::ExternalDocument(doc.clone()).to_bytes())
}

pub(crate) fn decode_external_document(
    encoded: &str,
) -> Result<types::DecryptedMessageMediaExternalDocument> {
    let raw = STANDARD
        .decode(encoded)
        .context("Invalid saved external document encoding")?;
    match DecryptedMessageMedia::from_bytes(&raw)
        .map_err(|_| anyhow::anyhow!("Saved external document payload is invalid"))?
    {
        DecryptedMessageMedia::ExternalDocument(ext) => Ok(ext),
        _ => anyhow::bail!("Saved media payload is not an external document"),
    }
}

pub(crate) fn external_document_filename(
    chat_id: i32,
    id: i64,
    doc: &types::DecryptedMessageMediaExternalDocument,
) -> String {
    let suffix = doc.id.to_string();
    if let Some(name) = super::format::attr_filename(&doc.attributes)
        .and_then(super::meta::sanitize_incoming_filename)
    {
        return super::meta::disambiguate_filename(&name, &suffix);
    }
    let ext = match doc.mime_type.as_str() {
        "image/webp" => "webp",
        "application/x-tgsticker" => "tgs",
        "video/webm" => "webm",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "audio/ogg" | "audio/opus" => "ogg",
        "audio/mpeg" => "mp3",
        _ => "bin",
    };
    format!("ext-{}-{chat_id}-{id}.{ext}", doc.id)
}

fn parse_i64(value: &Value, field: &str) -> Result<i64> {
    match value.get(field).filter(|v| !v.is_null()) {
        Some(v) => v
            .as_i64()
            .or_else(|| v.as_str()?.trim().parse::<i64>().ok())
            .with_context(|| format!("{field} must be a 64-bit integer or decimal string")),
        None => anyhow::bail!("{field} is required for an external document"),
    }
}

fn parse_i32(value: &Value, field: &str, default: Option<i32>) -> Result<i32> {
    match value.get(field).filter(|v| !v.is_null()) {
        Some(v) => i32::try_from(
            v.as_i64()
                .or_else(|| v.as_str()?.trim().parse::<i64>().ok())
                .with_context(|| format!("{field} must be a 32-bit integer"))?,
        )
        .with_context(|| format!("{field} is outside the 32-bit range")),
        None => default.with_context(|| format!("{field} is required for an external document")),
    }
}

fn parse_stickerset(value: &Value) -> Result<InputStickerSet> {
    let Some(obj) = value.as_object() else {
        return Ok(InputStickerSet::Empty);
    };
    match obj.get("type").and_then(Value::as_str).unwrap_or("empty") {
        "empty" => Ok(InputStickerSet::Empty),
        "short_name" => Ok(types::InputStickerSetShortName {
            short_name: obj
                .get("short_name")
                .and_then(Value::as_str)
                .context("stickerset.short_name is required")?
                .to_owned(),
        }
        .into()),
        "id" => Ok(types::InputStickerSetId {
            id: parse_i64(value, "id")?,
            access_hash: parse_i64(value, "access_hash")?,
        }
        .into()),
        _ => Ok(InputStickerSet::Empty),
    }
}

fn parse_attributes(value: &Value) -> Result<Vec<DocumentAttribute>> {
    let mut attributes = Vec::new();
    if let Some(list) = value.get("attributes").and_then(Value::as_array) {
        for item in list {
            let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
            match kind {
                "image_size" => attributes.push(
                    types::DocumentAttributeImageSize {
                        w: parse_i32(item, "w", Some(0))?,
                        h: parse_i32(item, "h", Some(0))?,
                    }
                    .into(),
                ),
                "animated" => attributes.push(DocumentAttribute::Animated),
                "filename" => {
                    if let Some(name) = item.get("file_name").and_then(Value::as_str) {
                        attributes.push(
                            types::DocumentAttributeFilename {
                                file_name: name.to_owned(),
                            }
                            .into(),
                        );
                    }
                }
                "sticker" => {
                    let alt = item
                        .get("alt")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let stickerset = item
                        .get("stickerset")
                        .map(parse_stickerset)
                        .transpose()?
                        .unwrap_or(InputStickerSet::Empty);
                    attributes.push(types::DocumentAttributeSticker { alt, stickerset }.into());
                }
                "custom_emoji" => {
                    let alt = item
                        .get("alt")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let stickerset = item
                        .get("stickerset")
                        .map(parse_stickerset)
                        .transpose()?
                        .unwrap_or(InputStickerSet::Empty);
                    attributes.push(
                        types::DocumentAttributeCustomEmoji {
                            free: item.get("free").and_then(Value::as_bool).unwrap_or(false),
                            text_color: item
                                .get("text_color")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            alt,
                            stickerset,
                        }
                        .into(),
                    );
                }
                "video" => attributes.push(
                    types::DocumentAttributeVideo {
                        round_message: item
                            .get("round_message")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        duration: parse_i32(item, "duration", Some(0))?,
                        w: parse_i32(item, "w", Some(0))?,
                        h: parse_i32(item, "h", Some(0))?,
                    }
                    .into(),
                ),
                "audio" => attributes.push(
                    types::DocumentAttributeAudio {
                        voice: item.get("voice").and_then(Value::as_bool).unwrap_or(false),
                        duration: parse_i32(item, "duration", Some(0))?,
                        title: item.get("title").and_then(Value::as_str).map(str::to_owned),
                        performer: item
                            .get("performer")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        waveform: None,
                    }
                    .into(),
                ),
                "has_stickers" => attributes.push(DocumentAttribute::HasStickers),
                _ => {}
            }
        }
        return Ok(attributes);
    }
    if value.get("w").is_some_and(|v| !v.is_null()) || value.get("h").is_some_and(|v| !v.is_null())
    {
        let w = parse_i32(value, "w", Some(0))?;
        let h = parse_i32(value, "h", Some(0))?;
        ensure!(
            w >= 0 && h >= 0,
            "External document dimensions must be non-negative"
        );
        attributes.push(types::DocumentAttributeImageSize { w, h }.into());
    }
    if value.get("animated").and_then(Value::as_bool) == Some(true) {
        attributes.push(DocumentAttribute::Animated);
    }
    if let Some(alt) = value
        .get("sticker_alt")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let stickerset = if let Some(short) = value
            .get("sticker_set_short_name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            types::InputStickerSetShortName {
                short_name: short.to_owned(),
            }
            .into()
        } else if value.get("sticker_set_id").is_some_and(|v| !v.is_null()) {
            types::InputStickerSetId {
                id: parse_i64(value, "sticker_set_id")?,
                access_hash: parse_i64(value, "sticker_set_access_hash")?,
            }
            .into()
        } else {
            InputStickerSet::Empty
        };
        attributes.push(
            types::DocumentAttributeSticker {
                alt: alt.to_owned(),
                stickerset,
            }
            .into(),
        );
    }
    if let Some(name) = value
        .get("file_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        attributes.push(
            types::DocumentAttributeFilename {
                file_name: name.to_owned(),
            }
            .into(),
        );
    }
    Ok(attributes)
}

pub(crate) fn parse_external_document_value(
    args: &Value,
) -> Result<types::DecryptedMessageMediaExternalDocument> {
    let source = args
        .get("external_document")
        .filter(|v| v.is_object())
        .unwrap_or(args);
    let id = parse_i64(source, "id")?;
    let access_hash = parse_i64(source, "access_hash")?;
    let date = parse_i32(source, "date", Some(0))?;
    let mime_type = source
        .get("mime_type")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .context("mime_type is required for an external document")?
        .to_owned();
    let size = parse_i32(source, "size", None)?;
    let dc_id = parse_i32(source, "dc_id", None)?;
    ensure!(id != 0, "External document id must be non-zero");
    ensure!(dc_id > 0, "External document dc_id must be positive");
    ensure!(size >= 0, "External document size must be non-negative");
    let attributes = parse_attributes(source)?;
    Ok(types::DecryptedMessageMediaExternalDocument {
        id,
        access_hash,
        date,
        mime_type,
        size,
        thumb: PhotoSize::Empty(types::PhotoSizeEmpty {
            r#type: String::new(),
        }),
        dc_id,
        attributes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::history::{SecretHistory, received_row, row_with_kind};
    use crate::secret::receipts::eligible;
    use std::collections::BTreeMap;

    fn sample_sticker() -> types::DecryptedMessageMediaExternalDocument {
        types::DecryptedMessageMediaExternalDocument {
            id: 1_234_567_890_123_456_789,
            access_hash: -987_654_321_098_765_432,
            date: 1_700_000_000,
            mime_type: "image/webp".into(),
            size: 12_345,
            thumb: PhotoSize::Empty(types::PhotoSizeEmpty {
                r#type: String::new(),
            }),
            dc_id: 2,
            attributes: vec![
                types::DocumentAttributeImageSize { w: 512, h: 512 }.into(),
                types::DocumentAttributeSticker {
                    alt: "🔥".into(),
                    stickerset: types::InputStickerSetShortName {
                        short_name: "TestPack".into(),
                    }
                    .into(),
                }
                .into(),
            ],
        }
    }

    #[test]
    fn external_document_metadata_history_retention_and_roundtrip() {
        let ext = sample_sticker();
        let meta = external_document_metadata(&ext);
        assert_eq!(meta["id"], "1234567890123456789");
        assert_eq!(meta["access_hash"], "-987654321098765432");
        assert_eq!(meta["w"], 512);
        assert_eq!(meta["h"], 512);
        assert_eq!(meta["sticker_alt"], "🔥");
        assert_eq!(meta["storage"], "cloud_external");
        assert!(meta["attributes"].as_array().unwrap().len() == 2);

        let parsed = parse_external_document_value(&json!({"external_document": meta})).unwrap();
        assert_eq!(parsed.id, ext.id);
        assert_eq!(parsed.access_hash, ext.access_hash);
        assert_eq!(parsed.dc_id, 2);
        assert_eq!(parsed.size, 12_345);
        assert!(parse_external_document_value(&json!({"id": 1, "access_hash": 2, "mime_type": "image/webp", "size": 10, "dc_id": 0})).is_err());

        let encoded = encode_external_document(&ext);
        let decoded = decode_external_document(&encoded).unwrap();
        assert_eq!(decoded.id, ext.id);
        assert_eq!(decoded.access_hash, ext.access_hash);
        assert_eq!(
            external_document_filename(42, 99, &ext),
            format!("ext-{}-42-99.webp", ext.id)
        );
        // Two stickers sharing the same filename attribute must never collide.
        let mut s1 = ext.clone();
        s1.id = 111_222_333;
        s1.mime_type = "video/webm".into();
        s1.attributes.push(
            types::DocumentAttributeFilename {
                file_name: "sticker.webm".into(),
            }
            .into(),
        );
        let mut s2 = s1.clone();
        s2.id = 444_555_666;
        let f1 = external_document_filename(42, 100, &s1);
        let f2 = external_document_filename(42, 101, &s2);
        assert_eq!(f1, "sticker-111222333.webm");
        assert_eq!(f2, "sticker-444555666.webm");
        assert_ne!(f1, f2);

        let media = DecryptedMessageMedia::ExternalDocument(ext.clone());
        let persistent_row = received_row(701, "", 0, Some(&media), false, None, None);
        assert_eq!(persistent_row["type"], "sticker");
        assert_eq!(persistent_row["can_be_saved"], true);
        assert_eq!(persistent_row["has_encrypted_file"], false);
        assert_eq!(persistent_row["can_download"], true);
        assert!(eligible(&persistent_row));

        let geo = DecryptedMessageMedia::GeoPoint(types::DecryptedMessageMediaGeoPoint {
            lat: 35.6892,
            long: 51.3890,
        });
        let geo_row = received_row(702, "", 0, Some(&geo), false, None, None);
        assert_eq!(geo_row["type"], "geo_point");
        assert_eq!(geo_row["can_be_saved"], true);
        assert_eq!(geo_row["can_download"], false);
        assert!(eligible(&geo_row));

        let timed_row = received_row(703, "", 30, Some(&media), false, None, None);
        assert_eq!(timed_row["can_be_saved"], false);
        assert!(!eligible(&timed_row));

        let temp = tempfile::tempdir().unwrap();
        let hist = SecretHistory::open(temp.path(), "ext_test", &BTreeMap::new()).unwrap();
        let stored = StoredSecretMedia::ExternalDocument(ext.clone());
        hist.append_stored(42, persistent_row, Some(&stored))
            .unwrap();
        hist.append_stored(42, geo_row, None).unwrap();
        hist.append_stored(42, timed_row, Some(&stored)).unwrap();

        let rows = hist.read(42, 10).unwrap();
        let ids: Vec<_> = rows
            .iter()
            .map(|r| r["message_id"].as_i64().unwrap())
            .collect();
        assert!(ids.contains(&701));
        assert!(ids.contains(&702));
        assert!(!ids.contains(&703));

        match hist.stored_media(42, 701, true).unwrap() {
            StoredSecretMedia::ExternalDocument(doc) => {
                assert_eq!(doc.access_hash, ext.access_hash);
            }
            StoredSecretMedia::Encrypted(_) => panic!("expected external document"),
        }
        assert!(hist.stored_media(42, 703, true).is_err());

        for kind in [
            "photo",
            "video",
            "animation",
            "audio",
            "voice_note",
            "video_note",
            "sticker",
            "document",
        ] {
            let outgoing = row_with_kind(800, true, "cap", 0, Some(kind));
            assert_eq!(outgoing["type"], kind);
            assert_eq!(outgoing["caption"], "cap");
        }
    }

    #[test]
    fn serializes_and_parses_all_external_document_attributes_and_stickersets() {
        let sets: Vec<InputStickerSet> = vec![
            InputStickerSet::Empty,
            types::InputStickerSetId {
                id: 11,
                access_hash: 22,
            }
            .into(),
            types::InputStickerSetShortName {
                short_name: "pack".into(),
            }
            .into(),
            types::InputStickerSetDice {
                emoticon: "🎲".into(),
            }
            .into(),
            InputStickerSet::AnimatedEmoji,
            InputStickerSet::AnimatedEmojiAnimations,
            InputStickerSet::PremiumGifts,
            InputStickerSet::EmojiGenericAnimations,
            InputStickerSet::EmojiDefaultStatuses,
            InputStickerSet::EmojiDefaultTopicIcons,
            InputStickerSet::EmojiChannelDefaultStatuses,
            InputStickerSet::TonGifts,
        ];
        let set_values: Vec<Value> = sets.iter().map(serialize_stickerset).collect();
        assert_eq!(set_values[1]["type"], "id");
        assert_eq!(set_values[3]["emoticon"], "🎲");
        assert_eq!(set_values[11]["type"], "ton_gifts");

        let attrs: Vec<DocumentAttribute> = vec![
            types::DocumentAttributeImageSize { w: 120, h: 80 }.into(),
            DocumentAttribute::Animated,
            types::DocumentAttributeFilename {
                file_name: "clip.mp4".into(),
            }
            .into(),
            types::DocumentAttributeSticker {
                alt: "😀".into(),
                stickerset: InputStickerSet::Empty,
            }
            .into(),
            types::DocumentAttributeStickerMasked {
                mask: true,
                alt: "🎭".into(),
                stickerset: InputStickerSet::Empty,
                mask_coords: None,
            }
            .into(),
            DocumentAttribute::StickerLegacyfb0a5727,
            types::DocumentAttributeCustomEmoji {
                free: true,
                text_color: true,
                alt: "⭐".into(),
                stickerset: InputStickerSet::Empty,
            }
            .into(),
            types::DocumentAttributeVideo {
                round_message: true,
                duration: 5,
                w: 240,
                h: 240,
            }
            .into(),
            types::DocumentAttributeVideoModern {
                round_message: false,
                supports_streaming: true,
                nosound: false,
                duration: 9.0,
                w: 640,
                h: 360,
                preload_prefix_size: None,
                video_start_ts: None,
                video_codec: None,
            }
            .into(),
            types::DocumentAttributeVideoLegacy5910cccb {
                duration: 4,
                w: 320,
                h: 180,
            }
            .into(),
            types::DocumentAttributeAudio {
                voice: false,
                duration: 12,
                title: Some("Song".into()),
                performer: Some("Band".into()),
                waveform: None,
            }
            .into(),
            types::DocumentAttributeAudioLegacy51448e5 { duration: 3 }.into(),
            types::DocumentAttributeAudioLegacyded218e0 {
                duration: 6,
                title: "T".into(),
                performer: "P".into(),
            }
            .into(),
            DocumentAttribute::HasStickers,
        ];
        assert_eq!(attr_dimensions(&attrs), Some((120, 80)));
        assert_eq!(attr_dimensions(&attrs[7..8]), Some((240, 240)));
        assert_eq!(attr_dimensions(&attrs[8..9]), Some((640, 360)));
        assert_eq!(attr_dimensions(&attrs[9..10]), Some((320, 180)));
        assert_eq!(attr_dimensions(&attrs[1..2]), None);
        let serialized = serialize_attributes(&attrs);
        assert_eq!(serialized.len(), attrs.len());

        let rich = parse_external_document_value(&json!({
            "id": "555",
            "access_hash": "-666",
            "date": 100,
            "mime_type": "video/mp4",
            "size": 2048,
            "dc_id": 2,
            "attributes": [
                {"type": "image_size", "w": 64, "h": 64},
                {"type": "animated"},
                {"type": "filename", "file_name": "anim.mp4"},
                {"type": "sticker", "alt": "🔥", "stickerset": {"type": "id", "id": "10", "access_hash": "20"}},
                {"type": "custom_emoji", "free": true, "text_color": false, "alt": "✨", "stickerset": {"type": "short_name", "short_name": "emo"}},
                {"type": "video", "round_message": false, "duration": 7, "w": 320, "h": 240},
                {"type": "audio", "voice": true, "duration": 2, "title": "v", "performer": "p"},
                {"type": "has_stickers"}
            ]
        }))
        .unwrap();
        assert_eq!(rich.attributes.len(), 8);
        let stored = StoredSecretMedia::from_decrypted_media(
            Some(&DecryptedMessageMedia::ExternalDocument(rich.clone())),
            None,
        )
        .unwrap();
        assert_eq!(stored.kind_label(), Some("sticker"));

        let flat = parse_external_document_value(&json!({
            "id": 777,
            "access_hash": 888,
            "mime_type": "application/x-tgsticker",
            "size": 512,
            "dc_id": 4,
            "w": 512,
            "h": 512,
            "animated": true,
            "sticker_alt": "🎉",
            "sticker_set_id": "1",
            "sticker_set_access_hash": "2",
            "file_name": "party.tgs"
        }))
        .unwrap();
        assert_eq!(flat.attributes.len(), 4);
        assert!(
            external_document_filename(1, 2, &flat).ends_with(".tgs"),
            "tgs extension preserved"
        );
        for (mime, ext) in [
            ("video/webm", "webm"),
            ("image/png", "png"),
            ("image/jpeg", "jpg"),
            ("image/gif", "gif"),
            ("video/mp4", "mp4"),
            ("audio/ogg", "ogg"),
            ("audio/mpeg", "mp3"),
            ("application/octet-stream", "bin"),
        ] {
            let mut doc = sample_sticker();
            doc.mime_type = mime.into();
            doc.attributes.clear();
            assert!(
                external_document_filename(3, 4, &doc).ends_with(&format!(".{ext}")),
                "{mime} -> {ext}"
            );
        }
        assert!(decode_external_document("!!!not-base64!!!").is_err());
        assert!(parse_stickerset(&json!({"type": "short_name"})).is_err());
        assert!(parse_stickerset(&json!({"type": "other"})).is_ok());
        assert!(parse_i64(&json!({}), "id").is_err());
        assert!(parse_i32(&json!({"x": 9_999_999_999_i64}), "x", None).is_err());
    }
}
