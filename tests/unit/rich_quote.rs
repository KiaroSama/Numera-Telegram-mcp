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
