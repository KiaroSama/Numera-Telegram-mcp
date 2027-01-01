use super::common::*;
use crate::{args as a, backend::Telegram};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    sync::{LazyLock, Mutex},
    time::Duration,
};
use tokio::time::Instant;

pub async fn call(api: &dyn Telegram, name: &str, args: &Value) -> Option<Result<Value>> {
    if !matches!(
        name,
        "list_saved_dialogs"
            | "get_saved_history"
            | "list_saved_tags"
            | "name_saved_tag"
            | "list_quick_replies"
            | "send_quick_reply"
            | "add_quick_reply"
            | "read_quick_reply"
            | "edit_quick_reply"
            | "rename_quick_reply"
            | "delete_quick_reply"
            | "inspect_sticker_set"
            | "suggest_sticker_set_name"
            | "add_sticker_to_set"
            | "remove_sticker_from_set"
            | "move_sticker_in_set"
            | "install_sticker_set"
            | "uninstall_sticker_set"
            | "get_sticker_sets"
            | "list_saved_gifs"
            | "save_gif"
            | "unsave_gif"
            | "get_gif_search"
            | "send_gif"
            | "open_mini_app"
            | "translate"
            | "get_stars_receipt"
            | "list_message_effects"
            | "get_message_effect"
    ) {
        return None;
    }
    Some(match name {
        "get_gif_search" | "send_gif" => gif(api, name, args).await,
        "open_mini_app" => mini_app(api, args).await,
        "translate" => translate(api, args).await,
        "get_stars_receipt" => stars(api, args).await,
        "list_message_effects" | "get_message_effect" => super::effects::run(api, name, args).await,
        _ => run(api, name, args).await,
    })
}
fn sticker_ref(args: &Value) -> Result<Value> {
    if let Some(s) = args
        .get("short_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Ok(json!({"_":"inputStickerSetShortName","short_name":s}));
    }
    let sid = positive(a::required(args, "set_id")?)?;
    let hash = id(a::required(args, "access_hash")?)?;
    Ok(json!({"_":"inputStickerSetID","id":sid.to_string(),"access_hash":hash.to_string()}))
}
async fn replies(api: &dyn Telegram) -> Result<Value> {
    api.invoke("messages.getQuickReplies", json!({"hash":0}))
        .await
}
async fn find_reply(api: &dyn Telegram, sid: i64) -> Result<Value> {
    let r = replies(api).await?;
    r["quick_replies"]
        .as_array()
        .and_then(|v| v.iter().find(|v| id(&v["shortcut_id"]).ok() == Some(sid)))
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Shortcut not found; use list_quick_replies"))
}
async fn reply_messages(api: &dyn Telegram, sid: i64) -> Result<Value> {
    api.invoke(
        "messages.getQuickReplyMessages",
        json!({"shortcut_id":sid,"hash":0}),
    )
    .await
}
async fn run(api: &dyn Telegram, name: &str, args: &Value) -> Result<Value> {
    match name {
        "list_saved_dialogs"=>api.invoke("messages.getSavedDialogs",json!({"offset_date":0,"offset_id":0,"offset_peer":{"_":"inputPeerSelf"},"limit":a::limit(args,"limit",50,100)?,"hash":0})).await,
        "get_saved_history"=>api.invoke("messages.getSavedHistory",json!({"peer":a::peer(api,args,"peer_id").await?,"offset_id":0,"offset_date":0,"add_offset":0,"limit":a::limit(args,"limit",30,100)?,"max_id":0,"min_id":0,"hash":0})).await,
        "list_saved_tags"=>api.invoke("messages.getSavedReactionTags",json!({"hash":0})).await,
        "name_saved_tag"=>{let mut p=json!({"reaction":reaction(args,false)?});if let Some(title)=args.get("title").and_then(Value::as_str).filter(|s|!s.is_empty()){p["title"]=json!(title);}api.invoke("messages.updateSavedReactionTag",p).await},
        "list_quick_replies"=>replies(api).await,
        "read_quick_reply"=>reply_messages(api,positive(a::required(args,"shortcut_id")?)?).await,
        "add_quick_reply"=>{
            let s=a::text(args,"shortcut")?.trim().trim_start_matches('/');nonempty(s,32,"Shortcut")?;
            let body=a::text(args,"text")?;nonempty(body,4096,"Quick reply text")?;
            let before=replies(api).await?;
            let exists=before["quick_replies"].as_array().is_some_and(|r|r.iter().any(|r|r["shortcut"]==s));
            let mut p=json!({"peer":{"_":"inputPeerSelf"},"message":body,"random_id":a::random_id(),"quick_reply_shortcut":{"_":"inputQuickReplyShortcut","shortcut":s}});
            if let Some(e)=args.get("entities").filter(|v|!v.is_null()) {p["entities"]=super::common::entities(api,e,body).await?;}
            let sent=api.invoke("messages.sendMessage",p).await?;
            let mut output=json!({"created":!exists,"shortcut":s,"updates":sent});
            match replies(api).await {
                Ok(catalogue)=>output["catalogue"]=catalogue,
                Err(_)=>output["warning"]=json!("Quick reply was saved, but catalogue refresh failed. Do not repeat the add; use list_quick_replies."),
            }
            Ok(output)
        }
        "edit_quick_reply"=>{
            let sid=positive(a::required(args,"shortcut_id")?)?;let mid=positive(a::required(args,"message_id")?)?;
            let held=reply_messages(api,sid).await?;
            ensure!(held["messages"].as_array().is_some_and(|v|v.iter().any(|v|id(&v["id"]).ok()==Some(mid))),"Message does not belong to this shortcut; use read_quick_reply");
            let body=a::text(args,"message")?;nonempty(body,4096,"Message")?;
            let mut p=json!({"peer":{"_":"inputPeerSelf"},"id":mid,"message":body,"quick_reply_shortcut_id":sid});
            if let Some(e)=args.get("entities").filter(|v|!v.is_null()) {p["entities"]=super::common::entities(api,e,body).await?;}
            api.invoke("messages.editMessage",p).await
        }
        "rename_quick_reply"=>{
            let sid=positive(a::required(args,"shortcut_id")?)?;let s=a::text(args,"shortcut")?.trim().trim_start_matches('/');nonempty(s,32,"Shortcut")?;
            find_reply(api,sid).await?;
            api.invoke("messages.editQuickReplyShortcut",json!({"shortcut_id":sid,"shortcut":s})).await
        }
        "delete_quick_reply"=>{
            let sid=positive(a::required(args,"shortcut_id")?)?;find_reply(api,sid).await?;
            if let Some(v)=args.get("message_ids").filter(|v|!v.is_null()) {
                let wanted=ids(v,100)?;unique(&wanted)?;
                let held=reply_messages(api,sid).await?;
                ensure!(wanted.iter().all(|mid|held["messages"].as_array().is_some_and(|v|v.iter().any(|v|id(&v["id"]).ok()==Some(*mid)))),"Some IDs do not belong to this shortcut");
                api.invoke("messages.deleteQuickReplyMessages",json!({"shortcut_id":sid,"id":wanted})).await
            }else{api.invoke("messages.deleteQuickReplyShortcut",json!({"shortcut_id":sid})).await}
        }
        "send_quick_reply"=>{
            let sid=positive(a::required(args,"shortcut_id")?)?;
            let wanted=if let Some(v)=args.get("message_ids").filter(|v|!v.is_null()){ids(v,100)?}else{
                let r=reply_messages(api,sid).await?;
                r["messages"].as_array().map(|v|v.iter().filter_map(|v|id(&v["id"]).ok()).collect()).unwrap_or_default()
            };ensure!(!wanted.is_empty(),"Shortcut contains no messages");unique(&wanted)?;
            let random:Vec<_>=wanted.iter().map(|_|a::random_id()).collect();
            api.invoke("messages.sendQuickReplyMessages",json!({"peer":a::peer(api,args,"chat_id").await?,"shortcut_id":sid,"id":wanted,"random_id":random})).await
        }
        "inspect_sticker_set"=>{
            let result=api.invoke("messages.getStickerSet",json!({"stickerset":sticker_ref(args)?,"hash":0})).await?;
            super::sticker_refs::remember(api,&result)?;Ok(result)
        },
        "suggest_sticker_set_name"=>{
            let title=a::text(args,"title")?;nonempty(title,64,"Sticker set title")?;
            let result=api.invoke("stickers.suggestShortName",json!({"title":title})).await?;
            let name=result["short_name"].as_str().ok_or_else(||anyhow::anyhow!("Telegram returned no sticker-set name"))?;
            let available=api.invoke("stickers.checkShortName",json!({"short_name":name})).await?;
            Ok(json!({"short_name":name,"available":available}))
        }
        "add_sticker_to_set"=>{
            let r=sticker_ref(args)?;let emoji=a::text(args,"emoji")?;nonempty(emoji,64,"Sticker emoji")?;
            if let Some(expected)=args.get("expected_count").filter(|v|!v.is_null()){
                let current=api.invoke("messages.getStickerSet",json!({"stickerset":r,"hash":0})).await?;
                ensure!(id(expected)?==id(&current["set"]["count"])?,"Sticker-set count changed; inspect the set before adding");
            }
            api.invoke("stickers.addStickerToSet",json!({"stickerset":r,"sticker":{"_":"inputStickerSetItem","document":super::sticker_refs::resolve(api,args).await?,"emoji":emoji}})).await
        }
        "remove_sticker_from_set"=>api.invoke("stickers.removeStickerFromSet",json!({"sticker":super::sticker_refs::resolve(api,args).await?})).await,
        "move_sticker_in_set"=>{
            let position=a::integer(args,"position",-1)?;ensure!(position>=0,"position must be nonnegative");
            api.invoke("stickers.changeStickerPosition",json!({"sticker":super::sticker_refs::resolve(api,args).await?,"position":position})).await
        }
        "install_sticker_set"=>api.invoke("messages.installStickerSet",json!({"stickerset":sticker_ref(args)?,"archived":a::boolean(args,"archived",false)?})).await,
        "uninstall_sticker_set"=>api.invoke("messages.uninstallStickerSet",json!({"stickerset":sticker_ref(args)?})).await,
        "get_sticker_sets"=>{
            let kind=string(args,"kind","stickers")?;
            if kind=="both"{let stickers=api.invoke("messages.getAllStickers",json!({"hash":0})).await?;let emoji=api.invoke("messages.getEmojiStickers",json!({"hash":0})).await?;let mut sets=stickers["sets"].as_array().cloned().unwrap_or_default();sets.extend(emoji["sets"].as_array().cloned().unwrap_or_default());return Ok(json!({"sets":sets,"kind":"both"}));}
            let method=match kind{"stickers"=>"messages.getAllStickers","masks"=>"messages.getMaskStickers","emoji"=>"messages.getEmojiStickers",_=>bail!("kind must be stickers, masks, emoji or both")};
            api.invoke(method,json!({"hash":0})).await
        }
        "list_saved_gifs"=>api.invoke("messages.getSavedGifs",json!({"hash":0})).await,
        "save_gif"=>{
            let p=a::peer(api,args,"chat_id").await?;let msg=message(api,&p,positive(a::required(args,"message_id")?)?).await?;
            let d=&msg["media"]["document"];
            ensure!(d["attributes"].as_array().is_some_and(|v|v.iter().any(|v|v["_"]=="documentAttributeAnimated")),"Message is not an animation or GIF");
            api.invoke("messages.saveGif",json!({"id":document(d)?,"unsave":false})).await
        }
        "unsave_gif"=>{
            let did=positive(a::required(args,"document_id")?)?;
            let list=api.invoke("messages.getSavedGifs",json!({"hash":0})).await?;
            let d=list["gifs"].as_array().and_then(|v|v.iter().find(|v|id(&v["id"]).ok()==Some(did))).ok_or_else(||anyhow::anyhow!("GIF is not in this account's saved GIFs"))?;
            api.invoke("messages.saveGif",json!({"id":document(d)?,"unsave":true})).await
        }
        _=>bail!("Unknown saved-media operation"),
    }
}
// Telegram's inline bot offset is at most 64 bytes; local continuations
// occupy a separate namespace and never leave this process.
const GIF_UPSTREAM_OFFSET_BYTES: usize = 64;
const GIF_LOCAL_PREFIX: &str = "numera-gif-page-v1:";
const GIF_STORE_ENTRIES: usize = 64;
const GIF_REMAINDER_ROWS: usize = 128;
const GIF_REMAINDER_BYTES: usize = 256 * 1024;
const GIF_CURSOR_TTL: u64 = 900;

