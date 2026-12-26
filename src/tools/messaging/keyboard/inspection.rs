use super::*;
const ICON_CACHE_CAPACITY: usize = 4096;
const ICON_RESOLVE_TIMEOUT_SECS: u64 = 8;
type IconCacheKey = (Option<String>, String);
type IconCacheEntry = (Option<Value>, Option<Value>);

fn icon_cache() -> &'static Mutex<BTreeMap<IconCacheKey, IconCacheEntry>> {
    static CACHE: OnceLock<Mutex<BTreeMap<IconCacheKey, IconCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn id_text(value: &Value) -> String {
    value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string())
}

pub(super) fn visible(m: &Value) -> bool {
    m["out"] != true && (m["reply_markup"]["selective"] != true || m["mentioned"] == true)
}
fn describe(api: &dyn Telegram, a: &Value, p: &Value, m: &Value) -> Result<Vec<Value>> {
    let mut out = vec![];
    let all = buttons(m);
    let glass = m["reply_markup"]["_"] == "replyInlineMarkup";
    let mut counts = std::collections::BTreeMap::new();
    for b in &all {
        let raw = b["text"].as_str().unwrap_or_default();
        let (count, first, collision) = counts.entry(label(raw)).or_insert((0usize, raw, false));
        *count += 1;
        *collision |= *first != raw;
    }
    let mut index = 0;
    for (r, row) in m["reply_markup"]["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        for (c, b) in row["buttons"].as_array().into_iter().flatten().enumerate() {
            let raw = b["text"].as_str().unwrap_or_default();
            let text = label(raw);
            let (duplicate, collision) = counts
                .get(&text)
                .map(|(n, _, c)| (*n > 1, *c))
                .unwrap_or_default();
            let k = kind(b);
            let route = if collision {
                None
            } else {
                match k {
                    "inlineButtonTypeCallback" if b["type"]["requires_password"] != true => {
                        Some("click_button")
                    }
                    "buttonTypeDefault" => Some("press_reply_button"),
                    "buttonTypeRequestPeer"
                    | "buttonTypeRequestPoll"
                    | "buttonTypeRequestPhone"
                    | "buttonTypeRequestGeoLocation" => Some("answer_reply_button"),
                    _ => None,
                }
            };
            let mut item = json!({"index":index,"button_index":index,"row":r,"column":c,"text":text,"kind":k,"type":b["type"],"style":b["style"],"keyboard_type":m["reply_markup"]["_"],"is_glass":glass,"pressable":route.is_some(),"press_with":route,"duplicate_label":duplicate,"text_collision":collision,"text_altered":raw!=text});
            if route == Some("click_button") {
                item["press_token"] = json!(token(snapshot(api, a, p, id(m, "id")?, index, b))?);
            }
            copy_optional(
                &mut item,
                &b["type"],
                &[
                    ("url", "url"),
                    ("copy_text", "copy_text"),
                    ("query", "query"),
                ],
            );
            if let Some(icon) = b["style"]
                .get("icon")
                .or_else(|| b["style"].get("icon_document_id"))
                .filter(|v| !v.is_null())
            {
                item["icon_custom_emoji_id"] = icon.clone();
            }
            out.push(item);
            index += 1;
        }
    }
    Ok(out)
}
fn describe_rich_buttons(m: &Value) -> Vec<Value> {
    let extracted = crate::tools::messaging::rich_quote::extract_buttons(&m["rich_message"]);
    extracted
        .into_iter()
        .map(|mut item| {
            let raw = item["text"].as_str().unwrap_or_default().to_owned();
            let text = label(&raw);
            item["text"] = json!(text);
            item["keyboard_type"] = json!("richMessageButtons");
            item["is_glass"] = json!(true);
            item["source"] = json!("rich_message");
            item["pressable"] = json!(false);
            item["press_with"] = Value::Null;
            item["duplicate_label"] = json!(false);
            item["text_collision"] = json!(false);
            item["text_altered"] = json!(raw != text);
            let btn_type = item["type"].clone();
            copy_optional(
                &mut item,
                &btn_type,
                &[
                    ("url", "url"),
                    ("copy_text", "copy_text"),
                    ("query", "query"),
                ],
            );
            let icon = item["style"]
                .get("icon")
                .or_else(|| item["style"].get("icon_document_id"))
                .filter(|v| !v.is_null())
                .cloned()
                .or_else(|| item["custom_emoji_ids"].as_array()?.first().cloned());
            if let Some(icon) = icon {
                item["icon_custom_emoji_id"] = icon;
            }
            item
        })
        .collect()
}

