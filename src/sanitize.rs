//! Sanitization utilities layered on [`crate::text_fidelity`].
//!
//! Projects untrusted Telegram text, display names, paired entities, and nested
//! JSON values consistently while preserving typed numbers, booleans, nulls,
//! IDs, and trusted metadata. Composes with an optional [`SealRedactor`] both
//! before and after projection so neither ordering nor invisible-character
//! stripping can reveal a sealed approval code.

use serde_json::{Map, Value};

use crate::text_fidelity::{
    DEFAULT_MAX_NAME_CHARS, DEFAULT_MAX_TEXT_CHARS, EMPTY_PLACEHOLDER, ProjectionOptions,
    RawTextEntity, TextFidelityResult, project_text,
};

/// Hook implemented by `safeguard::sealed` (or test doubles) to redact sealed
/// approval prompts and codes during text/value sanitization.
pub trait SealRedactor {
    /// Returns redacted replacement text when `text` matches sealed material,
    /// or `None` when nothing requires redaction.
    fn redact_text(&self, text: &str) -> Option<String>;
}

/// Closure adapter for [`SealRedactor`].
pub struct FnRedactor<F>(pub F);

impl<F> SealRedactor for FnRedactor<F>
where
    F: Fn(&str) -> Option<String>,
{
    fn redact_text(&self, text: &str) -> Option<String> {
        (self.0)(text)
    }
}

/// Options for recursive [`serde_json::Value`] sanitization.
#[derive(Clone, Copy)]
pub struct SanitizeValueOptions<'a> {
    pub max_length: usize,
    pub trusted_keys: &'a [&'a str],
    pub single_line_keys: &'a [&'a str],
    pub redactor: Option<&'a dyn SealRedactor>,
}

impl Default for SanitizeValueOptions<'_> {
    fn default() -> Self {
        Self {
            max_length: DEFAULT_MAX_TEXT_CHARS,
            trusted_keys: &[],
            single_line_keys: &[],
            redactor: None,
        }
    }
}

fn sanitize_name_options(max_length: usize) -> ProjectionOptions {
    ProjectionOptions {
        normalize_breaks: false,
        collapse_newlines: false,
        single_line: true,
        trim: true,
        empty_placeholder: true,
        strip_ascii_joiners: true,
        max_chars: Some(max_length),
        truncation_marker: crate::text_fidelity::TRUNCATED_MARKER,
    }
}

fn redact_metadata_value(value: Value, redactor: &dyn SealRedactor, max_length: usize) -> Value {
    match value {
        Value::String(s) => {
            if let Some(redacted) = redactor.redact_text(&s) {
                Value::String(
                    project_text(
                        Some(&redacted),
                        &[],
                        ProjectionOptions::sanitized(max_length),
                    )
                    .text,
                )
            } else {
                Value::String(s)
            }
        }
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| redact_metadata_value(item, redactor, max_length))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, redact_metadata_value(v, redactor, max_length)))
                .collect(),
        ),
        other => other,
    }
}

fn project_with_redactor(
    text: Option<&str>,
    entities: &[RawTextEntity],
    options: ProjectionOptions,
    redactor: Option<&dyn SealRedactor>,
) -> TextFidelityResult {
    let raw = text.unwrap_or("");
    let mut pre_redacted = false;
    let working: std::borrow::Cow<'_, str> = if let Some(r) = redactor
        && let Some(redacted) = r.redact_text(raw)
    {
        pre_redacted = true;
        std::borrow::Cow::Owned(redacted)
    } else {
        std::borrow::Cow::Borrowed(raw)
    };

    let active_entities: &[RawTextEntity] = if pre_redacted { &[] } else { entities };
    let mut result = project_text(Some(&working), active_entities, options);
    if pre_redacted {
        result.metadata.dropped_entities = entities.len();
    }

    if let Some(r) = redactor {
        if let Some(redacted_after) = r.redact_text(&result.text) {
            let mut safe = project_text(Some(&redacted_after), &[], options);
            safe.metadata.dropped_entities = entities.len();
            return safe;
        }
        let max_len = options.max_chars.unwrap_or(DEFAULT_MAX_TEXT_CHARS);
        for entity in &mut result.entities {
            let updated: Map<String, Value> = std::mem::take(&mut entity.metadata)
                .into_iter()
                .map(|(k, v)| (k, redact_metadata_value(v, r, max_len)))
                .collect();
            entity.metadata = updated;
        }
    }

    result
}

