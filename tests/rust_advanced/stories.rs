use super::common::*;

#[tokio::test]
async fn story_listing_never_marks_seen() {
    let m = Mock::new().respond(
        "stories.getPeerStories",
        json!({"stories":{"max_read_id":1,"stories":[{"_":"storyItem","id":2}]}}),
    );
    let r = run(&m, "list_peer_stories", json!({"chat_id":7}))
        .await
        .unwrap();
    assert_eq!(r["marked_read"], false);
    assert_eq!(m.count("stories.readStories"), 0);
    assert_eq!(m.count("stories.incrementStoryViews"), 0);

    for server_has_more in [false, true] {
        for limit in [1_i32, 2, 3, 4] {
            let page = json!({
                "_": "stories.allStories",
                "count": 45,
                "has_more": server_has_more,
                "state": "server-next",
                "peer_stories": [
                    {"peer":{"_":"peerUser","user_id":"7"},"max_read_id":1,"stories":[
                        {"_":"storyItem","id":1},
                        {"_":"storyItemSkipped","id":2}
                    ]},
                    {"peer":{"_":"peerUser","user_id":"8"},"max_read_id":0,"stories":[
                        {"_":"storyItem","id":3}
                    ]}
                ]
            });
            let m = Mock::new()
                .respond("stories.getAllStories", page.clone())
                .respond("stories.getAllStories", page.clone());
            let original = json!({"next":true,"hidden":true,"state":"original-page"});
            let r = run(
                &m,
                "list_stories",
                json!({"next":true,"hidden":true,"state":"original-page","limit":limit}),
            )
            .await
            .unwrap();
            let returned = limit.min(3);
            assert_eq!(r["marked_read"], false);
            assert_eq!(r["count"], 45);
            assert_eq!(r["returned"], returned);
            assert_eq!(r["omitted_from_server_page"], 3 - returned);
            assert_eq!(r["truncated"], returned < 3);
            let records = r["records"].as_array().unwrap();
            assert_eq!(records.len(), returned as usize);
            assert_eq!(records[0]["id"], 1);
            assert_eq!(records[0]["seen_by_you"], true);
            assert_eq!(records[0]["peer_id"]["user_id"], "7");
            if returned >= 2 {
                assert_eq!(records[1]["id"], 2);
                assert_eq!(records[1]["state"], "not_fetched");
                assert_eq!(records[1]["seen_by_you"], false);
            }
            if returned == 3 {
                assert_eq!(records[2]["id"], 3);
                assert_eq!(records[2]["peer_id"]["user_id"], "8");
                assert_eq!(r["has_more"], server_has_more);
                assert_eq!(r["state"], "server-next");
                assert!(r.get("recovery").is_none());
            } else {
                assert_eq!(r["has_more"], true);
                assert!(r["state"].is_null());
                assert_eq!(r["continuation_available"], false);
                assert_eq!(r["server_has_more"], server_has_more);
                assert_eq!(r["server_state"], "server-next");
                assert_eq!(r["recovery"]["tool"], "get_stories_feed");
                assert_eq!(r["recovery"]["arguments"], original);
                let feed = run(&m, "get_stories_feed", r["recovery"]["arguments"].clone())
                    .await
                    .unwrap();
                assert_eq!(feed["feed"], page["peer_stories"]);
                assert_eq!(feed["state"], "server-next");
                assert_eq!(feed["has_more"], server_has_more);
                assert_eq!(feed["marked_read"], false);
                assert_eq!(
                    m.all()[1],
                    ("stories.getAllStories".to_string(), original.clone())
                );
            }
            assert_eq!(m.request("stories.getAllStories"), original);
            assert_eq!(
                m.count("stories.getAllStories"),
                if returned < 3 { 2 } else { 1 }
            );
            assert_eq!(m.count("stories.readStories"), 0);
            assert_eq!(m.count("stories.incrementStoryViews"), 0);
        }
    }
}

#[tokio::test]
async fn conflicting_story_reactions_are_refused() {
    let m = Mock::new();
    assert!(
        run(
            &m,
            "react_to_story",
            json!({"chat_id":7,"story_id":1,"emoji":"❤","custom_emoji_id":"9"})
        )
        .await
        .is_err()
    );
    assert_eq!(m.count("stories.sendReaction"), 0);
}

#[tokio::test]
async fn empty_story_reaction_is_removal() {
    let m = Mock::new();
    run(&m, "react_to_story", json!({"chat_id":7,"story_id":1}))
        .await
        .unwrap();
    assert_eq!(
        m.request("stories.sendReaction")["reaction"]["_"],
        "reactionEmpty"
    );
}

#[tokio::test]
async fn story_privacy_is_required_before_upload() {
    let m = Mock::new();
    assert!(
        run(&m, "post_story", json!({"file_path":"/tmp/photo.jpg"}))
            .await
            .is_err()
    );
    assert!(m.all().is_empty());
}
#[tokio::test]
async fn posted_story_uses_explicit_privacy_and_period() {
    let m = Mock::new();
    let state = numera_telegram_mcp::state::State::global().unwrap();
    let temp = tempfile::tempdir_in(&state.file_roots()[0]).unwrap();
    let photo = temp.path().join("photo.jpg");
    std::fs::write(&photo, b"synthetic uploaded photo bytes").unwrap();
    run(
        &m,
        "post_story",
        json!({"file_path":photo,"privacy":"contacts","hours":12,"pin_to_profile":true}),
    )
    .await
    .unwrap();
    let p = m.request("stories.sendStory");
    assert_eq!(
        p["privacy_rules"],
        json!([{"_":"inputPrivacyValueAllowContacts"}])
    );
    assert_eq!(p["period"], 43200);
    assert_eq!(p["pinned"], true);
    assert_eq!(p["media"]["_"], "inputMediaUploadedPhoto");
}
#[tokio::test]
async fn missing_stories_are_reported_without_guessing_why() {
    let m = Mock::new().respond(
        "stories.getStoriesByID",
        json!({"stories":[{"_":"storyItem","id":2}]}),
    );
    let r = run(&m, "get_stories", json!({"chat_id":7,"story_ids":[2,3]}))
        .await
        .unwrap();
    assert_eq!(r["not_returned"], json!([3]));
    assert!(
        r["not_returned_reason"]
            .as_str()
            .unwrap()
            .contains("does not distinguish")
    );
    assert_eq!(m.count("stories.readStories"), 0);
}
