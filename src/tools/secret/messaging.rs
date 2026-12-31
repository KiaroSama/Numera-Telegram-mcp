use super::chats::{
    chat_id, history_limit, nonempty_text, optional_integer, optional_text, required_integer,
    with_account,
};
use crate::{args, backend::Telegram};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::path::Path;

pub const TOOL_NAMES: &[&str] = &[
    "send_secret_message",
    "send_secret_media",
    "send_secret_external_document",
    "send_secret_location",
    "send_secret_venue",
    "send_secret_contact",
    "send_secret_batch",
    "read_secret_messages",
    "save_secret_media",
    "forward_secret_media",
];

pub async fn call(api: &dyn Telegram, name: &str, args: &Value) -> Option<Result<Value>> {
    if !TOOL_NAMES.contains(&name) {
        return None;
    }
    Some(match payload(name, args) {
        Ok(payload) => api.secret_call(name, payload).await,
        Err(error) => Err(error),
    })
}

fn payload(name: &str, args: &Value) -> Result<Value> {
    let params = match name {
        "send_secret_message" => {
            let mode = parse_mode(args)?;
            let entities = validate_entities(args, mode)?;
            let self_destruct_seconds = args::integer(args, "self_destruct_seconds", 0)?;
            ensure!(
                (0..=604_800).contains(&self_destruct_seconds),
                "self_destruct_seconds must be between 0 and 604800"
            );
            let mut params = json!({
                "chat_id": chat_id(args, "chat_id")?,
                "message": nonempty_text(args, "message")?,
                "parse_mode": mode,
                "reply_to_message_id": optional_integer(args, "reply_to_message_id")?,
                "silent": args::boolean(args, "silent", false)?,
                "no_webpage": args::boolean(args, "no_webpage", false)?,
            });
            if self_destruct_seconds > 0 {
                params["self_destruct_seconds"] = json!(self_destruct_seconds);
            }
            if let Some(entities) = entities {
                params["entities"] = entities;
            }
            params
        }
        "send_secret_media" => media_payload(args)?,
        "send_secret_external_document" => external_document_payload(args)?,
        "send_secret_location" => {
            let mut params = json!({
                "chat_id": chat_id(args, "chat_id")?,
                "lat": required_coord(args, "lat", -90.0, 90.0)?,
                "long": required_coord(args, "long", -180.0, 180.0)?,
                "reply_to_message_id": optional_integer(args, "reply_to_message_id")?,
                "grouped_id": optional_integer(args, "grouped_id")?,
                "silent": args::boolean(args, "silent", false)?,
            });
            let ttl = args::integer(args, "self_destruct_seconds", 0)?;
            ensure!(
                (0..=604_800).contains(&ttl),
                "self_destruct_seconds must be between 0 and 604800"
            );
            if ttl > 0 {
                params["self_destruct_seconds"] = json!(ttl);
            }
            params
        }
        "send_secret_venue" => {
            let mut params = json!({
                "chat_id": chat_id(args, "chat_id")?,
                "lat": required_coord(args, "lat", -90.0, 90.0)?,
                "long": required_coord(args, "long", -180.0, 180.0)?,
                "title": nonempty_text(args, "title")?,
                "address": nonempty_text(args, "address")?,
                "provider": optional_text(args, "provider")?.unwrap_or_default(),
                "venue_id": optional_text(args, "venue_id")?.unwrap_or_default(),
                "reply_to_message_id": optional_integer(args, "reply_to_message_id")?,
                "grouped_id": optional_integer(args, "grouped_id")?,
                "silent": args::boolean(args, "silent", false)?,
            });
            let ttl = args::integer(args, "self_destruct_seconds", 0)?;
            ensure!(
                (0..=604_800).contains(&ttl),
                "self_destruct_seconds must be between 0 and 604800"
            );
            if ttl > 0 {
                params["self_destruct_seconds"] = json!(ttl);
            }
            params
        }
        "send_secret_contact" => {
            let mut params = json!({
                "chat_id": chat_id(args, "chat_id")?,
                "phone_number": nonempty_text(args, "phone_number")?,
                "first_name": nonempty_text(args, "first_name")?,
                "last_name": optional_text(args, "last_name")?.unwrap_or_default(),
                "user_id": optional_integer(args, "user_id")?.unwrap_or(0),
                "reply_to_message_id": optional_integer(args, "reply_to_message_id")?,
                "grouped_id": optional_integer(args, "grouped_id")?,
                "silent": args::boolean(args, "silent", false)?,
            });
            let ttl = args::integer(args, "self_destruct_seconds", 0)?;
            ensure!(
                (0..=604_800).contains(&ttl),
                "self_destruct_seconds must be between 0 and 604800"
            );
            if ttl > 0 {
                params["self_destruct_seconds"] = json!(ttl);
            }
            params
        }
        "send_secret_batch" => {
            let items = args["items"]
                .as_array()
                .context("items must be a non-empty array")?;
            ensure!(
                !items.is_empty() && items.len() <= 50,
                "items must contain between 1 and 50 entries"
            );
            let mut normalized = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let mut obj = item
                    .as_object()
                    .cloned()
                    .with_context(|| format!("items[{idx}] must be an object"))?;
                let action = obj
                    .get("action")
                    .or_else(|| obj.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("message")
                    .to_owned();
                if matches!(action.as_str(), "message" | "text") {
                    let val = Value::Object(obj.clone());
                    let mode = parse_mode(&val)?;
                    if let Some(m) = mode {
                        obj.insert("parse_mode".into(), json!(m));
                    }
                    if let Some(ents) = validate_entities(&val, mode)? {
                        obj.insert("entities".into(), ents);
                    }
                    if obj.get("message").is_none_or(Value::is_null)
                        && let Some(txt) = obj.get("text").cloned()
                    {
                        obj.insert("message".into(), txt);
                    }
                } else if action == "media" {
                    let val = Value::Object(obj.clone());
                    let mode = parse_mode(&val)?;
                    if let Some(m) = mode {
                        obj.insert("parse_mode".into(), json!(m));
                    }
                    let ce_val = obj
                        .get("caption_entities")
                        .filter(|v| !v.is_null())
                        .or_else(|| obj.get("entities"))
                        .cloned();
                    if let Some(raw_ce) = ce_val {
                        let holder = json!({"entities": raw_ce});
                        if let Some(ents) = validate_entities(&holder, mode)? {
                            obj.insert("caption_entities".into(), ents);
                        }
                    }
                    if let Some(name) = optional_text(&val, "file_name")? {
                        let cleaned = crate::secret::sanitize_incoming_filename(name)
                            .context("file_name must be a safe filename")?;
                        obj.insert("file_name".into(), json!(cleaned));
                    }
                    let as_voice = args::boolean(&val, "as_voice", false)?;
                    let as_video_note = args::boolean(&val, "as_video_note", false)?;
                    ensure!(
                        !(as_voice && as_video_note),
                        "A media file cannot be both a voice note and a video note"
                    );
                    let raw_kind = optional_text(&val, "kind")?.filter(|s| !s.is_empty());
                    ensure!(
                        !as_voice || raw_kind.is_none_or(|k| k == "voice_note"),
                        "as_voice requires kind to be unset or voice_note"
                    );
                    ensure!(
                        !as_video_note || raw_kind.is_none_or(|k| k == "video_note"),
                        "as_video_note requires kind to be unset or video_note"
                    );
                    let effective_kind = if as_voice {
                        Some("voice_note")
                    } else if as_video_note {
                        Some("video_note")
                    } else {
                        raw_kind
                    };
                    if let Some(fp) = optional_text(&val, "file_path")? {
                        let cap = optional_text(&val, "caption")?.unwrap_or_default();
                        validate_media_kind(fp, effective_kind, cap)?;
                    }
                    if let Some(wf) = val.get("waveform").filter(|v| !v.is_null()) {
                        let samples = wf
                            .as_array()
                            .context("waveform must be an array of integers")?;
                        ensure!(
                            (1..=100).contains(&samples.len())
                                && samples.iter().all(|s| s.as_u64().is_some_and(|n| n <= 31)),
                            "waveform must contain 1 to 100 integers between 0 and 31"
                        );
                    }
                }
                normalized.push(Value::Object(obj));
            }
            let mut out = json!({
                "chat_id": chat_id(args, "chat_id")?,
                "items": normalized,
                "grouped_id": optional_integer(args, "grouped_id")?,
                "group_media": args::boolean(args, "group_media", false)?,
                "stop_on_error": args::boolean(args, "stop_on_error", true)?,
            });
            if let Some(start) = optional_integer(args, "start_index")? {
                ensure!(start >= 0, "start_index must be non-negative");
                out["start_index"] = json!(start);
            }
            if let Some(max) = optional_integer(args, "max_items")? {
                ensure!((1..=50).contains(&max), "max_items must be 1..=50");
                out["max_items"] = json!(max);
            }
            out
        }
        "read_secret_messages" => {
            let mut out = json!({
                "chat_id": chat_id(args, "chat_id")?,
                "limit": history_limit(args)?,
            });
            if args
                .get("include_timed_notices")
                .is_some_and(|v| !v.is_null())
            {
                out["include_timed_notices"] =
                    json!(args::boolean(args, "include_timed_notices", false)?);
            }
            out
        }
        "save_secret_media" => {
            let mut params = json!({
                "chat_id": chat_id(args, "chat_id")?,
                "destination": optional_path(args, "destination")?,
                "honour_sender_restriction": args::boolean(args, "honour_sender_restriction", false)?,
            });
            if let Some(raw_ids) = args.get("message_ids").filter(|v| !v.is_null()) {
                let list = raw_ids
                    .as_array()
                    .context("message_ids must be an array of message IDs")?;
                ensure!(
                    !list.is_empty() && list.len() <= 50,
                    "message_ids must contain between 1 and 50 entries"
                );
                let mut parsed = Vec::with_capacity(list.len());
                for item in list {
                    let id = item
                        .as_i64()
                        .or_else(|| item.as_str()?.parse::<i64>().ok())
                        .context(
                            "Each message_ids entry must be a 64-bit integer or decimal string",
                        )?;
                    parsed.push(json!(id.to_string()));
                }
                params["message_ids"] = json!(parsed);
            } else {
                params["message_id"] = json!(required_integer(args, "message_id")?);
            }
            if let Some(name) = optional_text(args, "file_name")? {
                let cleaned = crate::secret::sanitize_incoming_filename(name)
                    .context("file_name must be a safe filename without path separators")?;
                params["file_name"] = json!(cleaned);
            }
            if args.get("strip_watermark").is_some_and(|v| !v.is_null()) {
                params["strip_watermark"] = json!(args::boolean(args, "strip_watermark", false)?);
            }
            if let Some(raw) = args.get("max_bytes").filter(|v| !v.is_null()) {
                let max_bytes = raw
                    .as_i64()
                    .filter(|n| (1..=64 * 1024 * 1024).contains(n))
                    .context("max_bytes must be an integer from 1 to 67108864")?;
                params["max_bytes"] = json!(max_bytes);
            }
            params
        }
        "forward_secret_media" => {
            let mode = parse_mode(args)?;
            let raw_ce = args
                .get("caption_entities")
                .filter(|v| !v.is_null())
                .or_else(|| args.get("entities").filter(|v| !v.is_null()));
            let caption_entities = if let Some(ce) = raw_ce {
                validate_entities(&json!({"entities": ce}), mode)?
            } else {
                None
            };
            let ttl = args::integer(args, "self_destruct_seconds", 0)?;
            ensure!(
                (0..=604_800).contains(&ttl),
                "self_destruct_seconds must be between 0 and 604800"
            );
            let mut params = json!({
                "from_chat_id": chat_id(args, "from_chat_id")?,
                "message_id": required_integer(args, "message_id")?,
                "to_chat_id": chat_id(args, "to_chat_id")?,
                "caption": optional_text(args, "caption")?.unwrap_or_default(),
                "parse_mode": mode,
                "reply_to_message_id": optional_integer(args, "reply_to_message_id")?,
                "grouped_id": optional_integer(args, "grouped_id")?,
                "silent": args::boolean(args, "silent", false)?,
                "no_webpage": args::boolean(args, "no_webpage", false)?,
            });
            if let Some(ents) = caption_entities {
                params["caption_entities"] = ents;
            }
            if ttl > 0 {
                params["self_destruct_seconds"] = json!(ttl);
            }
            params
        }
        _ => bail!("Unknown secret-chat messaging tool"),
    };
    with_account(params, args)
}