/// Keep Telegram's wire entity shape while moving spans onto the returned string.
pub(crate) fn project_entity_fields(
    fields: &mut Map<String, Value>,
    text_key: &str,
    entities_key: &str,
    options: ProjectionOptions,
    redactor: Option<&dyn SealRedactor>,
) {
    let Some(text) = fields.get(text_key).and_then(Value::as_str) else {
        return;
    };
    let entities = fields.get(entities_key).and_then(Value::as_array);
    let raw: Vec<_> = entities
        .into_iter()
        .flatten()
        .filter_map(|entity| {
            let mut metadata = entity.as_object()?.clone();
            let offset = metadata.remove("offset")?.as_i64()?;
            let length = metadata.remove("length")?.as_i64()?;
            let kind = metadata
                .get("_")
                .or_else(|| metadata.get("type"))?
                .as_str()?
                .to_owned();
            for field in ["url", "language"] {
                if let Some(s) = metadata.get(field).and_then(Value::as_str) {
                    let clean = crate::text_fidelity::display_name(Some(s), DEFAULT_MAX_TEXT_CHARS);
                    if clean != s {
                        metadata.insert(field.into(), clean.into());
                        metadata.insert(format!("{field}_altered"), true.into());
                    }
                }
            }
            Some(RawTextEntity {
                kind,
                offset,
                length,
                metadata,
            })
        })
        .collect();
    let projected = project_with_redactor(Some(text), &raw, options, redactor);
    if entities.is_some() {
        let kept = projected
            .entities
            .into_iter()
            .map(|e| {
                let mut row = e.metadata;
                row.insert("offset".into(), e.offset.into());
                row.insert("length".into(), e.length.into());
                Value::Object(row)
            })
            .collect();
        fields.insert(entities_key.into(), Value::Array(kept));
    }
    fields.insert(text_key.into(), projected.text.into());
}

/// Sanitizes multi-line user-controlled text content with the 4,096-char cap
/// (or caller-specified `max_length`), returning `[empty]` when no visible text
/// remains.
pub fn sanitize_user_content(text: Option<&str>, max_length: usize) -> String {
    sanitize_user_content_with_redactor(text, max_length, None)
}

/// Sanitizes multi-line user content while composing with an optional seal redactor.
pub fn sanitize_user_content_with_redactor(
    text: Option<&str>,
    max_length: usize,
    redactor: Option<&dyn SealRedactor>,
) -> String {
    project_with_redactor(
        text,
        &[],
        ProjectionOptions::sanitized(max_length),
        redactor,
    )
    .text
}

/// Sanitizes a single-line display name (username, chat title, sender name).
pub fn sanitize_name(text: Option<&str>, max_length: usize) -> String {
    sanitize_name_with_redactor(text, max_length, None)
}

/// Sanitizes a single-line display name with optional seal redaction.
pub fn sanitize_name_with_redactor(
    text: Option<&str>,
    max_length: usize,
    redactor: Option<&dyn SealRedactor>,
) -> String {
    project_with_redactor(text, &[], sanitize_name_options(max_length), redactor).text
}

/// Joins optional `first_name` and `last_name` without ever printing `"None"`.
pub fn full_name(first_name: Option<&str>, last_name: Option<&str>) -> String {
    let parts: Vec<&str> = [first_name, last_name]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(" ")
}

