mod media_filter;
use super::helpers::*;
use media_filter::bounded_sender_media;
mod general;
#[path = "global.rs"]
mod global;
mod projection;
mod public_posts;
mod replies;
use crate::{args, backend::Telegram};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub async fn call(api: &dyn Telegram, name: &str, a: &Value) -> Option<Result<Value>> {
    match name {
        "get_messages"
        | "get_history"
        | "list_messages"
        | "get_message_context"
        | "get_pinned_messages"
        | "search_messages"
        | "search_global"
        | "search_posts"
        | "search_public_posts"
        | "get_message_views"
        | "inspect_message"
        | "inspect_messages"
        | "read_rich_message"
        | "get_media_info"
        | "get_media_details"
        | "list_disappearing_media"
        | "get_post_comments" => Some(run(api, name, a).await.map(|result| {
            let mut r = with_formatting(result);
            if name == "get_messages" && a.get("message_ids").is_some_and(|v| !v.is_null()) {
                return r;
            }
            if name != "get_message_context"
                && let Some(returned) = r["messages"].as_array().map(Vec::len)
            {
                let (key, default, max) = match name {
                    "search_global" => ("page_size", 20, 100),
                    "search_public_posts" | "search_posts" | "get_post_comments" => {
                        ("limit", 20, 100)
                    }
                    "get_messages" => ("page_size", 20, 200),
                    "get_history" => ("limit", 100, 200),
                    "inspect_messages" => ("limit", 10, 100),
                    _ => ("limit", 20, 200),
                };
                let requested = args::integer(a, key, default).unwrap_or(default);
                let effective = requested.min(max);
                if !r["metadata"].is_object() {
                    r["metadata"] = json!({});
                }
                r["metadata"]["requested_limit"] = json!(requested);
                r["metadata"]["effective_limit"] = json!(effective);
                r["metadata"]["limit_note"] = if effective < requested {
                    json!(format!("Requested {requested}; capped at {effective}"))
                } else {
                    Value::Null
                };
                r["metadata"]["has_more"] = json!(
                    r["has_more"]
                        .as_bool()
                        .unwrap_or(returned as i64 >= effective)
                );
            }
            r
        })),
        _ => None,
    }
}

fn with_formatting(mut result: Value) -> Value {
    projection::text(&mut result);
    describe_formatting(&mut result);
    if let Some(message) = result.get_mut("message").filter(|value| value.is_object()) {
        describe_formatting(message);
    }
    for key in ["messages", "fetched_messages", "comments"] {
        if let Some(messages) = result.get_mut(key).and_then(Value::as_array_mut) {
            for message in messages {
                describe_formatting(message);
                if let Some(parent) = message.get_mut("replied_message") {
                    describe_formatting(parent);
                }
            }
        }
    }
    result
}

fn describe_formatting(message: &mut Value) {
    // Media-only and rich-block results are not ordinary message records.
    if !message["message"].is_string() {
        return;
    }
    let kinds: std::collections::BTreeSet<_> = message["entities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entity| {
            Some(match entity["_"].as_str()? {
                "messageEntityBold" => "bold",
                "messageEntityItalic" => "italic",
                "messageEntityUnderline" => "underline",
                "messageEntityStrike" => "strikethrough",
                "messageEntitySpoiler" => "spoiler",
                "messageEntityCode" => "code",
                "messageEntityPre" => "pre",
                "messageEntityBlockquote" => "blockquote",
                "messageEntityTextUrl" => "text_url",
                "messageEntityCustomEmoji" => "custom_emoji",
                "messageEntityMention" => "mention",
                "messageEntityMentionName" => "mention_name",
                "messageEntityUrl" => "url",
                "messageEntityEmail" => "email",
                "messageEntityPhone" => "phone",
                "messageEntityHashtag" => "hashtag",
                "messageEntityBotCommand" => "bot_command",
                "messageEntityCashtag" => "cashtag",
                "messageEntityBankCard" => "bank_card",
                "messageEntityFormattedDate" => "formatted_date",
                "messageEntityDiffInsert" => "diff_insert",
                "messageEntityDiffReplace" => "diff_replace",
                "messageEntityDiffDelete" => "diff_delete",
                "messageEntityTonAddress" => "ton_address",
                "messageEntityUnknown" => "unknown",
                _ => return None,
            })
        })
        .collect();
    if !kinds.is_empty() {
        message["formatting"] = json!(kinds);
    }
}

