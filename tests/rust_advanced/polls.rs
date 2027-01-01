use super::common::*;

#[tokio::test]
async fn quiz_preserves_correct_answer_index() {
    let m = Mock::new();
    run(&m, "create_poll", quiz_args()).await.unwrap();
    let p = m.request("messages.sendMedia");
    assert_eq!(p["media"]["correct_answers"], json!([1]));
    assert_eq!(p["media"]["poll"]["revoting_disabled"], true);
    assert_eq!(p["media"]["poll"]["answers"][0]["_"], "inputPollAnswer");
    assert_eq!(p["media"]["poll"]["hash"], "0");
}

#[tokio::test]
async fn quiz_refuses_missing_answer() {
    let m = Mock::new();
    let mut a = quiz_args();
    a.as_object_mut().unwrap().remove("correct_option_index");
    assert!(run(&m, "create_poll", a).await.is_err());
    assert!(m.all().is_empty());
}

#[tokio::test]
async fn quiz_refuses_outside_answer() {
    let m = Mock::new();
    let mut a = quiz_args();
    a["correct_option_index"] = json!(9);
    assert!(run(&m, "create_poll", a).await.is_err());
    assert!(m.all().is_empty());
}

#[tokio::test]
async fn quiz_refuses_revoting() {
    let m = Mock::new();
    let mut a = quiz_args();
    a["allow_revoting"] = json!(true);
    assert!(run(&m, "create_poll", a).await.is_err());
    assert!(m.all().is_empty());
}

#[tokio::test]
async fn quiz_refuses_added_options() {
    let m = Mock::new();
    let mut a = quiz_args();
    a["allow_adding_options"] = json!(true);
    assert!(run(&m, "create_poll", a).await.is_err());
    assert!(m.all().is_empty());
}

#[tokio::test]
async fn poll_refuses_both_deadline_modes() {
    let m = Mock::new();
    let mut a = quiz_args();
    a["duration_seconds"] = json!(60);
    a["close_date"] = json!(
        numera_telegram_mcp::time::format_utc_z_secs(
            numera_telegram_mcp::time::now_unix_seconds() + 3600
        )
        .unwrap()
    );
    assert!(run(&m, "create_poll", a).await.is_err());
    assert!(m.all().is_empty());
}

#[tokio::test]
async fn poll_refuses_hundred_day_deadline() {
    let m = Mock::new();
    let mut a = quiz_args();
    a["close_date"] = json!(
        numera_telegram_mcp::time::format_utc_z_secs(
            numera_telegram_mcp::time::now_unix_seconds() + 100 * 86_400
        )
        .unwrap()
    );
    assert!(run(&m, "create_poll", a).await.is_err());
    assert!(m.all().is_empty());
}

#[tokio::test]
async fn live_app_config_controls_answer_ceiling() {
    let m = Mock::new().respond(
        "help.getAppConfig",
        json!({"config":{"value":[{"key":"poll_answers_max","value":{"value":2.0}}]}}),
    );
    let mut a = quiz_args();
    a["options"] = json!(["A", "B", "C"]);
    assert!(run(&m, "create_poll", a).await.is_err());
    assert_eq!(m.count("messages.sendMedia"), 0);
}

#[tokio::test]
async fn poll_vote_uses_opaque_option_blob() {
    let m = with_poll(poll());
    run(
        &m,
        "vote_in_poll",
        json!({"chat_id":7,"message_id":20,"option_indexes":1}),
    )
    .await
    .unwrap();
    assert_eq!(m.request("messages.sendVote")["options"], json!([[241, 2]]));
}

#[tokio::test]
async fn duplicate_vote_index_is_one_vote() {
    let m = with_poll(poll());
    run(
        &m,
        "vote_in_poll",
        json!({"chat_id":7,"message_id":20,"option_indexes":[1,1]}),
    )
    .await
    .unwrap();
    assert_eq!(m.request("messages.sendVote")["options"], json!([[241, 2]]));
}

#[tokio::test]
async fn empty_vote_list_retracts_vote() {
    let m = with_poll(poll());
    run(
        &m,
        "vote_in_poll",
        json!({"chat_id":7,"message_id":20,"option_indexes":[]}),
    )
    .await
    .unwrap();
    assert_eq!(m.request("messages.sendVote")["options"], json!([]));
}