fn external_document_payload(args: &Value) -> Result<Value> {
    let target = chat_id(args, "chat_id")?;
    let mut params = args
        .as_object()
        .cloned()
        .context("Tool arguments must be an object")?;
    params.insert("chat_id".into(), json!(target));
    if let Some(reply_to) = optional_integer(args, "reply_to_message_id")? {
        params.insert("reply_to_message_id".into(), json!(reply_to));
    }
    let has_ref = args.get("from_chat_id").is_some_and(|v| !v.is_null())
        && args.get("message_id").is_some_and(|v| !v.is_null());
    if has_ref {
        params.insert("from_chat_id".into(), json!(chat_id(args, "from_chat_id")?));
        params.insert(
            "message_id".into(),
            json!(required_integer(args, "message_id")?),
        );
    } else {
        crate::secret::parse_external_document_value(args)?;
    }
    Ok(Value::Object(params))
}

fn media_payload(args: &Value) -> Result<Value> {
    let chat_id = chat_id(args, "chat_id")?;
    let file_path = nonempty_text(args, "file_path")?;
    let self_destruct_seconds = args::integer(args, "self_destruct_seconds", 0)?;
    ensure!(
        (0..=604_800).contains(&self_destruct_seconds),
        "self_destruct_seconds must be between 0 and 604800"
    );
    let as_voice = args::boolean(args, "as_voice", false)?;
    let as_video_note = args::boolean(args, "as_video_note", false)?;
    ensure!(
        !(as_voice && as_video_note),
        "A media file cannot be both a voice note and a video note"
    );
    let kind = optional_text(args, "kind")?;
    ensure!(
        !as_voice || kind.is_none_or(|kind| kind == "voice_note"),
        "as_voice requires kind to be unset or voice_note"
    );
    ensure!(
        !as_video_note || kind.is_none_or(|kind| kind == "video_note"),
        "as_video_note requires kind to be unset or video_note"
    );
    let kind = if as_voice {
        Some("voice_note")
    } else if as_video_note {
        Some("video_note")
    } else {
        kind.filter(|s| !s.is_empty())
    };
    let caption = optional_text(args, "caption")?.unwrap_or_default();
    validate_media_kind(file_path, kind, caption)?;
    let mode = parse_mode(args)?;
    let raw_caption_entities = args
        .get("caption_entities")
        .filter(|v| !v.is_null())
        .or_else(|| args.get("entities").filter(|v| !v.is_null()));
    let caption_entities = if let Some(raw_ce) = raw_caption_entities {
        validate_entities(&json!({"entities": raw_ce}), mode)?
    } else {
        None
    };
    let file_name = optional_text(args, "file_name")?
        .filter(|s| !s.trim().is_empty())
        .map(|raw| {
            crate::secret::sanitize_incoming_filename(raw)
                .context("file_name must be a safe filename without path separators")
        })
        .transpose()?;
    let waveform = match &args["waveform"] {
        Value::Null => None,
        value => {
            let samples = value
                .as_array()
                .context("waveform must be an array of integers")?;
            ensure!(
                (1..=100).contains(&samples.len())
                    && samples
                        .iter()
                        .all(|sample| sample.as_u64().is_some_and(|n| n <= 31)),
                "waveform must contain 1 to 100 integers between 0 and 31"
            );
            Some(samples)
        }
    };
    // The runtime checks the actual source, thumbnail and destination against the account's roots.
    Ok(json!({
        "chat_id": chat_id,
        "file_path": file_path,
        "kind": kind,
        "mime_type": optional_text(args, "mime_type")?,
        "self_destruct_seconds": self_destruct_seconds,
        "silent": args::boolean(args, "silent", false)?,
        "no_webpage": args::boolean(args, "no_webpage", false)?,
        "as_voice": as_voice,
        "as_video_note": as_video_note,
        "caption": caption,
        "parse_mode": mode,
        "caption_entities": caption_entities,
        "file_name": file_name,
        "reply_to_message_id": optional_integer(args, "reply_to_message_id")?,
        "grouped_id": optional_integer(args, "grouped_id")?,
        "duration": media_dimension(args, "duration")?,
        "width": media_dimension(args, "width")?,
        "height": media_dimension(args, "height")?,
        "thumbnail_path": optional_path(args, "thumbnail_path")?,
        "title": optional_text(args, "title")?,
        "performer": optional_text(args, "performer")?,
        "sticker_alt": optional_text(args, "sticker_alt")?,
        "waveform": waveform,
    }))
}