pub(super) async fn inspect(api: &dyn Telegram, name: &str, a: &Value) -> Result<Value> {
    let p = args::peer(api, a, "chat_id").await?;
    let (mut m, recent) = keyboard_message(api, &p, a).await?;
    if name == "list_inline_buttons" && a["message_id"].is_null() {
        if let Some(found) = recent.iter().find(|m| {
            m["reply_markup"]["_"] == "replyInlineMarkup"
                || !crate::tools::messaging::rich_quote::extract_buttons(&m["rich_message"])
                    .is_empty()
        }) {
            m = found.clone();
        } else {
            return Ok(json!({"message_id":null,"buttons":[]}));
        }
    }
    let mut primary = describe(api, a, &p, &m)?;
    let mut from_rich = false;
    if primary.is_empty() {
        let rich = describe_rich_buttons(&m);
        if !rich.is_empty() {
            primary = rich;
            from_rich = true;
        }
    }
    let active = recent.iter().find(|m| {
        visible(m)
            && matches!(
                m["reply_markup"]["_"].as_str(),
                Some("replyKeyboardMarkup" | "replyKeyboardHide" | "replyKeyboardForceReply")
            )
    });
    let mut secondary = active
        .map(|m| describe(api, a, &p, m))
        .transpose()?
        .unwrap_or_default();
    if args::boolean(a, "resolve_icons", true)? {
        let ids = primary
            .iter()
            .chain(&secondary)
            .filter_map(|v| v.get("icon_custom_emoji_id"))
            .map(id_text)
            .collect::<std::collections::BTreeSet<_>>();
        if !ids.is_empty() {
            let scope = api.token_scope();
            let mut resolved_icons = BTreeMap::new();
            let mut missing = Vec::new();
            if let Ok(cache) = icon_cache().lock() {
                for icon_id in &ids {
                    if let Some(entry) = cache.get(&(scope.clone(), icon_id.clone())) {
                        resolved_icons.insert(icon_id.clone(), entry.clone());
                    } else {
                        missing.push(icon_id.clone());
                    }
                }
            } else {
                missing.extend(ids.iter().cloned());
            }
            if !missing.is_empty() {
                let docs = tokio::time::timeout(
                    std::time::Duration::from_secs(ICON_RESOLVE_TIMEOUT_SECS),
                    api.invoke(
                        "messages.getCustomEmojiDocuments",
                        json!({"document_id": missing}),
                    ),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
                let mut freshly_resolved = Vec::new();
                for doc in docs.as_array().into_iter().flatten() {
                    if doc.get("id").is_none_or(Value::is_null) {
                        continue;
                    }
                    let doc_id = id_text(&doc["id"]);
                    let alt = doc["attributes"]
                        .as_array()
                        .and_then(|attrs| {
                            attrs
                                .iter()
                                .find(|a| a["_"] == "documentAttributeCustomEmoji")?
                                .get("alt")
                        })
                        .cloned();
                    let mime_type = doc.get("mime_type").cloned();
                    freshly_resolved.push((doc_id.clone(), (alt.clone(), mime_type.clone())));
                    resolved_icons.insert(doc_id, (alt, mime_type));
                }
                if !freshly_resolved.is_empty()
                    && let Ok(mut cache) = icon_cache().lock()
                {
                    if cache.len() >= ICON_CACHE_CAPACITY {
                        cache.clear();
                    }
                    for (doc_id, entry) in freshly_resolved {
                        cache.insert((scope.clone(), doc_id), entry);
                    }
                }
            }
            for item in primary.iter_mut().chain(&mut secondary) {
                if let Some(icon_id) = item.get("icon_custom_emoji_id").map(id_text) {
                    let entry = resolved_icons.get(&icon_id);
                    item["icon"] = json!({
                        "resolved": entry.is_some(),
                        "alt": entry.and_then(|(alt, _)| alt.clone()),
                        "mime_type": entry.and_then(|(_, mime)| mime.clone()),
                    });
                }
            }
        }
    }
    let keyboard_type = if from_rich {
        json!("richMessageButtons")
    } else {
        m["reply_markup"]["_"].clone()
    };
    let is_glass = from_rich || m["reply_markup"]["_"] == "replyInlineMarkup";
    Ok(
        json!({"message_id":m["id"],"buttons":primary,"keyboard_type":keyboard_type,"is_glass":is_glass,"active_reply_keyboard":active.map(|m|json!({"message_id":m["id"],"markup":m["reply_markup"],"buttons":secondary,"state":match m["reply_markup"]["_"].as_str(){Some("replyKeyboardMarkup")=>"shown",Some("replyKeyboardHide")=>"hidden",_=>"force_reply"}}))}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_rich_buttons_surfaces_styled_links_and_custom_emoji() {
        let message = json!({
            "id": 5174515,
            "rich_message": {
                "_": "richMessage",
                "blocks": [{
                    "_": "pageBlockButtonRow",
                    "buttons": [{
                        "_": "pageButton",
                        "text": {"_": "textConcat", "texts": [
                            {"_": "textCustomEmoji", "document_id": "5188678912883827293", "alt": "🤖"},
                            {"_": "textPlain", "text": " پشتیبانی"}
                        ]},
                        "type": {"_": "inlineButtonTypeUrl", "url": "https://t.me/Parhamlol"},
                        "style": {"_": "richButtonStyle", "bg_danger": true}
                    }]
                }]
            }
        });
        let buttons = describe_rich_buttons(&message);
        assert_eq!(buttons.len(), 1);
        assert_eq!(buttons[0]["keyboard_type"], json!("richMessageButtons"));
        assert_eq!(buttons[0]["is_glass"], json!(true));
        assert_eq!(buttons[0]["url"], json!("https://t.me/Parhamlol"));
        assert_eq!(buttons[0]["style"]["bg_danger"], json!(true));
        assert_eq!(
            buttons[0]["icon_custom_emoji_id"],
            json!("5188678912883827293")
        );
        assert_eq!(buttons[0]["pressable"], json!(false));
    }
}
