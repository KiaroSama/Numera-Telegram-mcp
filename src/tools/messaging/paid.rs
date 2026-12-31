mod media;
use super::helpers::*;
use super::media::downloads::{declared_size, destination_in, download_location};
use crate::{args, backend::Telegram, permalinks, state::State};
use anyhow::{Context, Result, anyhow, bail, ensure};
pub use media::buy_with_state;
use media::inspect_paid_media;
pub(crate) use media::{paid_media_summary, unwrap_paid_media};
use serde_json::{Value, json};
use url::Url;

fn long_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|s| s.parse::<i64>().ok()))
}

fn kind(v: &Value) -> &str {
    v.get("_").and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn apply_allow_paid_stars(request: &mut Value, a: &Value) -> Result<Option<i64>> {
    let Some(raw) = a.get("allow_paid_stars").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let stars = raw
        .as_i64()
        .or_else(|| raw.as_str().and_then(|s| s.parse::<i64>().ok()))
        .context("allow_paid_stars must be an integer")?;
    ensure!(stars > 0, "allow_paid_stars must be a positive integer");
    request["allow_paid_stars"] = json!(stars.to_string());
    Ok(Some(stars))
}

pub(crate) fn format_paid_send_error(error: anyhow::Error) -> anyhow::Error {
    let text = error.to_string();
    if let Some(pos) = text.find("ALLOW_PAYMENT_REQUIRED_") {
        let rest = &text[pos + "ALLOW_PAYMENT_REQUIRED_".len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(stars) = digits.parse::<i64>()
            && stars > 0
        {
            return anyhow!(
                "Sending to this chat requires {stars} Telegram Stars per message ({text}). Re-run with allow_paid_stars={stars} to request Safeguard approval."
            );
        }
    }
    error
}

pub fn parse_message_link(raw: &str) -> Result<(Value, i64)> {
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "message_link must not be empty");
    let normalized = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = Url::parse(&normalized).context("message_link must be a valid Telegram URL")?;
    let host = parsed
        .host_str()
        .context("message_link must include a Telegram host")?;
    ensure!(
        permalinks::is_recognized_link_host(host, None),
        "message_link host is not a recognized Telegram link domain"
    );
    let mut segments: Vec<&str> = parsed
        .path_segments()
        .context("message_link has no path")?
        .filter(|s| !s.is_empty())
        .collect();
    if segments.first() == Some(&"c") {
        ensure!(
            segments.len() == 3 || segments.len() == 4,
            "Private channel message links must match /c/<channel_id>/<message_id>"
        );
        let chan_id: i64 = segments[1]
            .parse()
            .context("Channel id in message_link must be a positive integer")?;
        ensure!(chan_id > 0, "Channel id in message_link must be positive");
        let msg_id: i64 = segments
            .last()
            .context("Missing message id in message_link")?
            .parse()
            .context("Message id in message_link must be a positive 32-bit integer")?;
        ensure!(
            (1..=i32::MAX as i64).contains(&msg_id),
            "Message id in message_link must be a positive 32-bit integer"
        );
        let marked = (-1_000_000_000_000i64)
            .checked_sub(chan_id)
            .filter(|_| chan_id > 0 && chan_id < 1_000_000_000_000)
            .context("Channel id in message_link is out of range")?;
        return Ok((json!(marked), msg_id));
    }
    if segments.first() == Some(&"s") {
        segments.remove(0);
    }
    ensure!(
        segments.len() == 2 || segments.len() == 3,
        "Public message links must match /<username>/<message_id>"
    );
    let username = permalinks::normalize_public_username(segments[0], None)
        .context("message_link does not contain a valid Telegram username")?;
    let msg_id: i64 = segments
        .last()
        .context("Missing message id in message_link")?
        .parse()
        .context("Message id in message_link must be a positive 32-bit integer")?;
    ensure!(
        (1..=i32::MAX as i64).contains(&msg_id),
        "Message id in message_link must be a positive 32-bit integer"
    );
    Ok((json!(format!("@{username}")), msg_id))
}

pub(crate) fn message_link_peer(raw: &str) -> Result<Value> {
    parse_message_link(raw).map(|(peer, _)| peer)
}

async fn resolve_message_target(api: &dyn Telegram, a: &Value) -> Result<(Value, i64, Value)> {
    let has_link = a
        .get("message_link")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let has_chat = a.get("chat_id").is_some_and(|v| !v.is_null());
    let has_mid = a.get("message_id").is_some_and(|v| !v.is_null());
    if has_link {
        ensure!(
            !has_chat && !has_mid,
            "Pass either message_link or chat_id + message_id, not both"
        );
        let link = args::text(a, "message_link")?;
        let (peer_input, mid) = parse_message_link(link)?;
        let resolved = api.resolve_peer(&peer_input).await?;
        return Ok((resolved, mid, peer_input));
    }
    ensure!(
        has_chat && has_mid,
        "Pass message_link or both chat_id and message_id"
    );
    let p = args::peer(api, a, "chat_id").await?;
    let mid = id(a, "message_id")?;
    Ok((p, mid, a["chat_id"].clone()))
}

async fn stars_balance(api: &dyn Telegram) -> Result<Value> {
    let status = api
        .invoke(
            "payments.getStarsStatus",
            json!({"peer": {"_": "inputPeerSelf"}}),
        )
        .await?;
    let amount = long_i64(&status["balance"]["amount"]).unwrap_or(0);
    let nanos = status["balance"]["nanos"].as_i64().unwrap_or(0);
    Ok(json!({"amount": amount, "nanos": nanos}))
}

pub(super) async fn paid_message_requirement(api: &dyn Telegram, a: &Value) -> Result<Value> {
    let include_balance = args::boolean(a, "include_balance", false)?;
    let p = args::peer(api, a, "chat_id").await?;
    let mut out = match kind(&p) {
        "inputPeerSelf" => json!({
            "chat_id": a["chat_id"],
            "peer_type": "self",
            "requires_paid_stars": false,
            "stars_amount": 0,
            "entity_stars_amount": 0,
            "exempt": false,
        }),
        "inputPeerChat" => json!({
            "chat_id": a["chat_id"],
            "peer_type": "group",
            "requires_paid_stars": false,
            "stars_amount": 0,
            "entity_stars_amount": 0,
            "exempt": false,
        }),
        "inputPeerUser" => {
            let input_user = json!({
                "_": "inputUser",
                "user_id": p["user_id"],
                "access_hash": p["access_hash"],
            });
            let full = api
                .invoke("users.getFullUser", json!({"id": input_user}))
                .await?;
            let settings = api
                .invoke("messages.getPeerSettings", json!({"peer": p}))
                .await
                .ok();
            let user_row = full["users"]
                .as_array()
                .and_then(|rows| {
                    rows.iter()
                        .find(|u| long_i64(&u["id"]) == long_i64(&p["user_id"]))
                })
                .cloned()
                .unwrap_or(Value::Null);
            let entity_stars = long_i64(&user_row["send_paid_messages_stars"])
                .unwrap_or(0)
                .max(0);
            let full_stars = long_i64(&full["full_user"]["send_paid_messages_stars"]);
            let charge_stars = settings
                .as_ref()
                .and_then(|s| long_i64(&s["settings"]["charge_paid_message_stars"]));
            let effective = charge_stars.or(full_stars).unwrap_or(0).max(0);
            json!({
                "chat_id": a["chat_id"],
                "peer_type": "user",
                "requires_paid_stars": effective > 0,
                "stars_amount": effective,
                "entity_stars_amount": entity_stars,
                "exempt": entity_stars > 0 && effective == 0,
            })
        }
        "inputPeerChannel" => {
            let input_channel = json!({
                "_": "inputChannel",
                "channel_id": p["channel_id"],
                "access_hash": p["access_hash"],
            });
            let full = api
                .invoke("channels.getFullChannel", json!({"channel": input_channel}))
                .await?;
            let chat_row = full["chats"]
                .as_array()
                .and_then(|rows| {
                    rows.iter()
                        .find(|c| long_i64(&c["id"]) == long_i64(&p["channel_id"]))
                })
                .cloned()
                .unwrap_or(Value::Null);
            let entity_stars = long_i64(&chat_row["send_paid_messages_stars"])
                .unwrap_or(0)
                .max(0);
            let full_stars = long_i64(&full["full_chat"]["send_paid_messages_stars"]);
            let effective = full_stars.or(Some(entity_stars)).unwrap_or(0).max(0);
            let peer_type = if chat_row["monoforum"] == true {
                "monoforum"
            } else if chat_row["megagroup"] == true {
                "supergroup"
            } else {
                "channel"
            };
            json!({
                "chat_id": a["chat_id"],
                "peer_type": peer_type,
                "requires_paid_stars": effective > 0,
                "stars_amount": effective,
                "entity_stars_amount": entity_stars,
                "exempt": entity_stars > 0 && effective == 0,
                "paid_messages_available": full["full_chat"]["paid_messages_available"] == true,
                "broadcast_messages_allowed": chat_row["broadcast_messages_allowed"] == true,
                "linked_monoforum_id": chat_row["linked_monoforum_id"],
            })
        }
        other => bail!("Unsupported peer type for paid message check: {other}"),
    };
    if include_balance {
        out["stars_balance"] = stars_balance(api).await?;
    }
    out["untrusted_content"] = json!(true);
    Ok(out)
}

pub async fn call(api: &dyn Telegram, name: &str, a: &Value) -> Option<Result<Value>> {
    match name {
        "get_paid_message_requirement" => Some(paid_message_requirement(api, a).await),
        "inspect_paid_media" => Some(inspect_paid_media(api, a).await),
        "buy_paid_media" => Some(
            async {
                let state = State::global()?;
                buy_with_state(api, &state, a).await
            }
            .await,
        ),
        _ => None,
    }
}
