use super::*;
use grammers_tl_types::{Deserializable, Serializable};
use regex::Regex;
use serde_json::json;
use std::sync::LazyLock;

const CUSTOM_EMOJI_LINK_PREFIX: &str = "tg://numera-secret-emoji/";

fn rewrite_tg_emoji_tags(input: &str) -> Result<String> {
    static TG_EMOJI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?is)<tg-emoji\b[^>]*\bemoji-id\s*=\s*(?:"([0-9]+)"|'([0-9]+)')[^>]*>(.*?)</tg-emoji>"#,
        )
        .expect("tg-emoji tag pattern")
    });
    if !input.contains('<') || !input.to_ascii_lowercase().contains("tg-emoji") {
        return Ok(input.to_owned());
    }
    let mut out = String::with_capacity(input.len());
    let mut last = 0;
    for caps in TG_EMOJI.captures_iter(input) {
        let whole = caps.get(0).expect("full match");
        let id_str = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str())
            .unwrap_or("");
        let id: i64 = id_str
            .parse()
            .ok()
            .filter(|n| *n > 0)
            .context("tg-emoji emoji-id must be a positive 64-bit integer")?;
        let inner = caps.get(3).map(|m| m.as_str()).unwrap_or("");
        out.push_str(&input[last..whole.start()]);
        out.push_str(&format!(
            r#"<a href="{CUSTOM_EMOJI_LINK_PREFIX}{id}">{inner}</a>"#
        ));
        last = whole.end();
    }
    out.push_str(&input[last..]);
    Ok(out)
}

fn convert_tg_emoji_links(
    entities: Vec<tl::enums::MessageEntity>,
) -> Vec<tl::enums::MessageEntity> {
    entities
        .into_iter()
        .map(|entity| match entity {
            tl::enums::MessageEntity::TextUrl(ref link) => {
                if let Some(id_str) = link.url.strip_prefix(CUSTOM_EMOJI_LINK_PREFIX)
                    && let Ok(document_id) = id_str.parse::<i64>()
                    && document_id > 0
                {
                    return tl::types::MessageEntityCustomEmoji {
                        offset: link.offset,
                        length: link.length,
                        document_id,
                    }
                    .into();
                }
                entity
            }
            other => other,
        })
        .collect()
}

fn parse_entity_i64(value: &Value, key: &str) -> Result<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.trim().parse::<i64>().ok())
        .with_context(|| format!("{key} must be an integer or decimal string"))
}

