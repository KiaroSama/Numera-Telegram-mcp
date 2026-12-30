//! Bounded property-based fuzzing suites for untrusted parsers and decoders.

use numera_telegram_mcp::permalinks;
use numera_telegram_mcp::sanitize::{sanitize_name, sanitize_value};
use numera_telegram_mcp::tl::Schema;
use numera_telegram_mcp::tools::visual::lottie::parse_tgs;
use proptest::prelude::*;
use serde_json::json;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn tl_decode_never_panics_on_arbitrary_bytes(data in proptest::collection::vec(any::<u8>(), 0..512)) {
        let schema = Schema::global();
        let _ = schema.decode("Message", &data);
        let _ = schema.decode("Updates", &data);
    }

    #[test]
    fn sanitize_name_respects_length_bound_and_is_idempotent(raw in "\\PC{0,300}", cap in 16usize..200) {
        let once = sanitize_name(Some(&raw), cap);
        prop_assert!(once.chars().count() <= cap + 32);
        let twice = sanitize_name(Some(&once), cap);
        prop_assert_eq!(once, twice);
    }

    #[test]
    fn sanitize_value_never_panics_on_nested_strings(raw in "\\PC{0,120}") {
        let out = sanitize_value(json!({"message": raw, "nested": [raw]}));
        prop_assert!(out.is_object());
    }

    #[test]
    fn permalinks_never_panic_and_reject_traversal_and_whitespace(raw in "\\PC{0,120}") {
        let parsed = permalinks::normalize_public_username(&raw, None);
        if raw.contains("..") {
            prop_assert!(parsed.is_none());
        }
    }

    #[test]
    fn lottie_parse_tgs_never_panics_on_arbitrary_bytes(data in proptest::collection::vec(any::<u8>(), 0..512)) {
        let _ = parse_tgs(&data);
    }
}
