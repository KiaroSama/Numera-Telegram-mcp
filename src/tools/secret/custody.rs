use crate::backend::Telegram;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

pub const TOOL_NAMES: &[&str] = &[
    "configure_secret_backend",
    "get_secret_backend_status",
    "pause_secret_chat",
    "get_secret_pause_status",
    "check_secret_custody",
    "retire_paused_secret_chat_ingress",
    "resume_secret_chat",
    "retry_pending_secret_messages",
    "set_secret_accepting_requests",
    "list_secret_deliveries",
    "acknowledge_secret_delivery",
    "receive_secret_media",
    "inspect_secret_media",
    "transcribe_secret_voice",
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
    let mut payload = args
        .as_object()
        .cloned()
        .context("Tool arguments must be an object")?;
    match name {
        "configure_secret_backend" => validate_config(args)?,
        "set_secret_accepting_requests" => {
            ensure!(
                args.get("enabled").and_then(Value::as_bool).is_some(),
                "enabled must be a boolean"
            );
        }
        "get_secret_backend_status" | "check_secret_custody" => {
            if name == "check_secret_custody" && args.get("compact").is_some_and(|v| !v.is_null()) {
                let compact = crate::args::boolean(args, "compact", false)?;
                payload.insert("compact".into(), json!(compact));
            }
        }
        "retire_paused_secret_chat_ingress" => {
            let id = super::secret_id(args, "secret_chat_id")?;
            let confirm = super::secret_id(args, "confirm_chat_id")?;
            ensure!(
                confirm == id,
                "confirm_chat_id must match secret_chat_id before retiring paused ingress rows"
            );
            payload.insert("secret_chat_id".into(), json!(id));
            payload.insert("chat_id".into(), json!(id));
            payload.insert("confirm_chat_id".into(), json!(confirm));
        }
        _ => {
            let id = super::secret_id(args, "secret_chat_id")?;
            payload.insert("secret_chat_id".into(), json!(id));
            payload.insert("chat_id".into(), json!(id));
        }
    }
    match name {
        "list_secret_deliveries" => {
            payload.insert(
                "limit".into(),
                json!(bounded_int(args, "limit", 1, 100, Some(50))?),
            );
            payload.insert(
                "offset".into(),
                json!(bounded_int(args, "offset", 0, 4096, Some(0))?),
            );
        }
        "acknowledge_secret_delivery" => {
            bounded_int(args, "seq_no", 0, i64::from(i32::MAX), None)?;
        }
        "receive_secret_media" => {
            let msg_id = message_id_int(args, "message_id")?;
            payload.insert("message_id".into(), json!(msg_id));
            payload.insert("message_id_str".into(), json!(msg_id.to_string()));
            let max_bytes = bounded_int(args, "max_bytes", 1, 64 * 1024 * 1024, None)?;
            payload.insert("max_bytes".into(), json!(max_bytes));
            let honour = crate::args::boolean(args, "honour_sender_restriction", false)?;
            payload.insert("honour_sender_restriction".into(), json!(honour));
        }
        "inspect_secret_media" => {
            let msg_id = message_id_int(args, "message_id")?;
            payload.insert("message_id".into(), json!(msg_id));
            payload.insert("message_id_str".into(), json!(msg_id.to_string()));
            let max_bytes = bounded_int(
                args,
                "max_bytes",
                1,
                64 * 1024 * 1024,
                Some(25 * 1024 * 1024),
            )?;
            payload.insert("max_bytes".into(), json!(max_bytes));
            let count = bounded_int(args, "count", 1, 12, Some(4))?;
            payload.insert("count".into(), json!(count));
            let max_dim = bounded_int(args, "max_dimension", 64, 2048, Some(1568))?;
            payload.insert("max_dimension".into(), json!(max_dim));
            let honour = crate::args::boolean(args, "honour_sender_restriction", false)?;
            payload.insert("honour_sender_restriction".into(), json!(honour));
        }
        "transcribe_secret_voice" => {
            let msg_id = message_id_int(args, "message_id")?;
            payload.insert("message_id".into(), json!(msg_id));
            payload.insert("message_id_str".into(), json!(msg_id.to_string()));
            let max_bytes = bounded_int(
                args,
                "max_bytes",
                1,
                64 * 1024 * 1024,
                Some(25 * 1024 * 1024),
            )?;
            payload.insert("max_bytes".into(), json!(max_bytes));
            let honour = crate::args::boolean(args, "honour_sender_restriction", false)?;
            payload.insert("honour_sender_restriction".into(), json!(honour));
        }
        _ => {}
    }
    Ok(Value::Object(payload))
}