fn parse_explicit_entities(text: &str, raw: &Value) -> Result<Vec<tl::enums::MessageEntity>> {
    let items = raw.as_array().context("entities must be an array")?;
    ensure!(
        items.len() <= 200,
        "entities must contain at most 200 items"
    );
    let text_u16: Vec<u16> = text.encode_utf16().collect();
    let text_u16_len = text_u16.len();
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let obj = item
            .as_object()
            .with_context(|| format!("entities[{idx}] must be an object"))?;
        let offset = parse_entity_i64(
            obj.get("offset")
                .with_context(|| format!("entities[{idx}].offset is required"))?,
            "offset",
        )?;
        let length = parse_entity_i64(
            obj.get("length")
                .with_context(|| format!("entities[{idx}].length is required"))?,
            "length",
        )?;
        ensure!(
            offset >= 0 && length > 0,
            "entities[{idx}] requires non-negative offset and positive length"
        );
        let start = usize::try_from(offset).context("Entity offset out of range")?;
        let len = usize::try_from(length).context("Entity length out of range")?;
        let end = start.checked_add(len).context("Entity range overflows")?;
        ensure!(
            end <= text_u16_len,
            "entities[{idx}] range ({start}..{end}) exceeds UTF-16 text length ({text_u16_len})"
        );
        ensure!(
            is_utf16_boundary(&text_u16, start) && is_utf16_boundary(&text_u16, end),
            "entities[{idx}] range ({start}..{end}) splits a UTF-16 surrogate pair"
        );
        let offset = i32::try_from(offset).context("Entity offset out of i32 range")?;
        let length = i32::try_from(length).context("Entity length out of i32 range")?;
        let kind = obj
            .get("type")
            .or_else(|| obj.get("_"))
            .and_then(Value::as_str)
            .with_context(|| format!("entities[{idx}].type is required"))?;
        let entity: tl::enums::MessageEntity = match kind {
            "bold" | "messageEntityBold" => tl::types::MessageEntityBold { offset, length }.into(),
            "italic" | "messageEntityItalic" => {
                tl::types::MessageEntityItalic { offset, length }.into()
            }
            "underline" | "messageEntityUnderline" => {
                tl::types::MessageEntityUnderline { offset, length }.into()
            }
            "strike" | "strikethrough" | "messageEntityStrike" => {
                tl::types::MessageEntityStrike { offset, length }.into()
            }
            "spoiler" | "messageEntitySpoiler" => {
                tl::types::MessageEntitySpoiler { offset, length }.into()
            }
            "code" | "messageEntityCode" => tl::types::MessageEntityCode { offset, length }.into(),
            "pre" | "messageEntityPre" => tl::types::MessageEntityPre {
                offset,
                length,
                language: obj
                    .get("language")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            }
            .into(),
            "text_url" | "messageEntityTextUrl" => tl::types::MessageEntityTextUrl {
                offset,
                length,
                url: obj
                    .get("url")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .with_context(|| format!("entities[{idx}].url is required"))?
                    .to_owned(),
            }
            .into(),
            "blockquote" | "messageEntityBlockquote" => tl::types::MessageEntityBlockquote {
                offset,
                length,
                collapsed: obj
                    .get("collapsed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            }
            .into(),
            "mention" | "messageEntityMention" => {
                tl::types::MessageEntityMention { offset, length }.into()
            }
            "hashtag" | "messageEntityHashtag" => {
                tl::types::MessageEntityHashtag { offset, length }.into()
            }
            "bot_command" | "messageEntityBotCommand" => {
                tl::types::MessageEntityBotCommand { offset, length }.into()
            }
            "url" | "messageEntityUrl" => tl::types::MessageEntityUrl { offset, length }.into(),
            "email" | "messageEntityEmail" => {
                tl::types::MessageEntityEmail { offset, length }.into()
            }
            "custom_emoji" | "messageEntityCustomEmoji" => {
                let raw_id = obj
                    .get("document_id")
                    .or_else(|| obj.get("custom_emoji_id"))
                    .with_context(|| {
                        format!(
                            "entities[{idx}] custom_emoji requires document_id or custom_emoji_id"
                        )
                    })?;
                let document_id = parse_entity_i64(raw_id, "document_id")?;
                ensure!(
                    document_id > 0,
                    "entities[{idx}].document_id must be positive"
                );
                tl::types::MessageEntityCustomEmoji {
                    offset,
                    length,
                    document_id,
                }
                .into()
            }
            other => bail!("Unsupported secret-chat entity type: {other}"),
        };
        out.push(entity);
    }
    Ok(out)
}

pub(super) fn format_message(
    text: &str,
    mode: Option<&str>,
    explicit_entities: Option<&Value>,
) -> Result<(String, Option<Vec<tl::enums::MessageEntity>>)> {
    let explicit = explicit_entities.filter(|v| !v.is_null());
    let mode_norm = mode.unwrap_or("plain").to_ascii_lowercase();
    let (text, entities) = if let Some(raw_entities) = explicit {
        let parsed = parse_explicit_entities(text, raw_entities)?;
        if !parsed.is_empty() && !matches!(mode_norm.as_str(), "plain" | "none" | "") {
            bail!("Cannot combine explicit entities with parse_mode");
        }
        if parsed.is_empty() {
            return format_message(text, mode, None);
        }
        (text.to_owned(), parsed)
    } else {
        match mode_norm.as_str() {
            "plain" | "none" | "" => return Ok((text.into(), Some(Vec::new()))),
            "markdown" | "md" => grammers_client::parsers::parse_markdown_message(text),
            "html" => {
                let rewritten = rewrite_tg_emoji_tags(text)?;
                let (plain, parsed) = grammers_client::parsers::parse_html_message(&rewritten);
                (plain, convert_tg_emoji_links(parsed))
            }
            _ => bail!("Unsupported secret-chat parse mode"),
        }
    };
    for entity in &entities {
        ensure!(
            numera_grammers_secret_chat::enums::MessageEntity::from_bytes(&entity.to_bytes())
                .is_ok(),
            "The secret-chat layer does not support one of the message entities"
        );
    }
    Ok((text, Some(entities)))
}

pub(super) fn entities_dropped_for_layer(
    entities: &[tl::enums::MessageEntity],
    layer: i32,
) -> Vec<Value> {
    let mut dropped = Vec::new();
    for entity in entities {
        let (kind, min_layer, offset, length) = match entity {
            tl::enums::MessageEntity::Underline(e) if layer < 101 => {
                ("underline", 101, e.offset, e.length)
            }
            tl::enums::MessageEntity::Strike(e) if layer < 101 => {
                ("strike", 101, e.offset, e.length)
            }
            tl::enums::MessageEntity::Blockquote(e) if layer < 101 => {
                ("blockquote", 101, e.offset, e.length)
            }
            tl::enums::MessageEntity::Spoiler(e) if layer < 144 => {
                ("spoiler", 144, e.offset, e.length)
            }
            tl::enums::MessageEntity::CustomEmoji(e) if layer < 144 => {
                dropped.push(json!({
                    "type": "custom_emoji",
                    "required_layer": 144,
                    "offset": e.offset,
                    "length": e.length,
                    "document_id": e.document_id.to_string(),
                }));
                continue;
            }
            _ => continue,
        };
        dropped.push(json!({
            "type": kind,
            "required_layer": min_layer,
            "offset": offset,
            "length": length,
        }));
    }
    dropped
}

fn is_utf16_boundary(units: &[u16], idx: usize) -> bool {
    idx == 0
        || idx == units.len()
        || !(0xDC00..=0xDFFF).contains(&units[idx])
        || !(0xD800..=0xDBFF).contains(&units[idx - 1])
}

pub(super) fn integer(args: &Value, key: &str) -> Result<Option<i64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_i64()
            .map(Some)
            .with_context(|| format!("{key} must be a 64-bit integer")),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            trimmed
                .parse::<i64>()
                .map(Some)
                .with_context(|| format!("{key} must be a valid integer or decimal string"))
        }
        Some(_) => bail!("{key} must be an integer or decimal string"),
    }
}
pub(super) fn required_int(args: &Value, key: &str) -> Result<i64> {
    integer(args, key)?.with_context(|| format!("A valid {key} is required"))
}
pub(super) fn chat_id(args: &Value, key: &str) -> Result<i32> {
    crate::secret::wire_chat_id(required_int(args, key)?).context("Invalid secret-chat ID")
}
pub(super) fn lifted(id: i32) -> i64 {
    i64::from(id) - crate::secret::CHAT_OFFSET
}
pub(super) fn alias_chat(args: &Value, field: &str, alias: &str) -> Result<i32> {
    if args[field].is_null() {
        return chat_id(args, alias);
    }
    let id = chat_id(args, field)?;
    ensure!(
        args[alias].is_null() || chat_id(args, alias)? == id,
        "Secret-chat identifiers disagree"
    );
    Ok(id)
}
pub(super) fn string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .with_context(|| format!("{key} must be text"))
}
pub(super) fn path<'a>(args: &'a Value, key: &str) -> Option<&'a Path> {
    args[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .map(Path::new)
}
pub(super) fn ids(value: &Value) -> Result<Vec<i64>> {
    let items = value.as_array().context("Message IDs must be an array")?;
    ensure!(items.len() <= 1000, "Too many secret message IDs");
    items
        .iter()
        .map(|v| {
            v.as_i64()
                .or_else(|| v.as_str()?.parse().ok())
                .context("Invalid secret message ID")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn secret_runtime_arguments_validate_parse_modes_ids_and_paths() {
        let (plain, ents) = format_message("hello", None, None).unwrap();
        assert_eq!(plain, "hello");
        assert!(ents.unwrap().is_empty());
        let (md, md_ents) = format_message("**bold**", Some("markdown"), None).unwrap();
        assert_eq!(md, "bold");
        assert_eq!(md_ents.unwrap().len(), 1);
        let (html, html_ents) = format_message("<i>it</i>", Some("html"), None).unwrap();
        assert_eq!(html, "it");
        assert_eq!(html_ents.unwrap().len(), 1);
        assert!(format_message("x", Some("rst"), None).is_err());

        let (emoji_text, emoji_ents) = format_message(
            r#"<b>Hi</b> 😀 <tg-emoji emoji-id="5368324170671202286">👍</tg-emoji>!"#,
            Some("html"),
            None,
        )
        .unwrap();
        assert_eq!(emoji_text, "Hi 😀 👍!");
        let emoji_ents = emoji_ents.unwrap();
        assert!(emoji_ents.iter().any(|entity| matches!(
            entity,
            tl::enums::MessageEntity::CustomEmoji(e)
                if e.offset == 6 && e.length == 2 && e.document_id == 5_368_324_170_671_202_286
        )));
        assert_eq!(entities_dropped_for_layer(&emoji_ents, 144).len(), 0);
        let dropped = entities_dropped_for_layer(&emoji_ents, 101);
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0]["type"], "custom_emoji");
        assert_eq!(dropped[0]["document_id"], "5368324170671202286");

        let (exp_text, exp_ents) = format_message(
            "hi 👍",
            None,
            Some(&json!([{
                "type": "custom_emoji",
                "offset": 3,
                "length": 2,
                "document_id": "5368324170671202286"
            }])),
        )
        .unwrap();
        assert_eq!(exp_text, "hi 👍");
        assert!(matches!(
            &exp_ents.unwrap()[0],
            tl::enums::MessageEntity::CustomEmoji(e)
                if e.offset == 3 && e.length == 2 && e.document_id == 5_368_324_170_671_202_286
        ));
        assert!(
            format_message(
                "hi 👍",
                Some("html"),
                Some(&json!([{
                    "type": "custom_emoji",
                    "offset": 3,
                    "length": 2,
                    "document_id": "5368324170671202286"
                }])),
            )
            .is_err()
        );

        assert_eq!(integer(&json!({"n": "42"}), "n").unwrap(), Some(42));
        assert!(integer(&json!({"n": "10s"}), "n").is_err());
        assert!(integer(&json!({"n": 10.5}), "n").is_err());
        assert!(required_int(&json!({}), "n").is_err());
        let lifted_id = lifted(77);
        assert_eq!(
            chat_id(&json!({"chat_id": lifted_id}), "chat_id").unwrap(),
            77
        );
        assert_eq!(
            alias_chat(
                &json!({"secret_chat_id": lifted_id}),
                "chat_id",
                "secret_chat_id"
            )
            .unwrap(),
            77
        );
        assert_eq!(
            alias_chat(
                &json!({"chat_id": lifted_id, "secret_chat_id": lifted_id}),
                "chat_id",
                "secret_chat_id"
            )
            .unwrap(),
            77
        );
        assert!(
            alias_chat(
                &json!({"chat_id": lifted(77), "secret_chat_id": lifted(78)}),
                "chat_id",
                "secret_chat_id"
            )
            .is_err()
        );
        assert_eq!(string(&json!({"k": "v"}), "k").unwrap(), "v");
        assert!(string(&json!({"k": 1}), "k").is_err());
        assert_eq!(path(&json!({"p": "a.bin"}), "p"), Some(Path::new("a.bin")));
        assert_eq!(path(&json!({"p": ""}), "p"), None);
        assert_eq!(ids(&json!([1, "2"])).unwrap(), vec![1, 2]);
        assert!(ids(&json!("not-array")).is_err());
        assert!(ids(&json!(vec![1; 1001])).is_err());
        assert!(ids(&json!(["bad"])).is_err());
    }
}
