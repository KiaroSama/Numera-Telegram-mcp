use super::*;
use crate::text_fidelity::TRUNCATED_MARKER;
use serde_json::json;

const PERSIAN: &str = "\u{0645}\u{06CC}\u{200C}\u{06A9}\u{0646}\u{062F}";
const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
const SCOTLAND: &str = "\u{1F3F4}\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}";

#[test]
fn user_content_preserves_visible_unicode_and_strips_hidden_noise() {
    assert_eq!(sanitize_user_content(None, 4096), "[empty]");
    assert_eq!(sanitize_user_content(Some("  \n\t "), 4096), "[empty]");
    assert_eq!(
        sanitize_user_content(Some("Привет мир 你好 🎉"), 4096),
        "Привет мир 你好 🎉"
    );
    assert_eq!(
        sanitize_user_content(Some("line1\nline2\tindented"), 4096),
        "line1\nline2\tindented"
    );
    assert_eq!(sanitize_user_content(Some("a\n\n\n\n\nb"), 4096), "a\n\nb");
    assert_eq!(
        sanitize_user_content(Some("hello\x00world\x07test"), 4096),
        "helloworldtest"
    );
    assert_eq!(
        sanitize_user_content(Some("normal\u{202E}reversed"), 4096),
        "normalreversed"
    );
    assert_eq!(
        sanitize_user_content(Some("hello\u{200B}world\u{200D}test\u{FEFF}end"), 4096),
        "helloworldtestend"
    );
    assert_eq!(
        sanitize_user_content(Some("abc\u{200E} \u{200F}دف"), 4096),
        "abc\u{200E} \u{200F}دف"
    );

    let rich = format!("Team {SCOTLAND} {PERSIAN} {FAMILY}");
    assert_eq!(sanitize_user_content(Some(&rich), 4096), rich);
    assert_eq!(sanitize_name(Some(&rich), 256), rich);
}

#[test]
fn ascii_joiners_and_stray_tags_are_stripped_and_caps_include_marker() {
    for hidden in [
        '\u{200B}', '\u{2060}', '\u{FEFF}', '\u{202E}', '\u{2066}', '\u{200C}', '\u{200D}',
    ] {
        assert_eq!(
            sanitize_name(Some(&format!("ig{hidden}nore")), 256),
            "ignore"
        );
    }
    assert_eq!(sanitize_name(Some("a\u{E0067}\u{E007F}b"), 256), "ab");
    assert_eq!(sanitize_name(Some("John\n\n\nDoe"), 256), "John Doe");

    let capped = sanitize_user_content(Some(&"a".repeat(5000)), 100);
    assert_eq!(capped.chars().count(), 100);
    assert!(capped.ends_with(TRUNCATED_MARKER));

    let exact_cap = sanitize_user_content(Some(&"a".repeat(4096)), 4096);
    assert_eq!(exact_cap.chars().count(), 4096);
    assert!(!exact_cap.ends_with(TRUNCATED_MARKER));

    let over_cap = sanitize_user_content(Some(&"a".repeat(5000)), 4096);
    assert_eq!(over_cap.chars().count(), 4096);
    assert!(over_cap.ends_with(TRUNCATED_MARKER));

    assert_eq!(sanitize_user_content(Some("a:b:c"), 0), TRUNCATED_MARKER);
    assert_eq!(sanitize_name(Some("a:b:c"), 0), TRUNCATED_MARKER);
    assert_eq!(sanitize_user_content(Some("   "), 0), EMPTY_PLACEHOLDER);
}

#[test]
fn full_name_matches_baseline_behavior() {
    assert_eq!(
        full_name(Some("GodVerify Payment Bot"), None),
        "GodVerify Payment Bot"
    );
    assert_eq!(full_name(Some("Sara"), Some("K")), "Sara K");
    assert_eq!(full_name(None, None), "");
}

#[test]
fn sanitize_value_preserves_types_and_trusted_keys_while_projecting_strings() {
    let input = json!({
        "id": 42,
        "active": true,
        "score": 3.5,
        "empty": null,
        "cursor": "",
        "user": {"name": "John\n\x00Doe", "bio": "hi\u{200B}there\n\n\n\nnow"}
    });
    let opts = SanitizeValueOptions {
        max_length: 4096,
        trusted_keys: &["cursor"],
        single_line_keys: &["name"],
        redactor: None,
    };
    let out = sanitize_value_with_options(input, &opts);
    assert_eq!(out["id"], json!(42));
    assert_eq!(out["active"], json!(true));
    assert_eq!(out["score"], json!(3.5));
    assert_eq!(out["empty"], Value::Null);
    assert_eq!(out["cursor"], json!(""));
    assert_eq!(out["user"]["name"], json!("John Doe"));
    assert_eq!(out["user"]["bio"], json!("hithere\n\nnow"));
}