async fn get_by_ids(api: &dyn Telegram, args: &Value) -> Result<Value> {
    ensure!(
        args.get("page").is_none() && args.get("page_size").is_none(),
        "message_ids cannot be combined with page or page_size"
    );
    let selected = args["message_ids"]
        .as_array()
        .context("message_ids must be an array")?;
    ensure!(
        (1..=200).contains(&selected.len()),
        "message_ids must contain 1 to 200 ids"
    );
    let mut seen = std::collections::BTreeSet::new();
    let mut ids = Vec::new();
    for value in selected {
        ensure!(
            value
                .as_str()
                .is_none_or(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())),
            "message_ids must contain positive integers or decimal strings"
        );
        let mid = id(&json!({"message_id":value}), "message_id")?;
        if seen.insert(mid) {
            ids.push(mid);
        }
    }
    let topic = args
        .get("topic_id")
        .filter(|v| !v.is_null())
        .map(|_| id(args, "topic_id"))
        .transpose()?;
    let peer = args::peer(api, args, "chat_id").await?;
    let expected = requested_peer(api, &peer).await?;
    if let Some(topic) = topic {
        ensure!(
            channel(&peer).is_some(),
            "topic_id requires a Telegram channel or supergroup"
        );
        if topic == 1 {
            general::verify_forum(api, &peer).await?;
        }
    }
    let mut permitted = std::collections::BTreeMap::new();
    for batch in ids.chunks(100) {
        let response = projection::link_page(message_batch(api, &peer, batch).await?);
        for message in result_messages(&response) {
            if matches!(message["_"].as_str(), Some("message" | "messageService"))
                && same_peer(&message["peer_id"], &expected)
                && topic.is_none_or(|topic| {
                    crate::tools::local::upstream_events::message_topic_id(&message, true)
                        == Some(topic)
                })
                && let Ok(mid) = id(&message, "id")
                && batch.contains(&mid)
            {
                permitted.entry(mid).or_insert(message);
            }
        }
    }
    let mut rows = Vec::new();
    let mut missing = Vec::new();
    for mid in ids {
        match permitted.remove(&mid) {
            Some(row) => rows.push(row),
            None => missing.push(mid),
        }
    }
    Ok(json!({"returned":rows.len(),"messages":rows,"missing_ids":missing}))
}

