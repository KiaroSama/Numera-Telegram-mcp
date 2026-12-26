use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

pub fn plain(node: &Value) -> Result<String> {
    let mut out = String::new();
    plain_into(node, &mut out)?;
    Ok(out)
}

fn plain_into(node: &Value, out: &mut String) -> Result<()> {
    match node["_"].as_str().unwrap_or("") {
        "textEmpty" => Ok(()),
        "textPlain" => {
            out.push_str(node["text"].as_str().unwrap_or(""));
            Ok(())
        }
        "textConcat" => {
            let children = node["texts"]
                .as_array()
                .context("Rich text concat is missing its children")?;
            for child in children {
                plain_into(child, out)?;
            }
            Ok(())
        }
        "textCustomEmoji" => {
            out.push_str(node["alt"].as_str().unwrap_or(""));
            Ok(())
        }
        "textMath" => {
            out.push_str(node["source"].as_str().unwrap_or(""));
            Ok(())
        }
        "textImage" => {
            out.push('\u{fffc}');
            Ok(())
        }
        _ if node["text"].is_object() => plain_into(&node["text"], out),
        _ => bail!("This rich text cannot be quoted faithfully"),
    }
}
fn utf16_slice(text: &str, start: usize, end: usize) -> Result<String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16(
        units
            .get(start..end)
            .context("Quote offsets are outside the source")?,
    )
    .context("Quote offsets split a Unicode character")
}
fn slice(node: &Value, start: usize, end: usize) -> Result<Value> {
    let text = plain(node)?;
    let len = text.encode_utf16().count();
    ensure!(
        start <= end && end <= len,
        "Quote offsets are outside the source"
    );
    if start == 0 && end == len {
        return Ok(node.clone());
    }
    if node["_"].as_str() == Some("textPlain") {
        return Ok(json!({"_":"textPlain","text":utf16_slice(&text,start,end)?}));
    }
    if node["_"].as_str() == Some("textConcat") {
        let mut position = 0;
        let mut selected = vec![];
        for child in node["texts"]
            .as_array()
            .context("Rich concat has no children")?
        {
            let length = plain(child)?.encode_utf16().count();
            let left = start.max(position);
            let right = end.min(position + length);
            if left < right {
                selected.push(slice(child, left - position, right - position)?);
            }
            position += length;
        }
        return Ok(json!({"_":"textConcat","texts":selected}));
    }
    if node["text"].is_object() {
        let mut copy = node.clone();
        copy["text"] = slice(&node["text"], start, end)?;
        return Ok(copy);
    }
    bail!("This rich object cannot be selected partially; quote it whole")
}
struct Source {
    node: Value,
    text: String,
    block: usize,
    row: Option<usize>,
    column: Option<usize>,
    base: usize,
}
fn has_visible_text(text: &str) -> bool {
    text.chars().any(|c| {
        !c.is_whitespace()
            && !matches!(
                c,
                '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{2069}'
                    | '\u{FEFF}'
            )
    })
}

fn sources(blocks: &[Value]) -> Vec<Source> {
    fn add(
        out: &mut Vec<Source>,
        node: &Value,
        block: usize,
        row: Option<usize>,
        column: Option<usize>,
    ) {
        if let Ok(text) = plain(node)
            && has_visible_text(&text)
        {
            let base = out
                .last()
                .map(|s| s.base + s.text.encode_utf16().count() + 1)
                .unwrap_or(0);
            out.push(Source {
                node: node.clone(),
                text,
                block,
                row,
                column,
                base,
            });
        }
    }
    fn walk(out: &mut Vec<Source>, blocks: &[Value], top: Option<usize>) {
        for (index, block) in blocks.iter().enumerate() {
            let index = top.unwrap_or(index);
            if block["_"].as_str() == Some("pageBlockTable") {
                add(out, &block["title"], index, None, None);
                if let Some(rows) = block["rows"].as_array() {
                    for (r, row) in rows.iter().enumerate() {
                        if let Some(cells) = row["cells"].as_array() {
                            for (c, cell) in cells.iter().enumerate() {
                                add(out, &cell["text"], index, Some(r), Some(c));
                            }
                        }
                    }
                }
            } else {
                if block["text"].is_object() {
                    add(out, &block["text"], index, None, None);
                }
                for key in ["blocks", "items"] {
                    if let Some(children) = block[key].as_array() {
                        walk(out, children, Some(index));
                    }
                }
                if block["caption"].is_object() {
                    let caption = block["caption"].get("text").unwrap_or(&block["caption"]);
                    add(out, caption, index, None, None);
                    if let Some(credit) = block["caption"].get("credit") {
                        add(out, credit, index, None, None);
                    }
                }
            }
        }
    }
    let mut out = vec![];
    walk(&mut out, blocks, None);
    out
}