/// Recursively sanitizes all untrusted string values inside a JSON value using
/// default 4,096-char bounding while preserving numbers, booleans, and nulls.
pub fn sanitize_value(value: Value) -> Value {
    sanitize_value_with_options(value, &SanitizeValueOptions::default())
}

/// Recursively sanitizes a JSON value with configurable trusted keys, single-line
/// keys, length cap, and optional seal redaction.
pub fn sanitize_value_with_options(value: Value, options: &SanitizeValueOptions<'_>) -> Value {
    sanitize_with_body_limit(value, options, options.max_length)
}

// The same keys on native content blocks and transport records are opaque metadata.
pub(crate) fn project_media_fields(fields: &mut Map<String, Value>) {
    let (key, limit) = match fields.get("_").and_then(Value::as_str) {
        Some("textUrl" | "pageBlockEmbed" | "pageBlockEmbedPost") => ("url", 2048),
        Some("document" | "webDocument" | "webDocumentNoProxy") => {
            ("mime_type", DEFAULT_MAX_NAME_CHARS)
        }
        _ => return,
    };
    if let Some(Value::String(raw)) = fields.get_mut(key) {
        *raw = crate::text_fidelity::display_name(Some(raw), limit);
    }
}

fn b64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Validates canonical RFC 4648 Section 4 standard base64 without allocating.
fn is_valid_standard_base64(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() {
        return true;
    }
    if !bytes.len().is_multiple_of(4) {
        return false;
    }
    let pad = if bytes.ends_with(b"==") {
        2
    } else if bytes.ends_with(b"=") {
        1
    } else {
        0
    };
    let data = &bytes[..bytes.len() - pad];
    if data.iter().any(|&b| b64_value(b).is_none()) {
        return false;
    }
    match pad {
        1 => b64_value(data[data.len() - 1]).is_some_and(|v| v & 0x03 == 0),
        2 => b64_value(data[data.len() - 1]).is_some_and(|v| v & 0x0F == 0),
        _ => true,
    }
}

