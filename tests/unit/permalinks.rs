use super::*;

#[test]
fn parse_and_normalize_domain_accept_valid_and_reject_malformed_hosts() {
    assert_eq!(parse_domain(None), Ok("t.me".to_string()));
    assert_eq!(parse_domain(Some("")), Ok("t.me".to_string()));
    assert_eq!(parse_domain(Some("   ")), Ok("t.me".to_string()));

    for valid in [
        "tg.example",
        "TG.EXAMPLE",
        "https://tg.example",
        "https://tg.example/",
        "http://TG.EXAMPLE/",
        " tg.example/ ",
        "/tg.example/",
    ] {
        assert_eq!(
            parse_domain(Some(valid)),
            Ok("tg.example".to_string()),
            "{valid}"
        );
        assert_eq!(normalize_domain(Some(valid)), "tg.example");
    }

    for invalid in [
        "https://user@tg.example",
        "user:pass@tg.example",
        "https://tg.example/path",
        "tg.example/c/123",
        "https://tg.example?q=1",
        "https://tg.example#frag",
        "ftp://tg.example",
        "javascript:alert(1)",
        "https://",
        "/",
        "tg .example",
        "tg..example",
        "-tg.example",
        "tg_example.com",
        "tg.example:8443",
        "https:///tg.example",
        "localhost",
    ] {
        assert!(
            parse_domain(Some(invalid)).is_err(),
            "expected error for {invalid:?}"
        );
        assert_eq!(normalize_domain(Some(invalid)), "t.me");
    }
}

#[test]
fn channel_link_id_converts_marked_ids_and_preserves_bare_ids() {
    assert_eq!(channel_link_id(-1001234567890), 1234567890);
    assert_eq!(channel_link_id(-1_123_456_789_012), 123_456_789_012);
    assert_eq!(channel_link_id(1001234567), 1001234567);
    assert_eq!(channel_link_id(42), 42);
    assert_eq!(channel_link_id(-100), 0);
    assert_eq!(channel_link_id(-999888), 0);
    assert_eq!(channel_link_id(i64::MIN), 9_223_371_036_854_775_808_u64);
}

#[test]
fn marked_channel_permalinks_reverse_bot_api_id_arithmetic() {
    for bare in [
        1_i64,
        1_234_567_890,
        12_345_678_901,
        123_456_789_012,
        997_852_516_352,
        1_002_147_483_649,
        3_000_000_000_000,
    ] {
        let marked = -1_000_000_000_000 - bare;
        assert_eq!(channel_link_id(marked), bare as u64, "{marked}");
        assert_eq!(
            post_link(marked, 77, Some("t.me")),
            Ok(format!("https://t.me/c/{bare}/77"))
        );
        assert_eq!(
            post_link(marked, 77, Some("t.me")),
            post_link(bare, 77, Some("t.me"))
        );
    }
    for invalid in [-1_i64, -999_999_999_999, -1_000_000_000_000] {
        assert!(post_link(invalid, 77, Some("t.me")).is_err(), "{invalid}");
    }
}

#[test]
fn named_private_message_targets_do_not_receive_channel_post_links() {
    for username in [Some("alice"), Some("@alice"), None] {
        assert_eq!(
            message_permalink(
                MessagePermalinkTarget {
                    message_id: 9,
                    username,
                    chat_id: Some(55),
                    is_channel_or_supergroup: false,
                },
                Some("t.me"),
            ),
            None,
        );
    }
}

#[test]
fn builds_public_private_and_message_permalinks() {
    assert_eq!(
        public_link("news_room", Some("t.me")),
        Ok("https://t.me/news_room".into())
    );
    assert_eq!(
        public_link("@news_room", Some("tg.example")),
        Ok("https://tg.example/news_room".into())
    );
    assert_eq!(
        public_path_link(&["addstickers", "HotCherry"], Some("t.me")),
        Ok("https://t.me/addstickers/HotCherry".into())
    );
    assert_eq!(
        post_link(-1001234567890, 77, Some("t.me")),
        Ok("https://t.me/c/1234567890/77".into())
    );
    assert_eq!(
        post_link(1001234567, 77, Some("tg.example")),
        Ok("https://tg.example/c/1001234567/77".into())
    );
    assert!(post_link(-100123, 0, Some("t.me")).is_err());
    assert!(public_link("bad/seg", Some("t.me")).is_err());

    let pub_target = MessagePermalinkTarget {
        message_id: 7,
        username: Some("news"),
        chat_id: Some(-10099),
        is_channel_or_supergroup: true,
    };
    assert_eq!(
        message_permalink(pub_target, Some("tg.example")),
        Some("https://tg.example/news/7".into())
    );

    let priv_target = MessagePermalinkTarget {
        message_id: 9,
        username: None,
        chat_id: Some(-1_000_000_055_555),
        is_channel_or_supergroup: true,
    };
    assert_eq!(
        message_permalink(priv_target, Some("t.me")),
        Some("https://t.me/c/55555/9".into())
    );

    let dm_target = MessagePermalinkTarget {
        message_id: 9,
        username: None,
        chat_id: Some(12345),
        is_channel_or_supergroup: false,
    };
    assert_eq!(message_permalink(dm_target, Some("t.me")), None);
}