fn required_coord(args: &Value, key: &str, min: f64, max: f64) -> Result<f64> {
    let val = args
        .get(key)
        .and_then(Value::as_f64)
        .with_context(|| format!("{key} must be a finite number"))?;
    ensure!(
        val.is_finite() && (min..=max).contains(&val),
        "{key} must be between {min} and {max}"
    );
    Ok(val)
}

fn media_dimension(args: &Value, key: &str) -> Result<Option<i64>> {
    let value = optional_integer(args, key)?;
    ensure!(
        value.is_none_or(|n| (0..=i64::from(i32::MAX)).contains(&n)),
        "{key} must be a non-negative 32-bit integer"
    );
    Ok(value)
}

fn optional_path<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>> {
    optional_text(args, key)?
        .map(|_| nonempty_text(args, key))
        .transpose()
}

pub(super) fn parse_mode(args: &Value) -> Result<Option<&str>> {
    match optional_text(args, "parse_mode")?.filter(|mode| !mode.is_empty()) {
        None => Ok(None),
        Some(mode) if mode.eq_ignore_ascii_case("plain") || mode.eq_ignore_ascii_case("none") => {
            Ok(None)
        }
        Some(mode) if mode.eq_ignore_ascii_case("markdown") || mode.eq_ignore_ascii_case("md") => {
            Ok(Some("markdown"))
        }
        Some(mode) if mode.eq_ignore_ascii_case("html") || mode.eq_ignore_ascii_case("htm") => {
            Ok(Some("html"))
        }
        Some(_) => bail!("parse_mode must be markdown or html"),
    }
}

