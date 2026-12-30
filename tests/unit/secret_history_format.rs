use super::*;
use numera_grammers_secret_chat::types::{
    DecryptedMessageMediaContact, DecryptedMessageMediaExternalDocument,
    DecryptedMessageMediaGeoPoint, DecryptedMessageMediaVenue, DecryptedMessageMediaWebPage,
    DocumentAttributeAnimated, DocumentAttributeFilename, DocumentAttributeSticker,
    MessageEntityCustomEmoji, PhotoSizeEmpty,
};

#[test]
fn maps_external_and_non_encrypted_media_without_empty_fallback() {
    let ext_gif = DecryptedMessageMedia::ExternalDocument(DecryptedMessageMediaExternalDocument {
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
                    stickerset: numera_grammers_secret_chat::types::InputStickerSetEmpty {}.into(),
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
        DocumentAttributeCustomEmoji, DocumentAttributeStickerMasked, DocumentAttributeVideoModern,
        InputStickerSetEmpty, MessageEntityBankCard, MessageEntityBlockquoteCollapsible,
        MessageEntityCashtag, MessageEntityFormattedDate, MessageEntityMentionName,
        MessageEntityMentionName64, MessageEntityPhone,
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

#[test]
fn maps_legacy_media_all_entities_extensions_and_filename_variants() {
    use numera_grammers_secret_chat::types::{
        DecryptedMessageMediaAudio, DecryptedMessageMediaAudioLegacy6080758f,
        DecryptedMessageMediaDocument, DecryptedMessageMediaDocumentLegacy7afe8ae2,
        DecryptedMessageMediaDocumentLegacyb095434b, DecryptedMessageMediaPhotoLegacy32798a8c,
        DecryptedMessageMediaVideo, DecryptedMessageMediaVideoLegacy4cee6ef3,
        DecryptedMessageMediaVideoLegacy524a415d, DocumentAttributeAudio,
        DocumentAttributeAudioLegacy51448e5, DocumentAttributeAudioLegacyded218e0,
        DocumentAttributeImageSize, DocumentAttributeVideo, DocumentAttributeVideoLegacy5910cccb,
        MessageEntityBlockquote, MessageEntityBold, MessageEntityBotCommand, MessageEntityCode,
        MessageEntityEmail, MessageEntityHashtag, MessageEntityItalic, MessageEntityMention,
        MessageEntityPre, MessageEntitySpoiler, MessageEntityStrike, MessageEntityTextUrl,
        MessageEntityUnderline, MessageEntityUnknown, MessageEntityUrl,
    };

    assert!(media_details(&DecryptedMessageMedia::Empty).is_none());
    let photo_leg =
        DecryptedMessageMedia::PhotoLegacy32798a8c(DecryptedMessageMediaPhotoLegacy32798a8c {
            thumb: vec![],
            thumb_w: 0,
            thumb_h: 0,
            w: 1,
            h: 1,
            size: 1,
            key: vec![],
            iv: vec![],
        });
    assert_eq!(media_details(&photo_leg).unwrap().kind, "photo");
    let video = DecryptedMessageMedia::Video(DecryptedMessageMediaVideo {
        thumb: vec![],
        thumb_w: 0,
        thumb_h: 0,
        duration: 1,
        mime_type: "video/webm".into(),
        w: 1,
        h: 1,
        size: 1,
        key: vec![],
        iv: vec![],
        caption: "clip".into(),
    });
    assert_eq!(media_details(&video).unwrap().caption, "clip");
    let video_leg1 =
        DecryptedMessageMedia::VideoLegacy524a415d(DecryptedMessageMediaVideoLegacy524a415d {
            thumb: vec![],
            thumb_w: 0,
            thumb_h: 0,
            duration: 1,
            mime_type: "video/mp4".into(),
            w: 1,
            h: 1,
            size: 1,
            key: vec![],
            iv: vec![],
        });
    assert_eq!(media_details(&video_leg1).unwrap().kind, "video");
    let video_leg2 =
        DecryptedMessageMedia::VideoLegacy4cee6ef3(DecryptedMessageMediaVideoLegacy4cee6ef3 {
            thumb: vec![],
            thumb_w: 0,
            thumb_h: 0,
            duration: 1,
            w: 1,
            h: 1,
            size: 1,
            key: vec![],
            iv: vec![],
        });
    assert_eq!(media_details(&video_leg2).unwrap().kind, "video");
    let audio = DecryptedMessageMedia::Audio(DecryptedMessageMediaAudio {
        duration: 2,
        mime_type: "audio/mpeg".into(),
        size: 1,
        key: vec![],
        iv: vec![],
    });
    assert_eq!(media_details(&audio).unwrap().kind, "audio");
    let audio_leg =
        DecryptedMessageMedia::AudioLegacy6080758f(DecryptedMessageMediaAudioLegacy6080758f {
            duration: 2,
            size: 1,
            key: vec![],
            iv: vec![],
        });
    assert_eq!(media_details(&audio_leg).unwrap().kind, "audio");
    let doc_voice = DecryptedMessageMedia::Document(DecryptedMessageMediaDocument {
        thumb: vec![],
        thumb_w: 0,
        thumb_h: 0,
        mime_type: "audio/ogg".into(),
        size: 1,
        key: vec![],
        iv: vec![],
        attributes: vec![
            DocumentAttributeAudio {
                voice: true,
                duration: 3,
                title: None,
                performer: None,
                waveform: None,
            }
            .into(),
        ],
        caption: "voice".into(),
    });
    assert_eq!(media_details(&doc_voice).unwrap().kind, "voice_note");
    let doc_leg1 = DecryptedMessageMedia::DocumentLegacy7afe8ae2(
        DecryptedMessageMediaDocumentLegacy7afe8ae2 {
            thumb: vec![],
            thumb_w: 0,
            thumb_h: 0,
            mime_type: "application/pdf".into(),
            size: 1,
            key: vec![],
            iv: vec![],
            attributes: vec![DocumentAttributeImageSize { w: 10, h: 10 }.into()],
            caption: "cap".into(),
        },
    );
    assert_eq!(media_details(&doc_leg1).unwrap().kind, "photo");
    let doc_leg2 = DecryptedMessageMedia::DocumentLegacyb095434b(
        DecryptedMessageMediaDocumentLegacyb095434b {
            thumb: vec![],
            thumb_w: 0,
            thumb_h: 0,
            file_name: "notes.txt".into(),
            mime_type: "text/plain".into(),
            size: 1,
            key: vec![],
            iv: vec![],
        },
    );
    assert_eq!(media_details(&doc_leg2).unwrap().kind, "document");
    assert_eq!(
        document_kind(&[DocumentAttribute::StickerLegacyfb0a5727]),
        "sticker"
    );
    assert_eq!(
        document_kind(&[DocumentAttributeVideo {
            round_message: true,
            duration: 1,
            w: 1,
            h: 1
        }
        .into()]),
        "video_note"
    );
    assert_eq!(
        document_kind(&[DocumentAttributeVideo {
            round_message: false,
            duration: 1,
            w: 1,
            h: 1
        }
        .into()]),
        "video"
    );
    assert_eq!(
        document_kind(&[DocumentAttributeVideoLegacy5910cccb {
            duration: 1,
            w: 1,
            h: 1
        }
        .into()]),
        "video"
    );
    assert_eq!(
        document_kind(&[DocumentAttributeAudioLegacy51448e5 { duration: 1 }.into()]),
        "audio"
    );
    assert_eq!(
        document_kind(&[DocumentAttributeAudioLegacyded218e0 {
            duration: 1,
            title: "t".into(),
            performer: "p".into()
        }
        .into()]),
        "audio"
    );
    assert_eq!(document_kind(&[]), "document");

    let all_entities = serialize_entities(&[
        MessageEntityUnknown {
            offset: 0,
            length: 1,
        }
        .into(),
        MessageEntityMention {
            offset: 1,
            length: 1,
        }
        .into(),
        MessageEntityHashtag {
            offset: 2,
            length: 1,
        }
        .into(),
        MessageEntityBotCommand {
            offset: 3,
            length: 1,
        }
        .into(),
        MessageEntityUrl {
            offset: 4,
            length: 1,
        }
        .into(),
        MessageEntityEmail {
            offset: 5,
            length: 1,
        }
        .into(),
        MessageEntityBold {
            offset: 6,
            length: 1,
        }
        .into(),
        MessageEntityItalic {
            offset: 7,
            length: 1,
        }
        .into(),
        MessageEntityCode {
            offset: 8,
            length: 1,
        }
        .into(),
        MessageEntityPre {
            offset: 9,
            length: 1,
            language: "rs".into(),
        }
        .into(),
        MessageEntityTextUrl {
            offset: 10,
            length: 1,
            url: "https://example.org".into(),
        }
        .into(),
        MessageEntityUnderline {
            offset: 11,
            length: 1,
        }
        .into(),
        MessageEntityStrike {
            offset: 12,
            length: 1,
        }
        .into(),
        MessageEntityBlockquote {
            offset: 13,
            length: 1,
        }
        .into(),
        MessageEntitySpoiler {
            offset: 14,
            length: 1,
        }
        .into(),
    ]);
    assert_eq!(all_entities.len(), 15);
    assert_eq!(all_entities[9]["language"], "rs");
    assert_eq!(all_entities[10]["url"], "https://example.org");
    assert_eq!(all_entities[14]["type"], "spoiler");

    assert_eq!(safe_extension("exe"), None);
    assert_eq!(safe_extension("123"), None);
    assert_eq!(safe_extension("pdf"), Some("pdf".into()));
    assert_eq!(ext_from_mime("image/png"), Some("png"));
    assert_eq!(ext_from_mime("audio/flac"), Some("flac"));
    assert_eq!(ext_from_mime("application/zip"), Some("zip"));
    assert_eq!(ext_from_mime("application/octet-stream"), None);
    assert_eq!(ext_from_magic(b"\x89PNG\r\n\x1a\nxxxx"), Some("png"));
    assert_eq!(ext_from_magic(b"RIFF1234WEBP"), Some("webp"));
    assert_eq!(ext_from_magic(b"GIF89a"), Some("gif"));
    assert_eq!(ext_from_magic(&[0x1A, 0x45, 0xDF, 0xA3]), Some("webm"));
    assert_eq!(ext_from_magic(b"fLaC"), Some("flac"));
    assert_eq!(ext_from_magic(b"ID3\x03"), Some("mp3"));
    assert_eq!(ext_from_magic(b"%PDF-1.7"), Some("pdf"));
    assert_eq!(ext_from_magic(b"PK\x03\x04"), Some("zip"));
    assert_eq!(ext_from_magic(&[0x1F, 0x8B]), Some("tgs"));

    assert_eq!(media_extension(Some(&photo_leg), None), "jpg");
    assert_eq!(media_extension(Some(&video_leg2), None), "mp4");
    assert_eq!(media_extension(Some(&audio_leg), None), "ogg");
    assert_eq!(media_extension(Some(&video), None), "webm");
    assert_eq!(media_extension(Some(&audio), None), "mp3");
    assert_eq!(media_extension(Some(&doc_leg1), None), "pdf");
    assert_eq!(media_extension(Some(&doc_leg2), None), "txt");
    assert_eq!(
        media_filename(1, 2, Some(&video_leg1), None),
        "video-1-2.mp4"
    );
    assert_eq!(
        media_filename(1, 2, Some(&doc_voice), None),
        "voice-note-1-2.ogg"
    );
    assert_eq!(media_filename(1, 2, Some(&audio), None), "audio-1-2.mp3");
    assert_eq!(media_filename(1, 2, None, None), "secret-1-2.bin");
    assert_eq!(parse_saved_media_id("secret-1-", "other-2.jpg"), None);
    assert_eq!(parse_saved_media_id("secret-1-", "secret-1-bad"), None);
}
