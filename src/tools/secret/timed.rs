use super::{
    chats::{
        chat_id, nonempty_text, optional_integer, optional_text, required_integer, with_account,
    },
    messaging::{parse_mode, validate_entities, validate_media_kind},
};
use crate::backend::Telegram;
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};

pub const TOOL_NAMES: &[&str] = &["send_timed_secret_message", "send_timed_secret_media"];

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
    let chat_id = chat_id(args, "chat_id")?;
    let seconds = required_integer(args, "seconds")?;
    ensure!(
        (1..=604_800).contains(&seconds),
        "seconds must be between 1 and 604800"
    );
    let params = match name {
        "send_timed_secret_message" => {
            let mode = parse_mode(args)?;
            let entities = validate_entities(args, mode)?;
            let mut params = json!({
                "chat_id": chat_id,
                "message": nonempty_text(args, "message")?,
                "seconds": seconds,
                "parse_mode": mode,
                "reply_to_message_id": optional_integer(args, "reply_to_message_id")?,
                "silent": crate::args::boolean(args, "silent", false)?,
                "no_webpage": crate::args::boolean(args, "no_webpage", false)?,
            });
            if let Some(entities) = entities {
                params["entities"] = entities;
            }
            params
        }
        "send_timed_secret_media" => {
            let file_path = nonempty_text(args, "file_path")?;
            let as_voice = crate::args::boolean(args, "as_voice", false)?;
            let as_video_note = crate::args::boolean(args, "as_video_note", false)?;
            ensure!(
                !(as_voice && as_video_note),
                "A media file cannot be both a voice note and a video note"
            );
            let raw_kind = optional_text(args, "kind")?.filter(|kind| !kind.is_empty());
            ensure!(
                !as_voice || raw_kind.is_none_or(|k| k == "voice_note"),
                "as_voice requires kind to be unset or voice_note"
            );
            ensure!(
                !as_video_note || raw_kind.is_none_or(|k| k == "video_note"),
                "as_video_note requires kind to be unset or video_note"
            );
            let kind = if as_voice {
                Some("voice_note")
            } else if as_video_note {
                Some("video_note")
            } else {
                raw_kind
            };
            let caption = optional_text(args, "caption")?.unwrap_or_default();
            validate_media_kind(file_path, kind, caption)?;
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
            let file_name = optional_text(args, "file_name")?
                .filter(|s| !s.trim().is_empty())
                .map(|raw| {
                    crate::secret::sanitize_incoming_filename(raw).ok_or_else(|| {
                        anyhow::anyhow!("file_name must be a safe filename without path separators")
                    })
                })
                .transpose()?;
            let waveform = match &args["waveform"] {
                Value::Null => None,
                value => {
                    let samples = value
                        .as_array()
                        .ok_or_else(|| anyhow::anyhow!("waveform must be an array of integers"))?;
                    ensure!(
                        (1..=100).contains(&samples.len())
                            && samples.iter().all(|s| s.as_u64().is_some_and(|n| n <= 31)),
                        "waveform must contain 1 to 100 integers between 0 and 31"
                    );
                    Some(samples)
                }
            };
            let mut params = json!({
                "chat_id": chat_id,
                "file_path": file_path,
                "seconds": seconds,
                "kind": kind,
                "mime_type": optional_text(args, "mime_type")?,
                "caption": caption,
                "parse_mode": mode,
                "silent": crate::args::boolean(args, "silent", false)?,
                "no_webpage": crate::args::boolean(args, "no_webpage", false)?,
                "reply_to_message_id": optional_integer(args, "reply_to_message_id")?,
                "grouped_id": optional_integer(args, "grouped_id")?,
                "duration": optional_integer(args, "duration")?,
                "width": optional_integer(args, "width")?,
                "height": optional_integer(args, "height")?,
                "thumbnail_path": optional_text(args, "thumbnail_path")?,
                "title": optional_text(args, "title")?,
                "performer": optional_text(args, "performer")?,
                "sticker_alt": optional_text(args, "sticker_alt")?,
                "waveform": waveform,
            });
            if as_voice {
                params["as_voice"] = json!(true);
            }
            if as_video_note {
                params["as_video_note"] = json!(true);
            }
            if let Some(ents) = caption_entities {
                params["caption_entities"] = ents;
            }
            if let Some(name) = file_name {
                params["file_name"] = json!(name);
            }
            params
        }
        _ => bail!("Unknown timed secret-chat tool"),
    };
    with_account(params, args)
}

#[cfg(test)]
mod tests {
    use super::payload;
    use serde_json::json;

    #[test]
    fn validates_timed_send_using_legacy_seconds_parameter() {
        assert!(
            payload(
                "send_timed_secret_message",
                &json!({
                    "chat_id":7,"message":"test","ttl_seconds":1
                })
            )
            .is_err()
        );
        for seconds in [0, 604_801] {
            assert!(
                payload(
                    "send_timed_secret_message",
                    &json!({
                        "chat_id":7,"message":"test","seconds":seconds
                    })
                )
                .is_err()
            );
        }
        assert_eq!(
            payload(
                "send_timed_secret_message",
                &json!({
                    "chat_id":7,"message":"test","seconds":604800
                })
            )
            .ok(),
            Some(
                json!({"chat_id":7,"message":"test","seconds":604800,"parse_mode":null,"reply_to_message_id":null,"silent":false,"no_webpage":false}),
            )
        );
    }
}