pub(super) fn validate_entities(args: &Value, mode: Option<&str>) -> Result<Option<Value>> {
    let Some(raw) = args.get("entities").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let items = raw.as_array().context("entities must be an array")?;
    ensure!(
        items.len() <= 200,
        "entities must contain at most 200 items"
    );
    ensure!(
        items.is_empty() || mode.is_none(),
        "Cannot combine explicit entities with parse_mode"
    );
    Ok(Some(raw.clone()))
}

pub(super) fn validate_media_kind(
    file_path: &str,
    kind: Option<&str>,
    caption: &str,
) -> Result<()> {
    let extension = Path::new(file_path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let allowed: &[&str] = match extension.as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "bmp" | "heic" | "heif" => {
            &["photo", "sticker", "document"]
        }
        "webm" => &["video", "video_note", "animation", "sticker", "document"],
        "mp4" | "mov" | "mkv" | "avi" | "m4v" => &["video", "video_note", "animation", "document"],
        "mp3" | "m4a" | "flac" | "wav" | "aac" => &["audio", "voice_note", "document"],
        "ogg" | "oga" | "opus" => &["voice_note", "audio", "document"],
        "gif" => &["animation", "video", "document"],
        "tgs" => &["sticker", "document"],
        _ => &[],
    };
    let kind = kind
        .or_else(|| allowed.first().copied())
        .unwrap_or("document");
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
        "Unsupported secret-chat media kind"
    );
    ensure!(
        allowed.is_empty() || allowed.contains(&kind),
        "The secret-chat media kind is incompatible with file_path"
    );
    ensure!(
        caption.is_empty() || !matches!(kind, "sticker" | "video_note"),
        "Stickers and video notes cannot carry captions"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::payload;
    use serde_json::json;

    #[test]
    fn reads_thirty_messages_by_default_and_refuses_unbounded_requests() {
        let args = json!({"chat_id":7});
        assert_eq!(
            payload("read_secret_messages", &args).ok(),
            Some(json!({"chat_id":7,"limit":30}))
        );
        assert!(payload("read_secret_messages", &json!({"chat_id":7,"limit":501})).is_err());
    }

    #[test]
    fn allows_per_message_ttl_and_refuses_conflicting_voice_kind() {
        let timed = payload(
            "send_secret_media",
            &json!({
                "chat_id":7,"file_path":"message.jpg","self_destruct_seconds":10
            }),
        )
        .unwrap();
        assert_eq!(timed["self_destruct_seconds"], 10);
        assert!(
            payload(
                "send_secret_media",
                &json!({
                    "chat_id":7,"file_path":"sticker.webm","kind":"sticker"
                })
            )
            .is_ok()
        );
        assert!(
            payload(
                "send_secret_media",
                &json!({
                    "chat_id":7,"file_path":"message.ogg","kind":"audio","as_voice":true
                })
            )
            .is_err()
        );
        let vn = payload(
            "send_secret_media",
            &json!({
                "chat_id":7,"file_path":"clip.mp4","as_video_note":true
            }),
        )
        .unwrap();
        assert_eq!(vn["kind"], "video_note");
        assert!(
            payload(
                "send_secret_media",
                &json!({
                    "chat_id":7,"file_path":"clip.mp4","as_voice":true,"as_video_note":true
                })
            )
            .is_err()
        );
        let batch = payload(
            "send_secret_batch",
            &json!({
                "chat_id":7,
                "start_index":2,
                "max_items":5,
                "grouped_id":"9007199254740993123",
                "items":[{"action":"text","message":"hi"}]
            }),
        )
        .unwrap();
        assert_eq!(batch["start_index"], 2);
        assert_eq!(batch["max_items"], 5);
        assert_eq!(batch["grouped_id"], 9_007_199_254_740_993_123_i64);
        let save_many = payload(
            "save_secret_media",
            &json!({
                "chat_id":7,
                "message_ids":["-837796895516704230", 42],
                "file_name":"custom.mp4"
            }),
        )
        .unwrap();
        assert_eq!(
            save_many["message_ids"],
            json!(["-837796895516704230", "42"])
        );
        assert_eq!(save_many["file_name"], "custom.mp4");
        let read_timed = payload(
            "read_secret_messages",
            &json!({"chat_id":7,"include_timed_notices":true}),
        )
        .unwrap();
        assert_eq!(read_timed["include_timed_notices"], true);

        let batch_fmt = payload(
            "send_secret_batch",
            &json!({
                "chat_id": 7,
                "items": [
                    {
                        "type": "message",
                        "text": "hi ⭐",
                        "entities": [{"type":"custom_emoji","offset":3,"length":1,"document_id":"543210987654321"}]
                    },
                    {
                        "type": "media",
                        "file_path": "doc.pdf",
                        "caption": "*bold*",
                        "parse_mode": "markdown",
                        "file_name": "../../clean.pdf"
                    }
                ]
            }),
        )
        .unwrap();
        assert_eq!(batch_fmt["items"][0]["message"], "hi ⭐");
        assert_eq!(
            batch_fmt["items"][0]["entities"][0]["document_id"],
            "543210987654321"
        );
        assert_eq!(batch_fmt["items"][1]["parse_mode"], "markdown");
        assert_eq!(batch_fmt["items"][1]["file_name"], "clean.pdf");

        let save_wm = payload(
            "save_secret_media",
            &json!({"chat_id": 7, "message_id": 42, "strip_watermark": true}),
        )
        .unwrap();
        assert_eq!(save_wm["strip_watermark"], true);
    }
}