fn bounded_int(args: &Value, key: &str, min: i64, max: i64, default: Option<i64>) -> Result<i64> {
    let value = match args.get(key).filter(|v| !v.is_null()) {
        None => default,
        Some(value) => value.as_i64(),
    };
    value
        .filter(|value| (min..=max).contains(value))
        .with_context(|| format!("{key} must be an integer from {min} to {max}"))
}

fn message_id_int(args: &Value, key: &str) -> Result<i64> {
    args.get(key)
        .filter(|v| !v.is_null())
        .and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_str()?.trim().parse::<i64>().ok())
        })
        .with_context(|| format!("{key} must be an integer or decimal string"))
}

fn validate_config(args: &Value) -> Result<()> {
    let ints = [
        ("records", 4096, true),
        ("bytes", 64 * 1024 * 1024, true),
        ("chats", 64, false),
        ("frame_bytes", 1024 * 1024, false),
        ("tasks", 64, false),
    ];
    let numbers = [
        ("age_seconds", 2_592_000.0, true),
        ("operation_seconds", 60.0, false),
    ];
    let mode = args["mode"].as_str().unwrap_or("ingress");
    match mode {
        "ingress" | "strong" | "normal" => ensure!(
            ints.iter().all(|(key, _, _)| args[*key].is_null())
                && numbers.iter().all(|(key, _, _)| args[*key].is_null()),
            "ingress/strong/normal mode does not take custody budgets"
        ),
        "bounded" => {
            bail!(
                "The native backend cannot switch to bounded custody; strong ingress remains active"
            );
        }
        _ => bail!("mode must be ingress, strong, or normal"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::payload;
    use serde_json::json;

    #[test]
    fn set_secret_accepting_requests_requires_boolean_enabled() {
        assert_eq!(
            payload("set_secret_accepting_requests", &json!({"enabled": true})).ok(),
            Some(json!({"enabled": true}))
        );
        assert!(payload("set_secret_accepting_requests", &json!({})).is_err());
        assert!(payload("set_secret_accepting_requests", &json!({"enabled": "yes"})).is_err());
    }

    #[test]
    fn retry_pending_secret_messages_requires_valid_secret_chat_id() {
        assert_eq!(
            payload(
                "retry_pending_secret_messages",
                &json!({"secret_chat_id": 42})
            )
            .ok(),
            Some(json!({"secret_chat_id": 42, "chat_id": 42}))
        );
        assert!(payload("retry_pending_secret_messages", &json!({})).is_err());
        assert!(
            payload(
                "retry_pending_secret_messages",
                &json!({"secret_chat_id": 0})
            )
            .is_err()
        );
    }

    #[test]
    fn receive_secret_media_accepts_full_precision_decimal_string_message_id() {
        let out = payload(
            "receive_secret_media",
            &json!({
                "secret_chat_id": 42,
                "message_id": "-837796895516704230",
                "max_bytes": 1024,
            }),
        )
        .unwrap();
        assert_eq!(out["message_id"], -837_796_895_516_704_230_i64);
        assert_eq!(out["message_id_str"], "-837796895516704230");
        assert_eq!(out["max_bytes"], 1024);
        assert_eq!(out["honour_sender_restriction"], false);
        let strict = payload(
            "receive_secret_media",
            &json!({
                "secret_chat_id": 42,
                "message_id": "-837796895516704230",
                "max_bytes": 1024,
                "honour_sender_restriction": true,
            }),
        )
        .unwrap();
        assert_eq!(strict["honour_sender_restriction"], true);
    }
}
