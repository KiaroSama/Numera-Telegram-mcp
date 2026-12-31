//! Cached access-policy resolver for background update delivery (`BUG-A-07`).
//!
//! Background update streams previously read raw unresolved `AccessPolicy::from_environment()`,
//! dropping updates for `TELEGRAM_ALLOWED_FOLDERS`-only chats and leaking updates from
//! username-blocked chats when the update peer map omitted the username.

use crate::server::access::AccessPolicy;
use grammers_client::Client;
use grammers_tl_types as tl;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

const REFRESH_INTERVAL: Duration = Duration::from_secs(60);

pub(super) struct CachedUpdatePolicy {
    resolved: Option<AccessPolicy>,
    fingerprint: BTreeMap<String, String>,
    refreshed_at: Option<Instant>,
}

impl Default for CachedUpdatePolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl CachedUpdatePolicy {
    pub(super) fn new() -> Self {
        Self {
            resolved: None,
            fingerprint: BTreeMap::new(),
            refreshed_at: None,
        }
    }

    pub(super) async fn current(&mut self, client: &Client) -> anyhow::Result<AccessPolicy> {
        let fingerprint = policy_env_fingerprint();
        let fresh = self
            .refreshed_at
            .is_some_and(|at| at.elapsed() < REFRESH_INTERVAL && self.fingerprint == fingerprint);
        if fresh && let Some(policy) = &self.resolved {
            return Ok(policy.clone());
        }
        let raw = AccessPolicy::from_environment()?;
        let (policy, _degraded) = resolve_for_updates(client, raw).await;
        self.resolved = Some(policy.clone());
        self.fingerprint = fingerprint;
        self.refreshed_at = Some(Instant::now());
        Ok(policy)
    }
}

fn policy_env_fingerprint() -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for key in [
        "TELEGRAM_ALLOWED_CHAT_IDS",
        "TELEGRAM_ALLOWED_FOLDERS",
        "TELEGRAM_BLOCKED_CHAT_IDS",
        "TELEGRAM_READ_ONLY",
    ] {
        if let Ok(val) = std::env::var(key) {
            out.insert(key.to_owned(), val);
        }
    }
    out
}

pub(super) async fn resolve_for_updates(
    client: &Client,
    mut policy: AccessPolicy,
) -> (AccessPolicy, bool) {
    let mut degraded = false;
    let blocked_usernames = policy.blocked_usernames();
    let mut extra_blocked = BTreeSet::new();
    for username in blocked_usernames {
        match resolve_username_to_marked_id(client, &username).await {
            Ok(Some(id)) => {
                extra_blocked.insert(id);
            }
            Ok(None) | Err(_) => {
                degraded = true;
                tracing::debug!(
                    "Background update policy could not resolve a blocked username; failing closed for unknown updates"
                );
            }
        }
    }
    policy.extend_blocked_ids(extra_blocked);
    if !policy.allowed_folder_names().is_empty() {
        match resolve_allowed_folder_ids(client, policy.allowed_folder_names()).await {
            Ok(ids) => policy.extend_allowed_ids(ids),
            Err(_) => {
                tracing::debug!(
                    "Background update policy could not resolve allowed folders; keeping existing allowlist"
                );
            }
        }
    }
    if degraded {
        policy.mark_updates_blocklist_degraded();
    }
    (policy, degraded)
}

async fn resolve_username_to_marked_id(
    client: &Client,
    username: &str,
) -> anyhow::Result<Option<String>> {
    let clean = username.trim().trim_start_matches('@');
    if clean.is_empty() {
        return Ok(None);
    }
    let resolved = client
        .invoke(&tl::functions::contacts::ResolveUsername {
            username: clean.to_owned(),
            referer: None,
        })
        .await?;
    let tl::enums::contacts::ResolvedPeer::Peer(peer) = resolved;
    let marked = match peer.peer {
        tl::enums::Peer::User(u) => Some(u.user_id.to_string()),
        tl::enums::Peer::Chat(c) => Some((-c.chat_id).to_string()),
        tl::enums::Peer::Channel(c) => (-1_000_000_000_000i64)
            .checked_sub(c.channel_id)
            .map(|id| id.to_string()),
    };
    Ok(marked)
}

async fn resolve_allowed_folder_ids(
    client: &Client,
    names: &[String],
) -> anyhow::Result<BTreeSet<String>> {
    let tl::enums::messages::DialogFilters::Filters(filters) = client
        .invoke(&tl::functions::messages::GetDialogFilters {})
        .await?;
    let wanted: BTreeSet<String> = names
        .iter()
        .map(|n| n.trim().to_ascii_lowercase())
        .collect();
    let mut ids = BTreeSet::new();
    for filter in filters.filters {
        let (f_id, title_obj, include_peers, pinned_peers, exclude_peers) = match filter {
            tl::enums::DialogFilter::Filter(f) => (
                f.id,
                f.title,
                f.include_peers,
                f.pinned_peers,
                f.exclude_peers,
            ),
            tl::enums::DialogFilter::Chatlist(c) => {
                (c.id, c.title, c.include_peers, c.pinned_peers, Vec::new())
            }
            tl::enums::DialogFilter::Default => continue,
        };
        let tl::enums::TextWithEntities::Entities(title_obj) = title_obj;
        let title = title_obj.text.trim().to_ascii_lowercase();
        let id_str = f_id.to_string();
        if !wanted.contains(&title) && !wanted.contains(&id_str) {
            continue;
        }
        let excluded: BTreeSet<String> = exclude_peers
            .iter()
            .filter_map(input_peer_to_marked_id)
            .collect();
        let mut self_id: Option<String> = None;
        for input_peer in include_peers.into_iter().chain(pinned_peers) {
            if matches!(input_peer, tl::enums::InputPeer::PeerSelf) {
                if self_id.is_none()
                    && let Ok(me) = client.get_me().await
                {
                    self_id = Some(me.raw.id().to_string());
                }
                if let Some(ref id) = self_id
                    && !excluded.contains(id)
                {
                    ids.insert(id.clone());
                }
                continue;
            }
            if let Some(marked) = input_peer_to_marked_id(&input_peer)
                && !excluded.contains(&marked)
            {
                ids.insert(marked);
            }
        }
    }
    Ok(ids)
}

fn input_peer_to_marked_id(peer: &tl::enums::InputPeer) -> Option<String> {
    match peer {
        tl::enums::InputPeer::User(u) => Some(u.user_id.to_string()),
        tl::enums::InputPeer::Chat(c) => Some((-c.chat_id).to_string()),
        tl::enums::InputPeer::Channel(c) => (-1_000_000_000_000i64)
            .checked_sub(c.channel_id)
            .map(|id| id.to_string()),
        tl::enums::InputPeer::UserFromMessage(u) => Some(u.user_id.to_string()),
        tl::enums::InputPeer::ChannelFromMessage(c) => (-1_000_000_000_000i64)
            .checked_sub(c.channel_id)
            .map(|id| id.to_string()),
        _ => None,
    }
}