#[derive(Clone)]
struct GifRemainder {
    scope: String,
    rows: Vec<Value>,
    next_offset: Value,
    expires_at: i64,
    deadline: Instant,
}
struct GifCursor {
    token: String,
    page: GifRemainder,
}
static GIF_CURSORS: LazyLock<Mutex<VecDeque<GifCursor>>> = LazyLock::new(Default::default);

fn gif_scope(api: &dyn Telegram, account: &str, query: &str) -> Option<String> {
    let key = api.cache_key().filter(|key| !key.is_empty())?;
    // Only the fixed-sized scope digest is retained, not account/search strings.
    let mut hash = Sha256::new();
    for value in [key.as_str(), account, query] {
        hash.update((value.len() as u64).to_be_bytes());
        hash.update(value.as_bytes());
    }
    Some(crate::lowercase_hex(&hash.finalize()))
}
fn gif_cursor_live(page: &GifRemainder) -> bool {
    page.deadline > Instant::now() && page.expires_at > crate::time::now_unix_seconds()
}
fn gif_save(page: GifRemainder) -> Result<String> {
    ensure!(
        gif_cursor_live(&page)
            && page.rows.len() <= GIF_REMAINDER_ROWS
            && serde_json::to_vec(&page.rows)?.len() <= GIF_REMAINDER_BYTES,
        "GIF page remainder cannot be retained; search again with a larger limit"
    );
    let mut store = GIF_CURSORS
        .lock()
        .map_err(|_| anyhow::anyhow!("GIF continuation store unavailable"))?;
    store.retain(|entry| gif_cursor_live(&entry.page));
    let token = format!(
        "{GIF_LOCAL_PREFIX}{:032x}{:032x}",
        rand::random::<u128>(),
        rand::random::<u128>()
    );
    ensure!(
        !store.iter().any(|entry| entry.token == token),
        "GIF continuation unavailable; search again"
    );
    if store.len() >= GIF_STORE_ENTRIES {
        store.pop_front();
    }
    store.push_back(GifCursor {
        token: token.clone(),
        page,
    });
    Ok(token)
}
fn gif_load(token: &str, scope: Option<&str>) -> Result<GifRemainder> {
    ensure!(
        token.strip_prefix(GIF_LOCAL_PREFIX).is_some_and(|value| {
            value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
        }),
        "Invalid GIF continuation; search again"
    );
    let scope =
        scope.context("GIF continuation requires the original account/session; search again")?;
    let mut store = GIF_CURSORS
        .lock()
        .map_err(|_| anyhow::anyhow!("GIF continuation store unavailable"))?;
    store.retain(|entry| gif_cursor_live(&entry.page));
    store
        .iter()
        .find(|entry| entry.token == token && entry.page.scope == scope)
        .map(|entry| entry.page.clone())
        .context("Unknown, expired or wrong-scope GIF continuation; search again")
}

