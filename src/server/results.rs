//! Safe MCP tool result projection: internal field redaction, durable seal
//! redaction, untrusted Telegram text sanitization, `structuredContent` output
//! schema support, and `audience: ["user"]` content block helpers.
use crate::{
    safeguard::Safeguard,
    sanitize::{SanitizeValueOptions, sanitize_with_body_limit},
    state::State,
    text_fidelity::{DEFAULT_MAX_TEXT_CHARS, READ_MESSAGE_MAX_CHARS},
};
use rmcp::model::{Annotations, CallToolResult, ContentBlock, Role, TextContent, Tool};
use serde_json::{Value, json};
use std::path::PathBuf;

const TRUSTED_METADATA_KEYS: &[&str] = &[
    "_",
    "id",
    "chat_id",
    "user_id",
    "channel_id",
    "secret_chat_id",
    "wire_chat_id",
    "peer_user_id",
    "message_id",
    "first_message_id",
    "last_message_id",
    "reply_to_msg_id",
    "topic_id",
    "account",
    "account_generation",
    "status",
    "state",
    "reason",
    "reasons",
    "required",
    "fingerprint",
    "config_key",
    "config_digest",
    "backend",
    "source",
    "format",
    "path",
    "roots",
    "configured_folders",
    "free_folders",
    "always_allowed_folders",
    "client_roots",
    "watch_command",
    "rule",
    "human_action",
    "local_warnings",
    "next_cursor",
    "next_offset",
    "next_max_id",
    "cursor",
    "link",
    "permalink",
    "url",
    "uri",
    "download_url",
    "upload_url",
    "mime_type",
    "mimeType",
    "type",
    "data",
    "sha256",
    "md5",
    "md5_checksum",
    "date",
    "ts",
    "version",
    "code",
    "error",
];

const SINGLE_LINE_UNTRUSTED_KEYS: &[&str] = &[
    "name",
    "display_name",
    "first_name",
    "last_name",
    "title",
    "username",
    "author",
    "sender",
    "chat_name",
    "channel_username",
    "file_name",
    "filename",
    "alt",
    "emoticon",
    "emoji",
    "label",
    "link_label",
    "media_label",
];

/// Build a text content block annotated with `audience: ["user"]`.
pub fn user_audience_text(text: impl Into<String>) -> ContentBlock {
    let mut annotations = Annotations::default();
    annotations.audience = Some(vec![Role::User]);
    ContentBlock::Text(TextContent::new(text).with_annotations(annotations))
}

/// Remove internal transport credentials and compose durable seal redaction with
/// recursive untrusted Telegram text sanitization. Neither sanitizer order nor
/// formatting can reveal a seal.
pub fn project_tool_result(
    guard: &Safeguard,
    account: &str,
    local_only: bool,
    mut value: Value,
) -> Value {
    redact_internal(&mut value);
    let redacted = guard.redact_tool_result(account, &value);
    if local_only {
        return redacted;
    }
    let options = SanitizeValueOptions {
        max_length: DEFAULT_MAX_TEXT_CHARS,
        trusted_keys: TRUSTED_METADATA_KEYS,
        single_line_keys: SINGLE_LINE_UNTRUSTED_KEYS,
        redactor: None,
    };
    let sanitized = sanitize_with_body_limit(redacted, &options, READ_MESSAGE_MAX_CHARS);
    // Re-apply seal redaction after projection so normalization cannot reconstruct a seal.
    guard.redact_tool_result(account, &sanitized)
}

pub(super) fn project_tool_error(guard: &Safeguard, message: String) -> CallToolResult {
    let value = guard.redact_tool_result("default", &Value::String(message));
    CallToolResult::error(vec![ContentBlock::text(
        value.as_str().unwrap_or("Tool invocation failed"),
    )])
}

/// Build an MCP `CallToolResult`. When the tool descriptor declares `outputSchema`
/// (e.g. `accept_secret_chat`), publish both text JSON and `structuredContent`.
pub fn build_call_tool_result(tool: Option<&Tool>, mut value: Value) -> CallToolResult {
    let has_output_schema = tool.and_then(|t| t.output_schema.as_ref()).is_some();
    if value
        .as_object()
        .and_then(|object| object.get("content"))
        .is_some_and(Value::is_array)
        && let Some(Value::Array(blocks)) = value
            .as_object_mut()
            .and_then(|object| object.remove("content"))
    {
        let content = blocks
            .into_iter()
            .map(serde_json::from_value::<ContentBlock>)
            .collect::<std::result::Result<Vec<_>, _>>();
        if let Ok(mut content) = content {
            let structured = if has_output_schema {
                Some(value.clone())
            } else {
                None
            };
            if value.as_object().is_some_and(|object| !object.is_empty()) {
                content.push(ContentBlock::text(value.to_string()));
            }
            let mut result = CallToolResult::success(content);
            result.structured_content = structured;
            return result;
        }
        return CallToolResult::error(vec![ContentBlock::text(
            "Invalid content returned by a native tool",
        )]);
    }
    let mut result = CallToolResult::success(vec![ContentBlock::text(value.to_string())]);
    if has_output_schema {
        result.structured_content = Some(value);
    }
    result
}