async fn run(api: &dyn Telegram, name: &str, a: &Value) -> Result<Value> {
    if name == "get_messages" && a.get("message_ids").is_some_and(|v| !v.is_null()) {
        return get_by_ids(api, a).await;
    }
    if name == "get_post_comments" {
        return post_comments(api, a).await;
    }
    if name == "search_global" {
        return global::global(api, a).await.map(projection::link_page);
    }
    if name == "search_public_posts" {
        return public_posts::search(api, a).await;
    }
    if name == "search_posts" {
        let n = args::limit(a, "limit", 20, 100)?;
        let mut req =
            json!({"offset_rate":0,"offset_peer":{"_":"inputPeerEmpty"},"offset_id":0,"limit":n});
        copy_optional(&mut req, a, &[("query", "query"), ("hashtag", "hashtag")]);
        ensure!(
            req["query"].as_str().is_some_and(|s| !s.is_empty())
                || req["hashtag"].as_str().is_some_and(|s| !s.is_empty()),
            "Provide query or hashtag"
        );
        return api
            .invoke("channels.searchPosts", req)
            .await
            .map(projection::link_page);
    }
    let bound = match name {
        "get_history" => args::limit(a, "limit", 100, 200)?,
        "get_messages" => args::limit(a, "page_size", 20, 200)?,
        "inspect_messages" => args::limit(a, "limit", 10, 100)?,
        _ => args::limit(a, "limit", 20, 200)?,
    };
    let page = args::integer(a, "page", 1)?;
    ensure!(page > 0, "page must be at least 1");
    let offset = (page - 1)
        .checked_mul(bound)
        .ok_or_else(|| anyhow::anyhow!("page offset is too large"))?;
    ensure!(
        offset <= 100000,
        "Paging beyond 100,000 records is unsupported; use date or search bounds"
    );
    let context = if name == "get_message_context" {
        {
            let context = args::integer(a, "context_size", 3)?;
            ensure!(
                (0..=100).contains(&context),
                "context_size must be between 0 and 100"
            );
            Some((id(a, "message_id")?, context))
        }
    } else {
        None
    };
    let date_from = date(a, "from_date", false)?;
    let date_to = date(a, "to_date", true)?;
    ensure!(
        date_to == 0 || date_from == 0 || date_from < date_to,
        "from_date must not be after to_date"
    );
    let filter = media_filter(a)?;
    let message_id = if matches!(
        name,
        "get_message_views"
            | "get_messages"
            | "get_history"
            | "list_messages"
            | "get_message_context"
            | "get_pinned_messages"
            | "search_messages"
            | "inspect_messages"
            | "list_disappearing_media"
    ) {
        None
    } else {
        Some(id(a, "message_id")?)
    };
    let views = if name == "get_message_views" {
        Some(ids(a, "message_ids")?)
    } else {
        None
    };
    let p = args::peer(api, a, "chat_id").await?;
    if let Some(ids) = views {
        return api
            .invoke(
                "messages.getMessagesViews",
                json!({"peer":p,"id":ids,"increment":false}),
            )
            .await;
    }
    if let Some(mid) = message_id {
        if name == "read_rich_message" {
            let expected = requested_peer(api, &p).await?;
            let response = api
                .invoke("messages.getRichMessage", json!({"peer":p,"id":mid}))
                .await?;
            return super::rich_quote::view(&projection::link_page(response), &expected, mid);
        }
        let (mut msg, chat_names, username) = fetch_context(api, &p, mid).await?;
        projection::link(&mut msg, username.as_deref());
        if matches!(name, "get_media_info" | "get_media_details") {
            let mut details = json!({"message_id":mid,"media":msg["media"],"grouped_id":msg["grouped_id"],"entities":msg["entities"]});
            if let Some(paid) = super::paid::paid_media_summary(&msg["media"]) {
                details["paid_media"] = paid;
            }
            if msg["rich_message"].is_object() {
                let rich_media = super::rich_quote::rich_media_summary(&msg["rich_message"]);
                details["has_rich_media"] = json!(!rich_media.is_empty());
                if !rich_media.is_empty() {
                    details["rich_media"] = json!(rich_media);
                }
            }
            copy_optional(
                &mut details,
                &msg,
                &[("message", "message"), ("permalink", "permalink")],
            );
            return Ok(details);
        }
        if name == "inspect_message" {
            let mut result = json!({"message":msg});
            if let Some(paid) = super::paid::paid_media_summary(&msg["media"]) {
                result["paid_media"] = paid;
            }
            let mut content = vec![];
            if args::boolean(a, "include_thumbnail", false)? {
                match super::media::call(api, "get_media_thumbnail", a)
                    .await
                    .context("Thumbnail route is unavailable")?
                {
                    Ok(preview) => {
                        content.extend(preview["content"].as_array().cloned().unwrap_or_default());
                        result["thumbnail"] = preview["metadata"].clone();
                    }
                    Err(_) => {
                        result["thumbnail_error"] =
                            json!("The media thumbnail could not be rendered")
                    }
                }
            }
            if args::boolean(a, "include_screen", false)? {
                match crate::tools::visual::call(api,"get_telegram_screen",&json!({"verified_chat_names":chat_names,"max_dimension":a.get("max_dimension").cloned().unwrap_or(json!(1568))})).await.context("Screen route is unavailable")? {
                    Ok(screen)=>{content.extend(screen["content"].as_array().cloned().unwrap_or_default());result["screen"]=screen.get("metadata").cloned().unwrap_or(screen);},
                    Err(_)=>result["screen_error"]=json!("A Telegram Desktop screen could not be captured"),
                }
            }
            if !content.is_empty() {
                result["content"] = json!(content);
            }
            return Ok(result);
        }
        return Ok(msg);
    }
    if name == "search_messages"
        && a["query"].as_str().unwrap_or("").is_empty()
        && a.get("from_user").is_some_and(|value| !value.is_null())
        && a["media_type"]
            .as_str()
            .is_some_and(|kind| !kind.is_empty())
    {
        if a.get("topic_id").is_some_and(|v| !v.is_null()) && id(a, "topic_id")? == 1 {
            general::verify_forum(api, &p).await?;
        }
        return bounded_sender_media(api, &p, a, bound, date_from, date_to).await;
    }
    let mut req = history_request(p.clone(), bound, 0, offset);
    let mut method = "messages.getHistory";
    if let Some((mid, context)) = context {
        req = history_request(p.clone(), context * 2 + 1, mid, -context - 1);
    }
    if name == "get_messages" {
        if let Some(before) = a.get("before_id").filter(|v| !v.is_null()) {
            let before_id = args::integer(&json!({"b": before}), "b", 0)?;
            ensure!(
                (0..=i64::from(i32::MAX)).contains(&before_id),
                "before_id must be 0..=i32::MAX"
            );
            req["offset_id"] = json!(before_id);
        }
        if let Some(after) = a.get("after_id").filter(|v| !v.is_null()) {
            let after_id = args::integer(&json!({"a": after}), "a", 0)?;
            ensure!(
                (0..=i64::from(i32::MAX)).contains(&after_id),
                "after_id must be 0..=i32::MAX"
            );
            req["min_id"] = json!(after_id);
        }
        if let Some(top) = a.get("top_message_id").filter(|v| !v.is_null()) {
            let top_id = args::integer(&json!({"t": top}), "t", 0)?;
            ensure!(
                (0..=i64::from(i32::MAX)).contains(&top_id),
                "top_message_id must be 0..=i32::MAX"
            );
            req["max_id"] = json!(top_id);
        }
    }
    if name == "inspect_messages" {
        let off = args::integer(a, "offset_id", 0)?;
        ensure!(
            (0..=i64::from(i32::MAX)).contains(&off),
            "offset_id must be between 0 and i32::MAX"
        );
        req["offset_id"] = json!(off);
    }
    let search = name == "search_messages"
        || name == "get_pinned_messages"
        || a["search_query"].as_str().is_some_and(|s| !s.is_empty())
        || date_from > 0
        || date_to > 0;
    if search {
        method = "messages.search";
        if let Some(object) = req.as_object_mut() {
            object.remove("offset_date");
        }
        req["q"] = a
            .get("query")
            .or_else(|| a.get("search_query"))
            .cloned()
            .unwrap_or(json!(""));
        req["filter"] = if name == "get_pinned_messages" {
            json!({"_":"inputMessagesFilterPinned"})
        } else {
            filter
        };
        req["min_date"] = json!(date_from);
        req["max_date"] = json!(date_to);
        if let Some(from) = a.get("from_user").filter(|v| !v.is_null()) {
            req["from_id"] = api.resolve_peer(from).await?;
        }
    }
    let requested_topic = a
        .get("topic_id")
        .filter(|v| !v.is_null())
        .map(|_| id(a, "topic_id"))
        .transpose()?;
    if let Some(topic) = requested_topic {
        if topic == 1
            && matches!(
                name,
                "get_messages" | "get_history" | "list_messages" | "search_messages"
            )
        {
            let result = general::read(api, method, req, offset, bound).await?;
            if name == "get_messages" {
                return Ok(
                    json!({"page":page,"offset":offset,"requested_limit":a.get("page_size").cloned().unwrap_or(json!(20)),"effective_limit":bound,"returned":result["messages"].as_array().map_or(0, Vec::len),"has_more":result["has_more"],"scan_limit_reached":result["scan_limit_reached"],"messages":result["messages"]}),
                );
            }
            return Ok(result);
        }
        if method == "messages.search" {
            req["top_msg_id"] = json!(topic);
        } else {
            method = "messages.getReplies";
            req["msg_id"] = json!(topic);
        }
    }
    let mut response = if bound > 100
        && matches!(
            method,
            "messages.getHistory" | "messages.search" | "messages.getReplies"
        ) {
        let mut chunk_req = req.clone();
        chunk_req["limit"] = json!(100);
        let first = projection::link_page(api.invoke(method, chunk_req.clone()).await?);
        let mut collected = result_messages(&first);
        let mut seen: std::collections::BTreeSet<i64> =
            collected.iter().filter_map(|m| m["id"].as_i64()).collect();
        let mut prev_len = collected.len();
        let mut prev_offset = chunk_req["offset_id"].as_i64().unwrap_or(0);
        let mut merged = first;
        while collected.len() < bound as usize && prev_len >= 100 {
            let next_offset = collected.last().and_then(|m| m["id"].as_i64()).unwrap_or(0);
            if next_offset <= 0 || next_offset == prev_offset {
                break;
            }
            prev_offset = next_offset;
            chunk_req["offset_id"] = json!(next_offset);
            chunk_req["add_offset"] = json!(0);
            chunk_req["limit"] = json!((bound as usize - collected.len()).min(100));
            let next = projection::link_page(api.invoke(method, chunk_req.clone()).await?);
            let batch = result_messages(&next);
            prev_len = batch.len();
            if batch.is_empty() {
                break;
            }
            for msg in batch {
                if let Some(mid) = msg["id"].as_i64() {
                    if seen.insert(mid) {
                        collected.push(msg);
                    }
                } else {
                    collected.push(msg);
                }
            }
            for key in ["chats", "users"] {
                if let (Some(dst), Some(src)) = (merged[key].as_array_mut(), next[key].as_array()) {
                    dst.extend(src.iter().cloned());
                }
            }
        }
        collected.truncate(bound as usize);
        merged["messages"] = json!(collected);
        merged
    } else {
        projection::link_page(api.invoke(method, req.clone()).await?)
    };
    if name == "get_message_context" {
        replies::expand(api, &p, &mut response, requested_topic).await?;
    }
    if name == "list_messages" && (date_from > 0 || date_to > 0) {
        let mut collected = Vec::new();
        let mut previous_offset = 0;
        let mut page_limit = req["limit"].as_i64().unwrap_or(bound).clamp(1, 100);
        for page_index in 0..20 {
            let batch = result_messages(&response);
            let mut oldest = 0;
            for message in &batch {
                let time = message["date"].as_i64().unwrap_or(0);
                oldest = if oldest == 0 { time } else { oldest.min(time) };
                if (date_from == 0 || time >= date_from) && (date_to == 0 || time < date_to) {
                    collected.push(message.clone());
                    if collected.len() >= bound as usize {
                        break;
                    }
                }
            }
            let page_limit_check = page_limit;
            if collected.len() >= bound as usize
                || batch.len() < page_limit_check as usize
                || (date_from > 0 && oldest < date_from)
            {
                break;
            }
            let next = batch
                .last()
                .and_then(|message| message["id"].as_i64())
                .unwrap_or(0);
            if next == 0 || next == previous_offset {
                break;
            }
            previous_offset = next;
            req["offset_id"] = json!(next);
            req["add_offset"] = json!(0);
            page_limit = (bound - collected.len() as i64).clamp(1, 100);
            req["limit"] = json!(page_limit);
            if page_index == 19 {
                response["scan_limit_reached"] = json!(true);
                break;
            }
            let next_page = projection::link_page(api.invoke(method, req.clone()).await?);
            for key in ["chats", "users"] {
                if let (Some(dst), Some(src)) =
                    (response[key].as_array_mut(), next_page[key].as_array())
                {
                    dst.extend(src.iter().cloned());
                }
            }
            response["messages"] = next_page["messages"].clone();
        }
        collected.truncate(bound as usize);
        response["messages"] = json!(collected);
    }
    if name == "list_disappearing_media" {
        return Ok(
            json!({"messages":result_messages(&response).into_iter().filter(|m|m["media"]["ttl_seconds"].as_i64().is_some_and(|ttl| ttl > 0)).collect::<Vec<_>>()}),
        );
    }
    if name == "get_messages" {
        let messages = result_messages(&response);
        let next_before_id = messages.last().and_then(|m| m["id"].as_i64());
        return Ok(
            json!({"page":page,"offset":offset,"requested_limit":a.get("page_size").cloned().unwrap_or(json!(20)),"effective_limit":bound,"returned":messages.len(),"has_more":messages.len()==bound as usize,"next_before_id":next_before_id,"messages":messages}),
        );
    }
    Ok(response)
}