#[tokio::test]
async fn closed_poll_refuses_vote() {
    let mut p = poll();
    p["closed"] = json!(true);
    let m = with_poll(p);
    assert!(
        run(
            &m,
            "vote_in_poll",
            json!({"chat_id":7,"message_id":20,"option_indexes":0})
        )
        .await
        .is_err()
    );
    assert_eq!(m.count("messages.sendVote"), 0);
}

#[tokio::test]
async fn single_choice_refuses_multiple_different_votes() {
    let m = with_poll(poll());
    assert!(
        run(
            &m,
            "vote_in_poll",
            json!({"chat_id":7,"message_id":20,"option_indexes":[0,1]})
        )
        .await
        .is_err()
    );
    assert_eq!(m.count("messages.sendVote"), 0);
}

#[tokio::test]
async fn poll_tally_matches_option_blobs_instead_of_position() {
    let m = with_poll(poll());
    let r = run(&m, "get_poll_results", json!({"chat_id":7,"message_id":20}))
        .await
        .unwrap();
    assert_eq!(r["options"][0]["voters"], 1);
    assert_eq!(r["options"][1]["voters"], 3);
    assert_eq!(r["options"][1]["share_percent"], 75.0);
    assert_eq!(r["your_votes"], json!([1]));
}

#[tokio::test]
async fn anonymous_poll_does_not_fetch_voter_identities() {
    let mut p = poll();
    p["public_voters"] = json!(false);
    let m = with_poll(p);
    assert!(
        run(&m, "get_poll_voters", json!({"chat_id":7,"message_id":20}))
            .await
            .is_err()
    );
    assert_eq!(m.count("messages.getPollVotes"), 0);
}