pub fn roots_status_payload(state: &State, client_roots: Option<Vec<PathBuf>>) -> Value {
    let free = state.free_folders();
    let always = state.always_allowed_folders(None);
    let mut all_roots = free.clone();
    for dir in &always {
        if !all_roots.contains(dir) {
            all_roots.push(dir.clone());
        }
    }
    let client_roots_status = match &client_roots {
        None => "unavailable",
        Some(list) if list.is_empty() => "empty",
        Some(_) => "advertised",
    };
    json!({
        "file_tools_enabled": !all_roots.is_empty(),
        "status": if all_roots.is_empty() { "no_allowed_roots" } else { "configured" },
        "roots": all_roots,
        "configured_folders": free,
        "free_folders": free,
        "always_allowed_folders": always,
        "client_roots": client_roots,
        "client_roots_status": client_roots_status,
        "rule": "Configured roots are allowed immediately. Passing an existing absolute file path outside configured roots requests owner approval via Safeguard (once or always). The private state directory and installation paths outside files/ are always protected."
    })
}

pub fn redact_internal(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for key in [
                "access_hash",
                "auth_key",
                "api_hash",
                "phone_code_hash",
                "file_reference",
                "secret_chat_key",
            ] {
                object.remove(key);
            }
            for value in object.values_mut() {
                redact_internal(value);
            }
        }
        Value::Array(values) => {
            for value in values {
                redact_internal(value);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::sync::Arc;

    #[test]
    fn build_call_tool_result_preserves_string_content_and_handles_content_block_arrays() {
        let mut tool = Tool::new("sample_tool", "test", Arc::new(serde_json::Map::new()));
        tool.output_schema = Some(Arc::new(serde_json::Map::new()));
        let media = json!({
            "secret_chat_id": 7,
            "encoding": "base64",
            "content": "AQIDBA==",
            "bytes": 4,
        });
        let res = build_call_tool_result(Some(&tool), media.clone());
        assert_ne!(res.is_error, Some(true));
        let text = res.content[0].as_text().expect("text block").text.as_str();
        let parsed: Value = serde_json::from_str(text).expect("valid json");
        assert_eq!(parsed["content"], json!("AQIDBA=="));
        assert_eq!(
            res.structured_content
                .as_ref()
                .and_then(|v| v.get("content")),
            Some(&json!("AQIDBA=="))
        );

        let valid_blocks = build_call_tool_result(
            Some(&tool),
            json!({"content": [{"type": "text", "text": "hello"}], "ok": true}),
        );
        assert_ne!(valid_blocks.is_error, Some(true));
        assert_eq!(valid_blocks.content.len(), 2);
        assert_eq!(
            valid_blocks.content[0].as_text().expect("first block").text,
            "hello"
        );
        assert_eq!(valid_blocks.structured_content, Some(json!({"ok": true})));

        let invalid_blocks =
            build_call_tool_result(None, json!({"content": [{"type": "not_a_block"}]}));
        assert_eq!(invalid_blocks.is_error, Some(true));
        assert_eq!(
            invalid_blocks.content[0]
                .as_text()
                .expect("error block")
                .text,
            "Invalid content returned by a native tool"
        );
    }

    #[test]
    fn project_and_build_preserve_large_inline_base64_secret_media() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = State::at(dir.path().to_path_buf(), vec![]).expect("state");
        let guard = Safeguard::new(Arc::new(state));
        let raw: Vec<u8> = (0..16_500usize)
            .map(|i| ((i * 31 + 17) & 0xFF) as u8)
            .collect();
        let encoded = STANDARD.encode(&raw);
        assert!(encoded.len() > DEFAULT_MAX_TEXT_CHARS);

        let payload = json!({
            "secret_chat_id": 42,
            "chat_id": 42,
            "message_id": 100,
            "message_id_str": "100",
            "encoding": "base64",
            "content": encoded,
            "bytes": raw.len(),
            "max_bytes": 65536,
            "content_file_created": false,
            "acknowledged": false,
        });
        let projected = project_tool_result(&guard, "default", false, payload);
        let result = build_call_tool_result(None, projected);
        assert_ne!(result.is_error, Some(true));
        let text = result.content[0]
            .as_text()
            .expect("text block")
            .text
            .as_str();
        let parsed: Value = serde_json::from_str(text).expect("valid json");
        let out_b64 = parsed["content"].as_str().expect("base64 string preserved");
        assert_eq!(out_b64.len(), encoded.len());
        let decoded = STANDARD.decode(out_b64).expect("valid base64");
        assert_eq!(decoded, raw);

        // Untrusted long string under "content" without encoding=base64 must still be truncated.
        let untrusted = "x".repeat(DEFAULT_MAX_TEXT_CHARS + 500);
        let plain = project_tool_result(&guard, "default", false, json!({"content": untrusted}));
        let plain_text = plain["content"].as_str().expect("string");
        assert!(plain_text.len() < untrusted.len());
        assert!(plain_text.ends_with("... [truncated]"));

        // Invalid base64 under "content" even with encoding=base64 must still be truncated.
        let bad_b64 = "not valid base64! ".repeat(300);
        let bad = project_tool_result(
            &guard,
            "default",
            false,
            json!({"encoding": "base64", "content": bad_b64}),
        );
        let bad_text = bad["content"].as_str().expect("string");
        assert!(bad_text.len() < bad_b64.len());
        assert!(bad_text.ends_with("... [truncated]"));
    }
}
