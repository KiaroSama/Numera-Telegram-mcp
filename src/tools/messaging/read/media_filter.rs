use super::*;

pub(super) async fn bounded_sender_media(
    api: &dyn Telegram,
    peer: &Value,
    a: &Value,
    limit: i64,
    from_date: i64,
    to_date: i64,
) -> Result<Value> {
    let sender = api.resolve_peer(&a["from_user"]).await?;
    let expected_sender = requested_peer(api, &sender).await?;
    let expected_chat = requested_peer(api, peer).await?;
    let topic = a
        .get("topic_id")
        .filter(|v| !v.is_null())
        .map(|_| id(a, "topic_id"))
        .transpose()?;
    let kind = a["media_type"].as_str().unwrap_or("");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut collected = vec![];
    let mut scanned = 0usize;
    let mut offset = 0;
    let mut exhausted = false;
    let mut stalled = false;
    let mut own_peer = (sender["_"] == "inputPeerSelf").then(|| expected_sender.clone());
    'scan: while scanned < 2500 && collected.len() < limit as usize {
        let wanted = (2500 - scanned).min(100);
        let mut request = history_request(peer.clone(), wanted as i64, offset, 0);
        let method = if let Some(topic) = topic.filter(|topic| *topic != 1) {
            request["msg_id"] = json!(topic);
            "messages.getReplies"
        } else {
            "messages.getHistory"
        };
        let response = match tokio::time::timeout_at(deadline, api.invoke(method, request)).await {
            Ok(value) => projection::link_page(value?),
            Err(_) => break,
        };
        let messages = result_messages(&response);
        let count = messages.len();
        let mut next = offset;
        let before = scanned;
        for message in messages.into_iter().take(wanted) {
            scanned += 1;
            next = message["id"].as_i64().unwrap_or(next);
            if !same_peer(&message["peer_id"], &expected_chat) {
                continue;
            }
            let actual_topic =
                crate::tools::local::upstream_events::message_topic_id(&message, true);
            if topic.is_some_and(|topic| {
                actual_topic != Some(topic) && !(topic > 1 && message["id"].as_i64() == Some(topic))
            }) {
                continue;
            }
            let sent_by = message
                .get("from_id")
                .filter(|value| !value.is_null())
                .or_else(|| {
                    (!message["out"].as_bool().unwrap_or(false)).then_some(&message["peer_id"])
                });
            let implicit_self = if sent_by.is_none()
                && expected_sender["_"] == "peerUser"
                && message["out"].as_bool().unwrap_or(false)
            {
                if own_peer.is_none() {
                    // Resolve self only when an outgoing message omits its
                    // sender, and reuse it for numeric and username selectors.
                    own_peer = Some(
                        match tokio::time::timeout_at(
                            deadline,
                            requested_peer(api, &json!({"_":"inputPeerSelf"})),
                        )
                        .await
                        {
                            Ok(peer) => peer?,
                            Err(_) => break 'scan,
                        },
                    );
                }
                own_peer
                    .as_ref()
                    .is_some_and(|peer| same_peer(peer, &expected_sender))
            } else {
                false
            };
            if !implicit_self && !sent_by.is_some_and(|actual| same_peer(actual, &expected_sender))
            {
                continue;
            }
            let date = message["date"].as_i64().unwrap_or(0);
            if from_date > 0 && date < from_date {
                exhausted = true;
                break 'scan;
            }
            if to_date > 0 && date >= to_date {
                continue;
            }
            if matches_media(&message, kind) {
                collected.push(message);
                if collected.len() >= limit as usize {
                    break;
                }
            }
        }
        if count < wanted {
            exhausted = scanned - before == count;
            break;
        }
        if next <= 0 || next == offset {
            stalled = true;
            break;
        }
        offset = next;
    }
    Ok(
        json!({"messages":collected,"scanned":scanned,"scan_limit":2500,"exhausted":exhausted,"partial":stalled||!exhausted&&collected.len()<limit as usize,"effective_limit":limit,"requested_limit":a.get("limit").cloned().unwrap_or(json!(20))}),
    )
}
fn matches_media(message: &Value, kind: &str) -> bool {
    let media = &message["media"];
    let document = media.get("document").filter(|doc| doc["_"] == "document");
    let attributes = document.and_then(|d| d["attributes"].as_array());
    let has = |name: &str| attributes.is_some_and(|attrs| attrs.iter().any(|a| a["_"] == name));
    let audio = has("documentAttributeAudio");
    let video = has("documentAttributeVideo");
    let voice = attributes.is_some_and(|attrs| {
        attrs
            .iter()
            .any(|a| a["_"] == "documentAttributeAudio" && a["voice"].as_bool().unwrap_or(false))
    });
    let round = attributes.is_some_and(|attrs| {
        attrs.iter().any(|a| {
            a["_"] == "documentAttributeVideo" && a["round_message"].as_bool().unwrap_or(false)
        })
    });
    let rich_media = if message["rich_message"].is_object() {
        crate::tools::messaging::rich_quote::rich_media_summary(&message["rich_message"])
    } else {
        Vec::new()
    };
    let has_rich_kind = |wanted: &str| {
        rich_media
            .iter()
            .any(|item| item["kind"].as_str() == Some(wanted))
    };
    let photo =
        media["_"] == "messageMediaPhoto" || media.get("photo").is_some() || has_rich_kind("photo");
    match kind {
        "photos" => photo,
        "videos" => (video && !round) || has_rich_kind("video"),
        "media" => photo || (video && !round) || has_rich_kind("video"),
        "files" => {
            (document.is_some()
                && !audio
                && !video
                && !has("documentAttributeAnimated")
                && !has("documentAttributeSticker"))
                || has_rich_kind("document")
        }
        "music" => audio && !voice,
        "voice" => voice,
        "round_voice" => voice || round,
        "round_video" => round,
        "gifs" => has("documentAttributeAnimated"),
        "geo" => matches!(
            media["_"].as_str(),
            Some("messageMediaGeo" | "messageMediaGeoLive" | "messageMediaVenue")
        ),
        "contacts" => media["_"] == "messageMediaContact",
        "polls" => media["_"] == "messageMediaPoll",
        "phone_calls" => message["action"]["_"] == "messageActionPhoneCall",
        "chat_photos" => matches!(
            message["action"]["_"].as_str(),
            Some("messageActionChatEditPhoto" | "messageActionChatDeletePhoto")
        ),
        "pinned" => message["pinned"].as_bool().unwrap_or(false),
        "mentions" => message["mentioned"].as_bool().unwrap_or(false),
        "links" => {
            media["_"] == "messageMediaWebPage"
                || message["entities"].as_array().is_some_and(|entities| {
                    entities.iter().any(|e| {
                        matches!(
                            e["_"].as_str(),
                            Some("messageEntityUrl" | "messageEntityTextUrl")
                        )
                    })
                })
                || (message["rich_message"].is_object()
                    && crate::tools::messaging::rich_quote::rich_has_links(
                        &message["rich_message"],
                    ))
        }
        _ => false,
    }
}
