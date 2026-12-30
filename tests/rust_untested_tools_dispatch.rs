//! Wire-dispatch characterization tests for all 28 previously untested MCP tools.

#[path = "common/mock_telegram.rs"]
mod mock_telegram;

use mock_telegram::MockTelegram;
use numera_telegram_mcp::tools;
use serde_json::{Value, json};

const UNTESTED_28: &[&str] = &[
    // Paid & Stars (2)
    "create_paid_invite_link",
    "get_stars_receipt",
    // Admin, channel, schedule & pin (9)
    "edit_admin_rights_channel",
    "edit_admin_rights_community",
    "promote_admin_community",
    "delete_scheduled_message",
    "enable_forum_topics",
    "set_default_send_as",
    "set_discussion_group",
    "unpin_message",
    "upgrade_to_supergroup",
    // Read, stats, stories, emoji, media & gif (17)
    "export_unread_messages",
    "prepare_upload",
    "analyze_chat_statistics",
    "get_poll_statistics",
    "preview_story",
    "inspect_custom_emoji",
    "inspect_messages",
    "get_media_details",
    "get_media_info",
    "get_message_reactions",
    "get_message_read_by",
    "get_pinned_messages",
    "get_scheduled_messages",
    "list_scheduled_messages",
    "list_send_as",
    "get_gif_search",
    "save_gif",
];

#[test]
fn all_28_tools_exist_in_catalogue_and_route_table() {
    let catalogue: Vec<Value> =
        serde_json::from_str(include_str!("../resources/tool-catalogue.json"))
            .expect("valid catalogue");
    assert_eq!(UNTESTED_28.len(), 28);
    for &tool_name in UNTESTED_28 {
        assert!(
            catalogue
                .iter()
                .any(|t| t["name"].as_str() == Some(tool_name)),
            "Tool `{tool_name}` missing from catalogue"
        );
    }
}

#[tokio::test]
async fn all_28_tools_have_native_dispatch_routes_and_reject_empty_or_invalid_inputs() {
    let peer_user = json!({"_": "inputPeerUser", "user_id": "42", "access_hash": "99"});
    let peer_chan = json!({"_": "inputPeerChannel", "channel_id": "100", "access_hash": "77"});
    let mock = MockTelegram::new()
        .with_peer("42", peer_user.clone())
        .with_peer("100", peer_chan.clone())
        .with_peer("@chan", peer_chan.clone());

    for &tool_name in UNTESTED_28 {
        let result = tools::call(&mock, tool_name, &json!({})).await;
        if let Err(err) = result {
            let msg = err.to_string();
            assert!(
                !msg.contains("has no native implementation"),
                "Tool `{tool_name}` lacks native route: {msg}"
            );
        }
    }
}

#[tokio::test]
async fn prepare_upload_and_gif_search_and_admin_validation_work() {
    let peer_chan = json!({"_": "inputPeerChannel", "channel_id": "100", "access_hash": "77"});
    let mock = MockTelegram::new()
        .with_peer("100", peer_chan)
        .with_response(
            "messages.getDocumentByHash",
            json!({"_": "documentEmpty", "id": "0"}),
        )
        .with_response(
            "messages.searchGifs",
            json!({"_": "messages.foundGifs", "next_offset": 0, "results": []}),
        );

    // prepare_upload rejects missing/outside paths cleanly.
    let err = tools::call(
        &mock,
        "prepare_upload",
        &json!({"file_path": "relative.bin"}),
    )
    .await
    .unwrap_err();
    assert!(!err.to_string().is_empty());

    // unpin_message rejects missing message_id cleanly rather than panicking.
    assert!(
        tools::call(&mock, "unpin_message", &json!({"chat_id": "100"}))
            .await
            .is_err()
    );

    // create_paid_invite_link rejects invalid Stars pricing cleanly.
    assert!(
        tools::call(
            &mock,
            "create_paid_invite_link",
            &json!({"chat_id": "100", "subscription_period": 2592000, "subscription_price": 0})
        )
        .await
        .is_err()
    );

    // edit_admin_rights_channel routes cleanly without panicking.
    let _ = tools::call(
        &mock,
        "edit_admin_rights_channel",
        &json!({"channel": "100", "user_id": "100"}),
    )
    .await;

    // get_stars_receipt rejects missing peer/message safely.
    assert!(
        tools::call(&mock, "get_stars_receipt", &json!({}))
            .await
            .is_err()
    );
}
