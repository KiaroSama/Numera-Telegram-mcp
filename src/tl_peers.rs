//! Pure leaf helpers for TL peer identities, message metadata, and canonical JSON.
//!
//! Deliberately depends only on `anyhow` and `serde_json` so lower layers
//! (`backend`, `secret`, `state`) never need to import upward from `server` or `tools`.

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value};

/// Parses a JSON integer or decimal integer string as `i64`.
pub fn json_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

/// Parses a strictly positive JSON integer or decimal integer string as `i64`.
pub fn positive_i64(value: &Value) -> Option<i64> {
    json_i64(value).filter(|&id| id > 0)
}

/// Returns the TL constructor name stored under `"_"`, if present.
pub fn tl_kind(value: &Value) -> Option<&str> {
    value.get("_").and_then(Value::as_str)
}

/// Maps a TL peer object (`inputPeer*` or `peer*`) to its marked decimal ID string.
pub fn marked_peer(peer: &Value) -> Option<String> {
    let integer = |k: &str| positive_i64(&peer[k]);
    match tl_kind(peer)? {
        "inputPeerUser" | "peerUser" => Some(integer("user_id")?.to_string()),
        "inputPeerChat" | "peerChat" => Some((-integer("chat_id")?).to_string()),
        "inputPeerChannel" | "peerChannel" => (-1_000_000_000_000i64)
            .checked_sub(integer("channel_id")?)
            .map(|id| id.to_string()),
        _ => None,
    }
}

/// Maps a TL user, chat, channel, dialog, or message row to its marked peer identity.
pub fn row_identity(row: &Value) -> Option<String> {
    let id = || positive_i64(&row["id"]);
    match tl_kind(row).unwrap_or_default() {
        "user" | "userEmpty" => Some(id()?.to_string()),
        "chat" | "chatForbidden" | "chatEmpty" => Some((-id()?).to_string()),
        "channel" | "channelForbidden" | "community" | "communityForbidden" => {
            (-1_000_000_000_000i64)
                .checked_sub(id()?)
                .map(|id| id.to_string())
        }
        "dialog" | "savedDialog" | "monoForumDialog" => marked_peer(&row["peer"]),
        "message" | "messageService" => marked_peer(&row["peer_id"]),
        _ => None,
    }
}

/// Converts a resolved `inputPeerChannel` into an `inputChannel`.
pub fn channel(peer: &Value) -> Result<Value> {
    if tl_kind(peer) != Some("inputPeerChannel") {
        bail!("Select a channel or supergroup");
    }
    Ok(serde_json::json!({
        "_": "inputChannel",
        "channel_id": peer["channel_id"],
        "access_hash": peer["access_hash"]
    }))
}

/// Converts a resolved `inputPeerUser` or `inputPeerSelf` into an `inputUser`.
pub fn input_user(peer: &Value) -> Result<Value> {
    match tl_kind(peer) {
        Some("inputPeerSelf") => Ok(serde_json::json!({"_": "inputUserSelf"})),
        Some("inputPeerUser") => Ok(serde_json::json!({
            "_": "inputUser",
            "user_id": peer["user_id"],
            "access_hash": peer["access_hash"]
        })),
        _ => bail!("Select a user"),
    }
}

/// Extracts the forum topic ID from a TL message's `reply_to` object.
pub fn message_topic_id(message: &Value) -> Option<i64> {
    let reply = message.get("reply_to")?;
    if reply["forum_topic"].as_bool() != Some(true) {
        return None;
    }
    json_i64(&reply["reply_to_top_id"]).or_else(|| json_i64(&reply["reply_to_msg_id"]))
}

/// Extracts the direct reply target message ID from a TL message's `reply_to` object.
pub fn message_reply_id(message: &Value) -> Option<i64> {
    let reply = message.get("reply_to")?;
    json_i64(&reply["reply_to_msg_id"]).filter(|&id| id > 0)
}

/// Recursively sorts JSON object keys for deterministic canonical serialization.
pub fn canonical_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by_key(|(k, _)| k.as_str());
            let mut out = Map::with_capacity(entries.len());
            for (k, v) in entries {
                out.insert(k.clone(), canonical_json(v));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}

/// Validates a canonical account label (`1..=64` ASCII alphanumeric, `_`, or `-`).
pub fn validate_account_label(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        bail!("Account label must contain 1-64 ASCII letters, digits, underscores or hyphens");
    }
    Ok(())
}

/// Helper wrapper for call sites that require a `Result<String>` from `marked_peer`.
pub fn marked_peer_required(peer: &Value) -> Result<String> {
    marked_peer(peer).context("The selected peer cannot be used as an incoming private chat target")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn marked_peer_guards_zero_and_overflow_and_handles_all_kinds() {
        assert_eq!(
            marked_peer(&json!({"_": "inputPeerUser", "user_id": "42"})),
            Some("42".into())
        );
        assert_eq!(
            marked_peer(&json!({"_": "peerChat", "chat_id": 7})),
            Some("-7".into())
        );
        assert_eq!(
            marked_peer(&json!({"_": "inputPeerChannel", "channel_id": "123"})),
            Some("-1000000000123".into())
        );
        assert_eq!(
            marked_peer(&json!({"_": "inputPeerUser", "user_id": 0})),
            None
        );
        assert_eq!(
            marked_peer(&json!({"_": "inputPeerChannel", "channel_id": i64::MAX})),
            None
        );
    }

    #[test]
    fn json_i64_and_canonical_json_behave_deterministically() {
        assert_eq!(json_i64(&json!(15)), Some(15));
        assert_eq!(json_i64(&json!(" 99 ")), Some(99));
        assert_eq!(json_i64(&json!("nope")), None);
        assert_eq!(positive_i64(&json!(0)), None);
        assert_eq!(positive_i64(&json!(5)), Some(5));
        let canon = canonical_json(&json!({"b": 1, "a": {"z": 2, "y": 3}}));
        let keys: Vec<_> = canon.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, vec!["a", "b"]);
        let inner: Vec<_> = canon["a"].as_object().unwrap().keys().cloned().collect();
        assert_eq!(inner, vec!["y", "z"]);
    }
}