pub(crate) fn plain_text(rich_message: &Value) -> String {
    let Some(blocks) = rich_message["blocks"].as_array() else {
        return String::new();
    };
    sources(blocks)
        .into_iter()
        .map(|source| source.text)
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn select(rich: &Value, a: &Value) -> Result<(Vec<Value>, usize)> {
    let wanted = a["quote_text"]
        .as_str()
        .context("quote_text is required for rich quote coordinates")?;
    ensure!(
        !wanted.is_empty() && wanted.len() <= 4096,
        "quote_text must contain 1 to 4096 UTF-8 bytes"
    );
    let coordinate = |key: &str| -> Result<Option<usize>> {
        a.get(key)
            .filter(|v| !v.is_null())
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .context("Quote coordinates must be nonnegative integers")
            })
            .transpose()
    };
    let offset = coordinate("quote_offset")?;
    let block = coordinate("quote_block_index")?;
    let row = coordinate("quote_row")?;
    let column = coordinate("quote_column")?;
    ensure!(
        row.is_some() == column.is_some(),
        "quote_row and quote_column must be provided together"
    );
    let sources = sources(
        rich["blocks"]
            .as_array()
            .context("This message has no rich blocks")?,
    );
    let mut matches = vec![];
    for source in sources {
        if block.is_some_and(|b| b != source.block)
            || row.is_some() && (row != source.row || column != source.column)
        {
            continue;
        }
        for (byte, _) in source
            .text
            .char_indices()
            .filter(|(byte, _)| source.text[*byte..].starts_with(wanted))
        {
            let start = source.text[..byte].encode_utf16().count();
            let absolute = source.base + start;
            if offset.is_some_and(|o| o != absolute) {
                continue;
            }
            matches.push((
                slice(&source.node, start, start + wanted.encode_utf16().count())?,
                absolute,
            ));
        }
    }
    ensure!(
        matches.len() == 1,
        if matches.is_empty() {
            "quote_text was not found at the specified rich location"
        } else {
            "Quote selection is ambiguous; specify block, row, column or offset"
        }
    );
    let (fragment, offset) = matches.remove(0);
    Ok((vec![fragment], offset))
}