fn gif_page(rows: Vec<Value>, next_offset: Value, expires_at: i64) -> Value {
    let rows: Vec<_> = rows
        .into_iter()
        .enumerate()
        .map(|(index, mut row)| {
            row["index"] = json!(index);
            row
        })
        .collect();
    json!({"records":rows,"next_offset":next_offset,"expires_at":expires_at})
}
fn gif_continue(mut page: GifRemainder, limit: usize) -> Result<Value> {
    ensure!(
        gif_cursor_live(&page),
        "Expired GIF continuation; search again"
    );
    let remaining = page.rows.split_off(limit.min(page.rows.len()));
    let records = std::mem::replace(&mut page.rows, remaining);
    let expires_at = page.expires_at;
    let offset = if page.rows.is_empty() {
        page.next_offset
    } else {
        json!(gif_save(page)?)
    };
    Ok(gif_page(records, offset, expires_at))
}
async fn gif_search(api: &dyn Telegram, account: &str, args: &Value) -> Result<Value> {
    let limit = a::limit(args, "limit", 10, 50)? as usize;
    let text = a::text(args, "query")?;
    let offset = string(args, "offset", "")?;
    let scope = gif_scope(api, account, text);
    if offset.len() > GIF_UPSTREAM_OFFSET_BYTES {
        return gif_continue(gif_load(offset, scope.as_deref())?, limit);
    }
    let bot = user(&api.resolve_peer(&json!("gif")).await?)?;
    let result = api
        .invoke(
            "messages.getInlineBotResults",
            json!({"bot":bot,"peer":{"_":"inputPeerSelf"},"query":text,"offset":offset}),
        )
        .await?;
    let query = id(&result["query_id"])?;
    let cache_time = result["cache_time"].as_i64().unwrap_or(0);
    let expires_at = crate::time::now_unix_seconds()
        .checked_add(cache_time)
        .context("Invalid GIF result expiry; search again")?;
    let next_offset = result["next_offset"].clone();
    ensure!(
        next_offset.is_null()
            || next_offset
                .as_str()
                .is_some_and(|value| value.len() <= GIF_UPSTREAM_OFFSET_BYTES),
        "Invalid Telegram GIF offset; search again"
    );
    let results = result["results"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let project = |r: &Value| {
        json!({"gif_id":format!("gif:{account}:{expires_at}:{query}:{}",r["id"].as_str().unwrap_or("")),"title":r["title"],"type":r["type"]})
    };
    // Preserve the previous no-remainder result, including a raw next_offset
    // or null and a zero cache time. Never retain such a result locally.
    if results.len() <= limit {
        return Ok(gif_page(
            results.iter().map(project).collect(),
            next_offset,
            expires_at,
        ));
    }
    let scope = scope
        .filter(|before| gif_scope(api, account, text).as_ref() == Some(before))
        .context("GIF page exceeds the requested limit without a stable session; search again with a larger limit")?;
    ensure!(
        cache_time > 0 && results.len() - limit <= GIF_REMAINDER_ROWS,
        "GIF page remainder cannot be retained; search again with a larger limit"
    );
    // Store only the same projected scalar fields returned to the caller, never
    // raw BotInlineResult objects, document attributes, access hashes or chats.
    ensure!(
        results[limit..].iter().all(|r| ["id", "title", "type"]
            .iter()
            .all(|k| r[*k].is_null() || r[*k].is_string())),
        "GIF page contains invalid result fields; search again"
    );
    let mut rows = Vec::with_capacity(results.len() - limit);
    let mut byte_count = 0usize;
    for row in &results[limit..] {
        let size = ["id", "title", "type"]
            .iter()
            .map(|key| row[*key].as_str().map_or(0, str::len))
            .try_fold(account.len(), usize::checked_add)
            .context("GIF page remainder is too large; search again with a larger limit")?;
        byte_count = byte_count
            .checked_add(size)
            .context("GIF page remainder is too large; search again with a larger limit")?;
        ensure!(
            byte_count <= GIF_REMAINDER_BYTES,
            "GIF page remainder is too large; search again with a larger limit"
        );
        rows.push(project(row));
    }
    let page = GifRemainder {
        scope,
        rows,
        next_offset,
        expires_at,
        deadline: Instant::now()
            + Duration::from_secs((cache_time as u64).min(GIF_CURSOR_TTL)),
    };
    let next = gif_save(page)?;
    Ok(gif_page(
        results[..limit].iter().map(project).collect(),
        json!(next),
        expires_at,
    ))
}

async fn gif(api: &dyn Telegram, name: &str, args: &Value) -> Result<Value> {
    let account = string(args, "account", "default")?.to_lowercase();
    if name == "get_gif_search" {
        return gif_search(api, &account, args).await;
    }
    let raw = a::text(args, "gif_id")?;
    let parts: Vec<_> = raw.splitn(5, ':').collect();
    ensure!(
        parts.len() == 5 && parts[0] == "gif",
        "gif_id must be the opaque handle from get_gif_search"
    );
    ensure!(
        parts[1] == account,
        "GIF handle belongs to a different account"
    );
    let expiry = parts[2]
        .parse::<i64>()
        .map_err(|_| anyhow::anyhow!("Malformed GIF handle"))?;
    ensure!(
        crate::time::now_unix_seconds() < expiry,
        "GIF handle expired; search again"
    );
    let query = parts[3]
        .parse::<i64>()
        .map_err(|_| anyhow::anyhow!("Malformed GIF query ID"))?;
    ensure!(!parts[4].is_empty(), "GIF result ID is empty");
    let mut p = json!({"peer":a::peer(api,args,"chat_id").await?,"query_id":query.to_string(),"id":parts[4],"random_id":a::random_id()});
    if let Some(topic) = crate::tools::messaging::helpers::topic_root(args)? {
        p["reply_to"] = json!({"_":"inputReplyToMessage","reply_to_msg_id":topic});
    }
    let random_id = p["random_id"].clone();
    let response = api.invoke("messages.sendInlineBotResult", p).await?;
    Ok(crate::tools::messaging::helpers::with_sent_message_id(
        response, &random_id,
    ))
}
async fn mini_app(api: &dyn Telegram, args: &Value) -> Result<Value> {
    ensure!(
        args.get("url").filter(|v| !v.is_null()).is_none()
            || args.get("short_name").filter(|v| !v.is_null()).is_none(),
        "Choose url or short_name, not both"
    );
    let bot = user(&a::peer(api, args, "bot").await?)?;
    let p = if let Some(chat) = args.get("chat_id").filter(|v| !v.is_null()) {
        api.resolve_peer(chat).await?
    } else {
        json!({"_":"inputPeerSelf"})
    };
    let mut params = json!({"peer":p,"bot":bot,"platform":"android"});
    copy_optional(args, &mut params, &["start_param"]);
    let method = if let Some(url) = args.get("url").filter(|v| !v.is_null()) {
        params["url"] = url.clone();
        "messages.requestWebView"
    } else if let Some(s) = args.get("short_name").filter(|v| !v.is_null()) {
        if let Some(fields) = params.as_object_mut() {
            fields.remove("bot");
        }
        params["app"] = json!({"_":"inputBotAppShortName","bot_id":bot,"short_name":s});
        "messages.requestAppWebView"
    } else {
        "messages.requestMainWebView"
    };
    let mut result = api.invoke(method, params).await?;
    result["credential_warning"] = json!(
        "This URL contains Telegram Mini App authorization data. Treat the complete URL as a credential and share it only with the account owner's intended app."
    );
    Ok(result)
}
async fn translate(api: &dyn Telegram, args: &Value) -> Result<Value> {
    let language = a::text(args, "to_language")?;
    nonempty(language, 16, "Language code")?;
    let text = args.get("text").filter(|v| !v.is_null());
    let messages = args.get("message_ids").filter(|v| !v.is_null());
    ensure!(
        text.is_some() != messages.is_some(),
        "Give either text or chat_id with message_ids"
    );
    let mut p = json!({"to_lang":language});
    if let Some(body) = text {
        let parts = if let Some(v) = body.as_array() {
            v.clone()
        } else {
            vec![body.clone()]
        };
        ensure!(
            !parts.is_empty() && parts.len() <= 100,
            "Expected 1..=100 text entries"
        );
        let mut values = Vec::new();
        for s in parts {
            let s = s
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("Translation text must contain strings"))?;
            nonempty(s, 25000, "Translation text")?;
            values.push(txt(s));
        }
        p["text"] = json!(values);
    } else {
        p["peer"] = a::peer(api, args, "chat_id").await?;
        let messages = messages.ok_or_else(|| anyhow::anyhow!("message_ids are required"))?;
        p["id"] = json!(ids(messages, 100)?);
    }
    api.invoke("messages.translateText", p).await
}
async fn stars(api: &dyn Telegram, args: &Value) -> Result<Value> {
    let mid = positive(a::required(args, "message_id")?)?;
    let p = api.resolve_peer(&json!(777000)).await?;
    let msg = message(api, &p, mid).await?;
    let action = &msg["action"];
    ensure!(
        action["_"] == "messageActionGiftStars",
        "Message is not a Stars gift service receipt"
    );
    let reference = action["transaction_id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Receipt has no transaction reference"))?;
    ensure!(
        !reference.is_empty()
            && reference.len() <= 512
            && reference.bytes().all(|b| (33..=126).contains(&b)),
        "Invalid transaction reference in service receipt"
    );
    let r=api.invoke("payments.getStarsTransactionsByID",json!({"peer":{"_":"inputPeerSelf"},"id":[{"_":"inputStarsTransaction","id":reference}]})).await?;
    let history = r["history"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("Stars ledger record unavailable"))?;
    ensure!(
        history.len() == 1 && history[0]["id"] == reference,
        "Stars ledger record does not match the service receipt"
    );
    Ok(json!({"status":"observed","message_id":mid,"receipt":action,"transaction":history[0]}))
}