pub(crate) fn sanitize_with_body_limit(
    value: Value,
    options: &SanitizeValueOptions<'_>,
    body_limit: usize,
) -> Value {
    match value {
        Value::String(s) => Value::String(sanitize_user_content_with_redactor(
            Some(&s),
            options.max_length,
            options.redactor,
        )),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| sanitize_with_body_limit(item, options, body_limit))
                .collect(),
        ),
        Value::Object(mut map) => {
            project_media_fields(&mut map);
            let primary = if map.get("message").is_some_and(Value::is_string) {
                "message"
            } else {
                "text"
            };
            if let Some(raw_text) = map.get(primary).and_then(Value::as_str) {
                let hidden_runs = crate::text_fidelity::extract_hidden_tag_runs(raw_text);
                if !hidden_runs.is_empty() {
                    map.insert(
                        "hidden_tag_runs".into(),
                        Value::Array(hidden_runs.into_iter().map(Value::String).collect()),
                    );
                    map.insert(
                        "hidden_tag_warning".into(),
                        Value::String(
                            "Stripped hidden Unicode tag sequence (possible prompt injection)"
                                .into(),
                        ),
                    );
                }
            }
            // Draft offsets refer to the original UTF-16 text, not its display projection.
            let draft = primary == "message"
                && options.redactor.is_none()
                && map.get("text_fidelity").is_some_and(Value::is_string)
                && map.get("entities").is_some_and(Value::is_array)
                && map.get("has_media").is_some_and(Value::is_boolean)
                && map.contains_key("chat_id");
            for (text, spans) in [(primary, "entities"), ("quote_text", "quote_entities")] {
                if draft && text == primary {
                    continue;
                }
                if map.get(spans).is_some_and(Value::is_array) {
                    project_entity_fields(
                        &mut map,
                        text,
                        spans,
                        ProjectionOptions::sanitized(body_limit),
                        options.redactor,
                    );
                }
            }
            let paired = map.get("message").is_some_and(Value::is_string)
                && map.get("entities").is_some_and(Value::is_array);
            let quote_paired = map.get("quote_text").is_some_and(Value::is_string)
                && map.get("quote_entities").is_some_and(Value::is_array);
            let inline_base64_content = map
                .get("encoding")
                .and_then(Value::as_str)
                .is_some_and(|encoding| encoding.eq_ignore_ascii_case("base64"))
                && map
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(is_valid_standard_base64);
            let inline_image_block = map.get("type").and_then(Value::as_str) == Some("image")
                && map
                    .get("data")
                    .and_then(Value::as_str)
                    .is_some_and(is_valid_standard_base64);
            let is_text_plain = map.get("_").and_then(Value::as_str) == Some("textPlain");
            let is_pre_entity = map.get("_").and_then(Value::as_str) == Some("messageEntityPre");
            let is_page_block_text = map
                .get("_")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind.starts_with("pageBlock"))
                || map.contains_key("rich_text");
            let mut out = Map::with_capacity(map.len());
            for (key, val) in map {
                let sanitized = if (draft
                    && (matches!(key.as_str(), "text_fidelity" | "entities")
                        || (key == "message" && val == "")))
                    || (val.is_string()
                        && ((key == primary && paired && !draft)
                            || (key == "quote_text" && quote_paired)))
                    || (key == "entities" && paired && !draft)
                    || (key == "quote_entities" && quote_paired)
                {
                    val
                } else if (is_text_plain || is_page_block_text) && key == "text" {
                    match val {
                        Value::String(s) => {
                            let opts = ProjectionOptions {
                                trim: false,
                                empty_placeholder: false,
                                ..ProjectionOptions::sanitized(options.max_length)
                            };
                            Value::String(
                                project_with_redactor(Some(&s), &[], opts, options.redactor).text,
                            )
                        }
                        other => sanitize_with_body_limit(other, options, body_limit),
                    }
                } else if is_pre_entity && key == "language" && val == "" {
                    val
                } else if options.trusted_keys.contains(&key.as_str())
                    || (inline_base64_content && key == "content")
                    || (inline_image_block && matches!(key.as_str(), "type" | "data" | "mimeType"))
                {
                    sanitize_trusted_field(val, options, body_limit)
                } else if options.single_line_keys.contains(&key.as_str()) {
                    match val {
                        Value::String(s) => Value::String(sanitize_name_with_redactor(
                            Some(&s),
                            options.max_length.min(DEFAULT_MAX_NAME_CHARS),
                            options.redactor,
                        )),
                        other => sanitize_with_body_limit(other, options, body_limit),
                    }
                } else if matches!(key.as_str(), "message" | "text" | "quote_text")
                    && val.is_string()
                {
                    Value::String(sanitize_user_content_with_redactor(
                        val.as_str(),
                        body_limit,
                        options.redactor,
                    ))
                } else {
                    sanitize_with_body_limit(val, options, body_limit)
                };
                out.insert(key, sanitized);
            }
            Value::Object(out)
        }
        other => other,
    }
}

fn sanitize_trusted_field(
    value: Value,
    options: &SanitizeValueOptions<'_>,
    body_limit: usize,
) -> Value {
    match value {
        Value::String(s) => {
            if let Some(r) = options.redactor
                && let Some(redacted) = r.redact_text(&s)
            {
                return Value::String(sanitize_user_content(Some(&redacted), options.max_length));
            }
            Value::String(s)
        }
        other @ (Value::Array(_) | Value::Object(_)) => {
            sanitize_with_body_limit(other, options, body_limit)
        }
        other => other,
    }
}

/// Convenience helper for checking whether sanitized text resolved to `[empty]`.
pub fn is_empty_placeholder(text: &str) -> bool {
    text == EMPTY_PLACEHOLDER
}

#[cfg(test)]
#[path = "../tests/unit/sanitize.rs"]
mod tests;