fn collect_custom_emoji_ids(node: &Value, out: &mut Vec<String>) {
    match node {
        Value::Object(obj) => {
            if node["_"].as_str() == Some("textCustomEmoji")
                && let Some(id) = obj.get("document_id").and_then(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
            {
                out.push(id);
            }
            for v in obj.values() {
                collect_custom_emoji_ids(v, out);
            }
        }
        Value::Array(items) => {
            for v in items {
                collect_custom_emoji_ids(v, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn extract_buttons(rich: &Value) -> Vec<Value> {
    let Some(blocks) = rich["blocks"].as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut index = 0usize;
    let mut row_idx = 0usize;
    for (block_index, block) in blocks.iter().enumerate() {
        if block["_"].as_str() != Some("pageBlockButtonRow") {
            continue;
        }
        let Some(buttons) = block["buttons"].as_array() else {
            continue;
        };
        for (col_idx, btn) in buttons.iter().enumerate() {
            let label = plain(&btn["text"]).unwrap_or_default();
            let kind = btn["type"]["_"].as_str().unwrap_or("");
            let url = btn["type"]
                .get("url")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let mut emoji_ids = Vec::new();
            collect_custom_emoji_ids(&btn["text"], &mut emoji_ids);
            let mut entry = json!({
                "index": index,
                "button_index": index,
                "block_index": block_index,
                "row": row_idx,
                "column": col_idx,
                "text": label,
                "kind": kind,
                "type": btn["type"],
                "style": btn["style"],
            });
            if let Some(url) = url {
                entry["url"] = json!(url);
            }
            if !emoji_ids.is_empty() {
                entry["custom_emoji_ids"] = json!(emoji_ids);
            }
            out.push(entry);
            index += 1;
        }
        row_idx += 1;
    }
    out
}

pub(crate) fn rich_media_summary(rich: &Value) -> Vec<Value> {
    let Some(blocks) = rich["blocks"].as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (block_index, block) in blocks.iter().enumerate() {
        for (key, kind, table) in [
            ("photo_id", "photo", "photos"),
            ("video_id", "video", "documents"),
            ("audio_id", "audio", "documents"),
            ("document_id", "document", "documents"),
        ] {
            if key == "document_id" && block["_"] != "pageBlockDocument" {
                continue;
            }
            if let Some(id) = block.get(key).filter(|v| !v.is_null()) {
                let available = rich[table]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|item| item["id"] == *id);
                let mut item = json!({
                    "block_index": block_index,
                    "kind": kind,
                    "id": id,
                    "available": available,
                });
                if let Some(caption) = block
                    .get("caption")
                    .and_then(|c| plain(c.get("text").unwrap_or(c)).ok())
                    .filter(|s| !s.trim().is_empty())
                {
                    item["caption"] = json!(caption);
                }
                out.push(item);
            }
        }
    }
    out
}

pub(crate) fn rich_has_links(rich: &Value) -> bool {
    fn walk(node: &Value) -> bool {
        match node {
            Value::Object(obj) => {
                if matches!(
                    node["_"].as_str(),
                    Some(
                        "textUrl"
                            | "textAutoUrl"
                            | "inlineButtonTypeUrl"
                            | "inlineButtonTypeWebView"
                            | "inlineButtonTypeSimpleWebView"
                    )
                ) {
                    return true;
                }
                obj.values().any(walk)
            }
            Value::Array(items) => items.iter().any(walk),
            _ => false,
        }
    }
    rich["blocks"]
        .as_array()
        .is_some_and(|bs| bs.iter().any(walk))
}

pub(super) fn view(response: &Value, peer: &Value, mid: i64) -> Result<Value> {
    let m = response["messages"]
        .as_array()
        .and_then(|ms| {
            ms.iter()
                .find(|m| m["id"] == mid && super::helpers::same_peer(&m["peer_id"], peer))
        })
        .context("Rich message was not found in the requested chat")?;
    let rich = &m["rich_message"];
    let blocks = rich["blocks"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut links = std::collections::BTreeSet::new();
    let mut media = vec![];
    fn walk(
        node: &Value,
        rich: &Value,
        links: &mut std::collections::BTreeSet<String>,
        media: &mut Vec<Value>,
    ) {
        match node {
            Value::Object(obj) => {
                let link = match node["_"].as_str() {
                    Some("textUrl") => node["url"].as_str().map(str::to_owned),
                    Some("textAutoUrl") => plain(node).ok().map(|raw| {
                        let trimmed = raw.trim();
                        if trimmed.contains("://") {
                            trimmed.to_owned()
                        } else {
                            format!("https://{trimmed}")
                        }
                    }),
                    Some(
                        "inlineButtonTypeUrl"
                        | "inlineButtonTypeWebView"
                        | "inlineButtonTypeSimpleWebView",
                    ) => node["url"].as_str().map(str::to_owned),
                    Some("textEmail") => node["email"].as_str().map(|s| format!("mailto:{s}")),
                    Some("textPhone") => node["phone"].as_str().map(|s| format!("tel:{s}")),
                    Some("pageBlockPhoto" | "pageBlockEmbed") => node["url"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    _ => None,
                };
                if let Some(raw) = link.filter(|s| !s.chars().any(char::is_control)) {
                    let link = crate::text_fidelity::display_name(Some(&raw), 2048);
                    if url::Url::parse(&link)
                        .is_ok_and(|u| matches!(u.scheme(), "http" | "https" | "mailto" | "tel"))
                    {
                        links.insert(link);
                    }
                }
                for (key, kind, table) in [
                    ("photo_id", "photo", "photos"),
                    ("document_id", "document", "documents"),
                    ("video_id", "document", "documents"),
                    ("audio_id", "document", "documents"),
                ] {
                    if key == "document_id" && node["_"] != "pageBlockDocument" {
                        continue;
                    }
                    if let Some(id) = obj.get(key).filter(|v| !v.is_null()) {
                        let available = rich[table]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|d| d["id"] == *id);
                        media.push(json!({"kind":kind,"id":id,"available":available}));
                    }
                }
                for v in obj.values() {
                    walk(v, rich, links, media)
                }
            }
            Value::Array(xs) => {
                for v in xs {
                    walk(v, rich, links, media)
                }
            }
            _ => (),
        }
    }
    for block in blocks {
        walk(block, rich, &mut links, &mut media);
    }
    let rich_buttons = extract_buttons(rich);
    let quotes = sources(blocks)
        .into_iter()
        .map(|s| {
            json!({
                "block_index": s.block,
                "row": s.row,
                "column": s.column,
                "offset": s.base,
                "text": s.text,
                "length": s.text.encode_utf16().count(),
            })
        })
        .collect::<Vec<_>>();
    let records = blocks
        .iter()
        .map(|b| {
            let mut row = b.clone();
            let kind = b["_"]
                .as_str()
                .unwrap_or("")
                .trim_start_matches("pageBlock")
                .to_lowercase();
            row["type"] = json!(kind);
            if kind == "table" {
                let title_text = plain(&b["title"]).unwrap_or_default();
                let cells: Vec<Vec<Value>> = b["rows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|r| {
                        r["cells"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|c| {
                                let mut cell = json!({
                                    "text": plain(&c["text"]).unwrap_or_default(),
                                    "header": c["header"] == true,
                                    "colspan": c["colspan"],
                                    "rowspan": c["rowspan"],
                                });
                                if c["align_center"] == true {
                                    cell["align_center"] = json!(true);
                                }
                                if c["align_right"] == true {
                                    cell["align_right"] = json!(true);
                                }
                                cell
                            })
                            .collect()
                    })
                    .collect();
                let mut md_lines = Vec::with_capacity(cells.len() + 2);
                if !title_text.trim().is_empty() {
                    row["title_text"] = json!(title_text);
                    md_lines.push(title_text);
                }
                for (row_idx, r) in cells.iter().enumerate() {
                    let line = r
                        .iter()
                        .map(|c| c["text"].as_str().unwrap_or_default().replace('|', "\\|"))
                        .collect::<Vec<_>>()
                        .join(" | ");
                    md_lines.push(format!("| {line} |"));
                    if row_idx == 0 && r.iter().any(|c| c["header"] == true) {
                        let sep = vec!["---"; r.len()].join(" | ");
                        md_lines.push(format!("| {sep} |"));
                    }
                }
                row["row_count"] = json!(cells.len());
                row["column_count"] = json!(cells.iter().map(Vec::len).max().unwrap_or(0));
                row["rows"] = json!(cells);
                row["markdown"] = json!(md_lines.join("\n"));
            } else if kind == "buttonrow" {
                if let Some(btns) = b["buttons"].as_array() {
                    let enriched: Vec<Value> = btns
                        .iter()
                        .map(|btn| {
                            let mut item = btn.clone();
                            item["label"] = json!(plain(&btn["text"]).unwrap_or_default());
                            if let Some(url) = btn["type"]["url"].as_str() {
                                item["url"] = json!(url);
                            }
                            let mut emoji_ids = Vec::new();
                            collect_custom_emoji_ids(&btn["text"], &mut emoji_ids);
                            if !emoji_ids.is_empty() {
                                item["custom_emoji_ids"] = json!(emoji_ids);
                            }
                            item
                        })
                        .collect();
                    row["buttons"] = json!(enriched);
                }
            } else if matches!(kind.as_str(), "photo" | "video" | "audio" | "document") {
                if let Some(caption) = b
                    .get("caption")
                    .and_then(|c| plain(c.get("text").unwrap_or(c)).ok())
                    .filter(|s| !s.trim().is_empty())
                {
                    row["caption_text"] = json!(caption);
                }
            } else if b["text"].is_object() {
                row["rich_text"] = b["text"].clone();
                let rendered = plain(&b["text"]).unwrap_or_default();
                row["text"] = json!(if has_visible_text(&rendered) {
                    rendered
                } else {
                    String::new()
                });
            }
            row
        })
        .collect::<Vec<_>>();
    let reply = &m["reply_to"];
    let fragments = reply["quote_rich"].as_array();
    let quote = if let Some(parts) = fragments.filter(|xs| !xs.is_empty()) {
        Some(
            json!({"rich":true,"text":parts.iter().map(plain).collect::<Result<Vec<_>>>()?.join("\n"),"fragments":parts,"offset":reply["quote_offset"],"message_id":reply["reply_to_msg_id"]}),
        )
    } else {
        reply.get("quote_text").filter(|v|!v.is_null()).map(|v|json!({"text":v,"offset":reply["quote_offset"],"entities":reply["quote_entities"],"message_id":reply["reply_to_msg_id"]}))
    };
    let mut view = json!({
        "message_id": mid,
        "content_type": rich.get("_"),
        "rtl": rich["rtl"] == true,
        "block_count": blocks.len(),
        "blocks": records,
        "buttons": rich_buttons,
        "links": links,
        "media": media,
        "quote_sources": quotes,
        "reply_quote": quote,
    });
    if let Some(link) = m.get("permalink") {
        view["permalink"] = link.clone();
    }
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rich_message_view_extracts_auto_urls_buttons_table_headers_and_skips_blank_quotes() {
        let peer = json!({"_": "peerChannel", "channel_id": "2032650056"});
        let response = json!({
            "messages": [{
                "id": 5174515,
                "peer_id": peer,
                "rich_message": {
                    "_": "richMessage",
                    "rtl": true,
                    "blocks": [
                        {
                            "_": "pageBlockPhoto",
                            "photo_id": "5836935979644686695",
                            "caption": {"_": "pageCaption", "text": {"_": "textPlain", "text": "پرماسایت"}, "credit": {"_": "textEmpty"}}
                        },
                        {
                            "_": "pageBlockParagraph",
                            "text": {"_": "textPlain", "text": "   "}
                        },
                        {
                            "_": "pageBlockParagraph",
                            "text": {"_": "textAutoUrl", "text": {"_": "textPlain", "text": "www.radianserver.com"}}
                        },
                        {
                            "_": "pageBlockTable",
                            "title": {"_": "textPlain", "text": "تعرفه ها:"},
                            "rows": [
                                {"cells": [
                                    {"text": {"_": "textPlain", "text": "قیمت"}, "header": true},
                                    {"text": {"_": "textPlain", "text": "محصول"}, "header": true}
                                ]},
                                {"cells": [
                                    {"text": {"_": "textPlain", "text": "2,000"}, "header": false},
                                    {"text": {"_": "textPlain", "text": "پنل"}, "header": false}
                                ]}
                            ]
                        },
                        {
                            "_": "pageBlockButtonRow",
                            "buttons": [{
                                "_": "pageButton",
                                "text": {"_": "textConcat", "texts": [
                                    {"_": "textCustomEmoji", "document_id": "5188678912883827293", "alt": "🤖"},
                                    {"_": "textPlain", "text": " ربات ویژه"}
                                ]},
                                "type": {"_": "inlineButtonTypeUrl", "url": "https://t.me/PermaSyteBot"},
                                "style": {"_": "richButtonStyle", "bg_primary": true}
                            }]
                        }
                    ],
                    "photos": [{"id": "5836935979644686695"}],
                    "documents": []
                }
            }]
        });
        let result = view(&response, &peer, 5174515).unwrap();
        assert_eq!(result["rtl"], json!(true));
        let links: Vec<&str> = result["links"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(links.contains(&"https://www.radianserver.com"));
        assert!(links.contains(&"https://t.me/PermaSyteBot"));
        assert_eq!(result["buttons"].as_array().unwrap().len(), 1);
        assert_eq!(
            result["buttons"][0]["custom_emoji_ids"],
            json!(["5188678912883827293"])
        );
        assert_eq!(result["blocks"][0]["caption_text"], json!("پرماسایت"));
        assert_eq!(result["blocks"][3]["title_text"], json!("تعرفه ها:"));
        let md = result["blocks"][3]["markdown"].as_str().unwrap();
        assert!(md.starts_with("تعرفه ها:\n| قیمت | محصول |\n| --- | --- |"));
        assert!(
            result["quote_sources"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| !s["text"].as_str().unwrap().trim().is_empty())
        );
        assert!(rich_has_links(&response["messages"][0]["rich_message"]));
    }

    #[test]
    fn skips_bidi_and_newline_only_paragraph_blocks_without_empty_placeholder() {
        let peer = json!({"_": "peerChat", "chat_id": 1});
        let response = json!({
            "messages": [{
                "id": 882227,
                "peer_id": peer,
                "rich_message": {
                    "_": "richMessage",
                    "rtl": true,
                    "blocks": [
                        {"_": "pageBlockParagraph", "text": {"_": "textPlain", "text": "سلام"}},
                        {"_": "pageBlockParagraph", "text": {"_": "textPlain", "text": "\u{200F}\n\u{2069}"}}
                    ]
                }
            }]
        });
        let result = view(&response, &peer, 882227).unwrap();
        assert_eq!(result["blocks"][1]["text"], "");
        assert_eq!(result["quote_sources"].as_array().unwrap().len(), 1);
        assert_eq!(result["quote_sources"][0]["text"], "سلام");
    }
}