#[tokio::test]
async fn minimal_poll_results_are_refetched() {
    let mut msg = message(poll());
    let original = &mut msg["messages"][0]["media"]["results"];
    original["min"] = json!(true);
    original["results"][0]["chosen"] = json!(false);
    let full = |id: Value, total: i64| {
        json!({
            "_":"updateMessagePoll","poll_id":id,"peer":null,"msg_id":null,
            "results":{"_":"pollResults","min":false,"total_voters":total,
                "results":[{"_":"pollAnswerVoters","option":[241,2],"chosen":true,"voters":total}]}
        })
    };
    let bound = |mut update: Value, peer: Value, mid: Value| {
        update["peer"] = peer;
        update["msg_id"] = mid;
        update
    };
    let batch = |updates: Value| {
        json!({"_":"updates","updates":updates,"users":[],"chats":[],"date":1,"seq":1})
    };
    let matching = bound(
        full(json!(12), 2),
        json!({"_":"peerChannel","channel_id":7}),
        json!(20),
    );
    let wrong_namespace = bound(
        full(json!("12"), 99),
        json!({"_":"peerChat","chat_id":7}),
        json!(20),
    );
    let wrong_message = bound(
        full(json!("12"), 66),
        json!({"_":"peerChannel","channel_id":"7"}),
        json!(21),
    );
    let incomplete_binding = bound(
        full(json!("12"), 88),
        json!({"_":"peerChannel","channel_id":7}),
        Value::Null,
    );
    let mut wrong_update_type = full(json!("12"), 77);
    wrong_update_type["_"] = json!("updateReadMessagesContents");
    let mut minimal = full(json!("12"), 55);
    minimal["results"]["min"] = json!(true);
    let mut wrong_results_type = full(json!("12"), 44);
    wrong_results_type["results"]["_"] = json!("messages.votesList");
    let mut no_tallies = full(json!("12"), 6);
    no_tallies["results"]["results"] = Value::Null;
    let mut invalid_poll_id = full(Value::Null, 33);
    invalid_poll_id["poll_id"] = json!("not an id");
    for (fresh, total, chosen) in [
        (batch(json!([full(json!(13), 9), matching])), 2, true),
        (
            json!({"_":"updateShort","update":matching,"date":1}),
            2,
            true,
        ),
        (batch(json!([wrong_namespace, matching])), 2, true),
        (batch(json!([wrong_message, matching])), 2, true),
        (batch(json!([full(json!(13), 9)])), 4, false),
        (batch(json!([full(json!("12"), 5)])), 5, true),
        (batch(json!([wrong_update_type, matching])), 2, true),
        (batch(json!([no_tallies])), 6, false),
        (batch(json!([incomplete_binding, matching])), 2, true),
        (batch(json!([minimal, matching])), 2, true),
        (batch(json!([wrong_results_type, matching])), 2, true),
        (batch(json!([invalid_poll_id, matching])), 2, true),
        (
            json!({"_":"updatesCombined","updates":[matching],"users":[],"chats":[],
                "date":1,"seq_start":1,"seq":1}),
            2,
            true,
        ),
        (json!({"updates":[matching]}), 4, false),
    ] {
        let m = Mock::new()
            .respond("channels.getMessages", msg.clone())
            .respond("messages.getPollResults", fresh);
        let r = run(&m, "get_poll_results", json!({"chat_id":7,"message_id":20}))
            .await
            .unwrap();
        assert_eq!(m.request("messages.getPollResults")["poll_hash"], "0");
        assert_eq!(m.request("messages.getPollResults")["msg_id"], 20);
        assert_eq!(m.count("channels.getMessages"), 1);
        assert_eq!(m.count("messages.getPollResults"), 1);
        assert_eq!(m.all().len(), 2);
        assert_eq!(r["total_voters"], total);
        assert_eq!(r["options"][1]["chosen_by_this_account"], chosen);
    }

    // The original poll must also have a parseable ID; matching two missing or
    // malformed IDs cannot constitute an identity.
    let mut no_id = msg.clone();
    no_id["messages"][0]["media"]["poll"]["id"] = Value::Null;
    let m = Mock::new()
        .respond("channels.getMessages", no_id)
        .respond("messages.getPollResults", batch(json!([full(Value::Null, 9)])));
    let r = run(&m, "get_poll_results", json!({"chat_id":7,"message_id":20}))
        .await
        .unwrap();
    assert_eq!(r["total_voters"], 4);
    assert_eq!(r["your_votes"], json!([]));
    assert_eq!(m.all().len(), 2);

    // Non-channel peers and Self also require the exact peer constructor and
    // identifier; Self reuses the message validated by its existing lookup.
    for (input, peer, self_lookup) in [
        (
            json!({"_":"inputPeerChat","chat_id":"7"}),
            json!({"_":"peerChat","chat_id":7}),
            false,
        ),
        (
            json!({"_":"inputPeerUser","user_id":"7","access_hash":"99"}),
            json!({"_":"peerUser","user_id":7}),
            false,
        ),
        (
            json!({"_":"inputPeerSelf"}),
            json!({"_":"peerUser","user_id":7}),
            true,
        ),
    ] {
        let mut direct = msg.clone();
        direct["messages"][0]["peer_id"] = peer.clone();
        let bound_result = bound(full(json!("12"), 2), peer, json!(20));
        let other_peer = bound(
            full(json!("12"), 99),
            json!({"_":"peerChannel","channel_id":7}),
            json!(20),
        );
        let fresh = batch(json!([other_peer, bound_result]));
        let mut m = Mock::new()
            .respond("messages.getMessages", direct)
            .respond("messages.getPollResults", fresh);
        m.peer = input;
        if self_lookup {
            m = m.respond("users.getUsers", json!([{"_":"user","id":"7"}]));
        }
        let r = run(&m, "get_poll_results", json!({"chat_id":7,"message_id":20}))
            .await
            .unwrap();
        assert_eq!(r["total_voters"], 2);
        assert_eq!(r["your_votes"], json!([1]));
        assert_eq!(m.count("messages.getMessages"), 1);
        assert_eq!(m.count("messages.getPollResults"), 1);
        let lookup_count = if self_lookup { 1 } else { 0 };
        assert_eq!(m.count("users.getUsers"), lookup_count);
        assert_eq!(m.all().len(), 2 + lookup_count);
    }
}

#[tokio::test]
async fn poll_voter_filter_sends_current_option_bytes() {
    let m = with_poll(poll());
    run(
        &m,
        "get_poll_voters",
        json!({"chat_id":7,"message_id":20,"option_index":1,"offset":"page2"}),
    )
    .await
    .unwrap();
    let r = m.request("messages.getPollVotes");
    assert_eq!(r["option"], json!([241, 2]));
    assert_eq!(r["offset"], "page2");
}
#[tokio::test]
async fn app_config_limit_is_read_once_per_backend_session() {
    let m = Mock::new().cached("advanced-poll-limit-cache").respond(
        "help.getAppConfig",
        json!({"config":{"value":[{"key":"poll_answers_max","value":{"value":12.0}}]}}),
    );
    run(&m, "create_poll", quiz_args()).await.unwrap();
    run(&m, "create_poll", quiz_args()).await.unwrap();
    assert_eq!(m.count("help.getAppConfig"), 1);
    assert_eq!(m.count("messages.sendMedia"), 2);
}