#[test]
fn public_username_accepts_posts_previews_and_configured_hosts() {
    for input in [
        " Ada ",
        "@Ada",
        "https://t.me/Ada/123?single",
        "t.me/s/Ada",
        "HTTPS://WWW.TELEGRAM.ME/s/Ada/42/?single#x",
        "http://T.ME/Ada/",
        "telegram.me/Ada#x",
        "www.t.me/Ada?start=1",
        "tg.example/s/Ada/1",
    ] {
        assert_eq!(
            normalize_public_username(input, Some("tg.example")).as_deref(),
            Some("Ada"),
            "{input}"
        );
    }
    assert_eq!(
        normalize_public_username("t.me/s/share/123", None).as_deref(),
        Some("share")
    );
}

#[test]
fn public_username_rejects_private_routes_and_malformed_links() {
    for route in [
        "+abc",
        "JoinChat/abc",
        "c/42/1",
        "addlist/1",
        "addstickers/1",
        "addemoji/1",
        "addtheme/1",
        "bg/1",
        "iv",
        "proxy",
        "socks",
        "share",
        "login/1",
        "nft/1",
        "giftcode/1",
        "boost/1",
        "m/1",
        "oauth",
        "invoice",
        "s/",
        "S/Ada",
        "Ada//",
        "Ada/12/13",
        "Ada/0",
        "Ada/-1",
        "Ada/١٢٣",
        "Ada/..",
        "Ada/%32",
        "Ada/abc",
        "12345",
        "@Ada",
        "Ada%2f123",
    ] {
        for host in ["t.me", "telegram.me", "tg.example"] {
            let input = format!("https://{host}/{route}");
            assert_eq!(
                normalize_public_username(&input, Some("tg.example")),
                None,
                "{input}"
            );
        }
    }
    for input in [
        "",
        "@@Ada",
        "https://evil.example/Ada",
        "https://t.me.evil.example/Ada",
        "https://t.me@evil.example/Ada",
        "https://evil@t.me/Ada",
        "t.me:443/Ada",
        "ftp://t.me/Ada",
        "https://t.me/../Ada",
        "t.me/A da",
        "t.me/Ada\\123",
    ] {
        assert_eq!(
            normalize_public_username(input, Some("t.me")),
            None,
            "{input}"
        );
    }
}

#[test]
fn username_prefix_recognition_validates_host_exactly() {
    for raw in [
        "@news_room",
        "t.me/news_room",
        "https://t.me/news_room",
        "http://T.ME/news_room",
        "news_room",
    ] {
        assert_eq!(
            strip_username_prefix(raw, Some("t.me")),
            "news_room",
            "{raw}"
        );
    }
    assert_eq!(
        strip_username_prefix("https://tg.example/news_room", Some("tg.example")),
        "news_room"
    );
    assert_eq!(
        strip_username_prefix("t.me/news_room", Some("tg.example")),
        "news_room"
    );
    assert_eq!(strip_username_prefix("tmember", Some("t.me")), "tmember");

    // Spoofed/foreign hosts must never be stripped
    assert_eq!(
        strip_username_prefix("https://t.me.evil.com/news_room", Some("t.me")),
        "https://t.me.evil.com/news_room"
    );
    assert_eq!(
        strip_username_prefix("https://t.me@evil.com/news_room", Some("t.me")),
        "https://t.me@evil.com/news_room"
    );
    assert_eq!(
        strip_username_prefix("https://other.example/news_room", Some("tg.example")),
        "https://other.example/news_room"
    );
    assert!(is_recognized_link_host("T.ME", Some("tg.example")));
    assert!(is_recognized_link_host("tg.example", Some("tg.example")));
    assert!(!is_recognized_link_host(
        "t.me.evil.com",
        Some("tg.example")
    ));
    assert_eq!(username_prefixes(Some("t.me")).len(), 3);
    assert_eq!(username_prefixes(Some("tg.example")).len(), 6);
}
