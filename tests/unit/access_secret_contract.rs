use crate::server::recipient;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[test]
fn all_46_secret_tools_map_every_peer_and_chat_selector_field() {
    let catalogue: Vec<Value> =
        serde_json::from_str(include_str!("../../resources/tool-catalogue.json"))
            .expect("valid tool catalogue");
    let secret_names: BTreeSet<&str> = crate::tools::secret::TOOL_NAMES.iter().copied().collect();
    assert_eq!(secret_names.len(), 47, "Expected 47 secret-chat tools");

    let selector_keys: BTreeSet<&str> = [
        "chat_id",
        "secret_chat_id",
        "confirm_chat_id",
        "from_chat_id",
        "to_chat_id",
        "to_secret_chat_id",
        "user_id",
        "peer_user",
        "peer",
    ]
    .into_iter()
    .collect();

    let mut matched = 0usize;
    for tool in &catalogue {
        let name = tool["name"].as_str().expect("tool name");
        if !secret_names.contains(name) {
            continue;
        }
        matched += 1;
        let props = tool["inputSchema"]["properties"]
            .as_object()
            .expect("properties object");
        let covered_chat = recipient::secret_chat_fields(name);
        let covered_cloud = recipient::secret_cloud_field(name);
        for key in props.keys() {
            if selector_keys.contains(key.as_str()) {
                // send_secret_contact.user_id is the vCard contact payload ID, not a routing target.
                if name == "send_secret_contact" && key == "user_id" {
                    continue;
                }
                let mapped =
                    covered_chat.contains(&key.as_str()) || covered_cloud == Some(key.as_str());
                assert!(
                    mapped,
                    "Secret tool `{name}` selector field `{key}` is not mapped in recipient.rs"
                );
            }
        }
    }
    assert_eq!(matched, 47, "All 47 secret tools must appear in catalogue");
}

#[test]
fn wire_secret_chat_id_handles_plain_and_marked_ids() {
    assert_eq!(recipient::wire_secret_chat_id(&json!(12345)), Some(12345));
    assert_eq!(
        recipient::wire_secret_chat_id(&json!(-2_000_000_000_000i64 + 42)),
        Some(42)
    );
    assert_eq!(recipient::wire_secret_chat_id(&json!(0)), None);
    assert_eq!(recipient::wire_secret_chat_id(&json!("not-an-id")), None);
}
