//! TTL-cached (`15 min`) dialog snapshot keyed by `(account, policy_fingerprint)`
//! to prevent chat drift and duplicates across multi-page dialog scans (Chigwell #649).
use crate::backend::Telegram;
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

const SNAPSHOT_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_SNAPSHOTS: usize = 32;

struct Entry {
    created: Instant,
    dialogs: Vec<Value>,
}

static SNAPSHOTS: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(Default::default);

pub async fn get_dialogs_snapshot(
    api: &dyn Telegram,
    account: &str,
    policy_fingerprint: &str,
    args: &Value,
) -> Result<Value> {
    let refresh = crate::args::boolean(args, "refresh", false)?;
    let offset = crate::args::integer(args, "offset", 0)?.max(0) as usize;
    let limit = crate::args::integer(args, "limit", 50)?.clamp(1, 200) as usize;
    let key = format!("{account}\0{policy_fingerprint}");
    let cached = if !refresh {
        SNAPSHOTS.lock().ok().and_then(|map| {
            map.get(&key)
                .filter(|e| e.created.elapsed() < SNAPSHOT_TTL)
                .map(|e| (e.dialogs.clone(), e.created.elapsed().as_secs()))
        })
    } else {
        None
    };
    let (dialogs, age_seconds, from_cache) = if let Some((rows, age)) = cached {
        (rows, age, true)
    } else {
        let mut collected = Vec::new();
        let mut offset_date = 0i64;
        let mut offset_id = 0i64;
        let mut offset_peer = json!({"_":"inputPeerEmpty"});
        for _ in 0..20 {
            let page = api
                .invoke(
                    "messages.getDialogs",
                    json!({
                        "offset_date": offset_date,
                        "offset_id": offset_id,
                        "offset_peer": offset_peer,
                        "limit": 100,
                        "hash": 0,
                    }),
                )
                .await?;
            let batch = page["dialogs"].as_array().cloned().unwrap_or_default();
            if batch.is_empty() {
                break;
            }
            let msgs = page["messages"].as_array();
            if let Some(last) = batch.last() {
                offset_id = last["top_message"].as_i64().unwrap_or(0);
                offset_peer = last["peer"].clone();
                if let Some(date) = msgs
                    .and_then(|list| list.iter().find(|m| m["id"].as_i64() == Some(offset_id)))
                    .and_then(|m| m["date"].as_i64())
                {
                    offset_date = date;
                }
            }
            let count = batch.len();
            collected.extend(batch);
            if count < 100 {
                break;
            }
        }
        if let Ok(mut map) = SNAPSHOTS.lock() {
            if map.len() >= MAX_SNAPSHOTS {
                map.retain(|_, e| e.created.elapsed() < SNAPSHOT_TTL);
            }
            if map.len() >= MAX_SNAPSHOTS
                && let Some(oldest_key) = map
                    .iter()
                    .min_by_key(|(_, e)| e.created)
                    .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
            map.insert(
                key,
                Entry {
                    created: Instant::now(),
                    dialogs: collected.clone(),
                },
            );
        }
        (collected, 0, false)
    };
    let total = dialogs.len();
    let page: Vec<Value> = dialogs.into_iter().skip(offset).take(limit).collect();
    let next_offset = offset + page.len();
    Ok(json!({
        "total": total,
        "offset": offset,
        "returned": page.len(),
        "next_offset": (next_offset < total).then_some(next_offset),
        "has_more": next_offset < total,
        "cached": from_cache,
        "age_seconds": age_seconds,
        "ttl_seconds": SNAPSHOT_TTL.as_secs(),
        "dialogs": page,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockDialogs {
        calls: AtomicUsize,
    }

    #[async_trait]
    impl Telegram for MockDialogs {
        async fn invoke(&self, method: &str, _params: Value) -> Result<Value> {
            assert_eq!(method, "messages.getDialogs");
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(json!({
                "dialogs": [
                    {"peer": {"_": "inputPeerUser", "user_id": 1, "access_hash": 1}, "top_message": 11},
                    {"peer": {"_": "inputPeerUser", "user_id": 2, "access_hash": 2}, "top_message": 12},
                    {"peer": {"_": "inputPeerUser", "user_id": 3, "access_hash": 3}, "top_message": 13}
                ],
                "messages": [
                    {"id": 13, "date": 1700000000}
                ]
            }))
        }

        async fn resolve_peer(&self, input: &Value) -> Result<Value> {
            Ok(input.clone())
        }
    }

    #[tokio::test]
    async fn snapshot_caches_paginates_and_refreshes() {
        let mock = MockDialogs {
            calls: AtomicUsize::new(0),
        };
        let first = get_dialogs_snapshot(
            &mock,
            "test_acct_snap",
            "fp1",
            &json!({"offset": 0, "limit": 2}),
        )
        .await
        .unwrap();
        assert_eq!(first["total"], 3);
        assert_eq!(first["returned"], 2);
        assert_eq!(first["has_more"], true);
        assert_eq!(first["next_offset"], 2);
        assert_eq!(first["cached"], false);
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);

        let second = get_dialogs_snapshot(
            &mock,
            "test_acct_snap",
            "fp1",
            &json!({"offset": 2, "limit": 2}),
        )
        .await
        .unwrap();
        assert_eq!(second["cached"], true);
        assert_eq!(second["returned"], 1);
        assert_eq!(second["has_more"], false);
        assert_eq!(second["next_offset"], Value::Null);
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);

        let refreshed = get_dialogs_snapshot(
            &mock,
            "test_acct_snap",
            "fp1",
            &json!({"refresh": true, "offset": 0, "limit": 5}),
        )
        .await
        .unwrap();
        assert_eq!(refreshed["cached"], false);
        assert_eq!(refreshed["returned"], 3);
        assert_eq!(mock.calls.load(Ordering::SeqCst), 2);
    }
}