async fn post_comments(api: &dyn Telegram, a: &Value) -> Result<Value> {
    let peer = args::peer(api, a, "chat_id").await?;
    let post_id = id(a, "message_id")?;
    let limit = args::limit(a, "limit", 20, 100)?;
    let offset_id = args::integer(a, "offset_id", 0)?;
    ensure!(
        (0..=i64::from(i32::MAX)).contains(&offset_id),
        "offset_id must be between 0 and i32::MAX"
    );
    let raw = api
        .invoke(
            "messages.getReplies",
            json!({
                "peer": peer,
                "msg_id": post_id,
                "offset_id": offset_id,
                "offset_date": 0,
                "add_offset": 0,
                "limit": limit,
                "max_id": 0,
                "min_id": 0,
                "hash": 0
            }),
        )
        .await
        .map_err(|err| {
            let text = err.to_string();
            if text.contains("MSG_ID_INVALID") {
                anyhow::anyhow!(
                    "Post not found or channel has no linked discussion group (MSG_ID_INVALID)"
                )
            } else {
                err
            }
        })?;
    // Sliced Telegram responses report the total result count, not the page size.
    let sliced = matches!(
        raw["_"].as_str(),
        Some("messages.channelMessages" | "messages.messagesSlice")
    );
    let total = raw["count"]
        .as_i64()
        .filter(|&n| sliced && (0..=i64::from(i32::MAX)).contains(&n));
    let exact = raw["inexact"].is_null() || raw["inexact"] == false;
    let mut linked = projection::link_page(raw);
    let comments = linked["messages"].as_array().cloned().unwrap_or_default();
    let count = comments.len();
    // offset_id pagination advances toward older IDs. Refuse a nonadvancing
    // cursor rather than suggesting that the caller repeat the same page.
    let cursor = comments
        .last()
        .and_then(|message| message["id"].as_i64())
        .filter(|&id| (1..=i64::from(i32::MAX)).contains(&id))
        .filter(|&id| offset_id == 0 || id < offset_id);
    let has_more = if sliced {
        // The total is not the number remaining on later pages. A valid
        // continuation may produce an empty final page when position is unknown.
        cursor.is_some()
            && (offset_id != 0 || !exact || total.is_none_or(|n| n as u64 > count as u64))
    } else if linked["_"] == "messages.messages" {
        false
    } else {
        count >= limit as usize
    };
    linked["post_id"] = json!(post_id);
    linked["comments"] = json!(comments);
    linked["count"] = json!(count);
    linked["total"] = json!(total);
    linked["has_more"] = json!(has_more);
    linked["next_offset_id"] = json!(cursor.filter(|_| has_more));
    linked["untrusted_content"] = json!(true);
    Ok(linked)
}