#[test]
fn seal_redaction_blocks_direct_and_obfuscated_approval_codes_with_entities() {
    let secret_code = "SEAL-7741-CODE";
    let redactor = FnRedactor(|s: &str| {
        s.contains(secret_code)
            .then(|| "[redacted approval prompt]".to_string())
    });

    // Obfuscated with zero-width space AND Latin-flanked ZWNJ: post-pass catches reassembled code!
    let obfuscated = "Approve: SEAL\u{200B}-77\u{200C}41-CODE now";
    let entities = vec![RawTextEntity {
        kind: "code".into(),
        offset: 9,
        length: 16,
        metadata: [("raw".into(), json!(secret_code))].into_iter().collect(),
    }];
    let res = project_with_redactor(
        Some(obfuscated),
        &entities,
        ProjectionOptions::sanitized(4096),
        Some(&redactor),
    );
    assert_eq!(res.text, "[redacted approval prompt]");
    assert!(!res.text.contains(secret_code));
    assert!(res.entities.is_empty());
    assert_eq!(res.metadata.dropped_entities, 1);

    // Even entity metadata carrying a sealed code is redacted
    let clean_text = "normal message";
    let leak_entities = vec![RawTextEntity {
        kind: "text_url".into(),
        offset: 0,
        length: 6,
        metadata: [(
            "url".into(),
            json!("https://example.test/?c=SEAL-7741-CODE"),
        )]
        .into_iter()
        .collect(),
    }];
    let res2 = project_with_redactor(
        Some(clean_text),
        &leak_entities,
        ProjectionOptions::sanitized(4096),
        Some(&redactor),
    );
    assert_eq!(res2.text, "normal message");
    assert_eq!(res2.entities.len(), 1);
    assert_eq!(
        res2.entities[0].metadata["url"],
        json!("[redacted approval prompt]")
    );

    // Even a trusted key in sanitize_value cannot bypass seal redaction
    let val = json!({"status": "SEAL-7741-CODE", "text": obfuscated});
    let opts = SanitizeValueOptions {
        trusted_keys: &["status"],
        redactor: Some(&redactor),
        ..SanitizeValueOptions::default()
    };
    let sanitized = sanitize_value_with_options(val, &opts);
    assert_eq!(sanitized["status"], json!("[redacted approval prompt]"));
    assert_eq!(sanitized["text"], json!("[redacted approval prompt]"));
}

#[test]
fn inline_base64_content_preserved_only_for_valid_base64_with_encoding_marker() {
    assert!(is_valid_standard_base64(""));
    assert!(is_valid_standard_base64("AQIDBA=="));
    assert!(is_valid_standard_base64("AQIDBBE="));
    assert!(is_valid_standard_base64("AQID"));
    assert!(!is_valid_standard_base64("AQIDB==="));
    assert!(!is_valid_standard_base64("AQIDBA="));
    assert!(!is_valid_standard_base64("AQIDBB==")); // non-zero pad bits (0x01)
    assert!(!is_valid_standard_base64("AQIDBBF=")); // non-zero pad bits (0x01)
    assert!(!is_valid_standard_base64("AQI D"));
    assert!(!is_valid_standard_base64("AQID-_=="));

    let long_valid = "QUJD".repeat(1_200);
    let kept = sanitize_value(json!({"encoding": "BASE64", "content": long_valid}));
    assert_eq!(kept["content"].as_str(), Some(long_valid.as_str()));

    let untrusted = "QUJD".repeat(1_200);
    let truncated = sanitize_value(json!({"content": untrusted}));
    assert!(truncated["content"].as_str().unwrap().len() < untrusted.len());

    let invalid = format!("{}====", "QUJD".repeat(1_200));
    let truncated_bad = sanitize_value(json!({"encoding": "base64", "content": invalid}));
    assert!(truncated_bad["content"].as_str().unwrap().len() < invalid.len());
}

#[test]
fn text_plain_preserves_spaces_and_empty_pre_language_stays_empty() {
    let rich = json!({
        "_": "textConcat",
        "texts": [
            {"_": "textCustomEmoji", "document_id": "1", "alt": "☑️"},
            {"_": "textPlain", "text": " "},
            {"_": "textBold", "text": {"_": "textPlain", "text": "سرور"}}
        ]
    });
    let sanitized = sanitize_value(rich);
    assert_eq!(sanitized["texts"][1]["text"], json!(" "));

    let redactor = FnRedactor(|s: &str| s.contains("SECRET").then(|| "[REDACTED]".to_owned()));
    let opts = SanitizeValueOptions {
        redactor: Some(&redactor),
        ..Default::default()
    };
    let redacted =
        sanitize_value_with_options(json!({"_": "textPlain", "text": "token SECRET"}), &opts);
    assert_eq!(redacted["text"], json!("[REDACTED]"));

    let pre_empty = sanitize_value(json!({
        "_": "messageEntityPre",
        "language": "",
        "offset": 0,
        "length": 10
    }));
    assert_eq!(pre_empty["language"], json!(""));

    let pre_lang = sanitize_value(json!({
        "_": "messageEntityPre",
        "language": "rust",
        "offset": 0,
        "length": 10
    }));
    assert_eq!(pre_lang["language"], json!("rust"));

    let para_sep = sanitize_value(json!({
        "_": "pageBlockParagraph",
        "text": "\n",
        "rich_text": {"_": "textPlain", "text": "\n"}
    }));
    assert_eq!(para_sep["text"], json!("\n"));
}
