use super::{
    calls::{forget_closed, retire_after_close},
    export, *,
};
use numera_grammers_secret_chat::manager::TransferConfig;
use serde_json::json;

pub(super) fn initial_transfer_config() -> TransferConfig {
    let parse_usize = |key: &str, default: usize| {
        std::env::var(key)
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(default)
    };
    let parse_u64 = |key: &str, default: u64| {
        std::env::var(key)
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(default)
    };
    TransferConfig {
        upload_workers: parse_usize("TELEGRAM_SECRET_UPLOAD_WORKERS", 8),
        download_workers: parse_usize("TELEGRAM_SECRET_DOWNLOAD_WORKERS", 8),
        max_concurrent_transfers: parse_usize("TELEGRAM_SECRET_MAX_CONCURRENT_TRANSFERS", 4),
        part_retries: parse_usize("TELEGRAM_SECRET_PART_RETRIES", 3),
        max_flood_wait_seconds: parse_u64("TELEGRAM_SECRET_MAX_FLOOD_WAIT_SECONDS", 30),
    }
    .sanitized()
}

pub(super) fn transfer_config_json(cfg: TransferConfig) -> Value {
    json!({
        "upload_workers": cfg.upload_workers,
        "download_workers": cfg.download_workers,
        "max_concurrent_transfers": cfg.max_concurrent_transfers,
        "part_retries": cfg.part_retries,
        "max_flood_wait_seconds": cfg.max_flood_wait_seconds,
    })
}

pub(super) fn apply_transfer_config_args(
    manager: &StrongSecretChatManager,
    args: &Value,
) -> Result<bool> {
    let mut cfg = manager.transfer_config();
    let mut changed = false;
    for (key, field) in [
        ("upload_workers", &mut cfg.upload_workers),
        ("download_workers", &mut cfg.download_workers),
        (
            "max_concurrent_transfers",
            &mut cfg.max_concurrent_transfers,
        ),
        ("part_retries", &mut cfg.part_retries),
    ] {
        if let Some(raw) = args.get(key).filter(|v| !v.is_null()) {
            let parsed = raw
                .as_u64()
                .context(format!("{key} must be a non-negative integer"))?;
            *field = usize::try_from(parsed)?;
            changed = true;
        }
    }
    if let Some(raw) = args.get("max_flood_wait_seconds").filter(|v| !v.is_null()) {
        cfg.max_flood_wait_seconds = raw
            .as_u64()
            .context("max_flood_wait_seconds must be a non-negative integer")?;
        changed = true;
    }
    if changed {
        manager.set_transfer_config(cfg.sanitized())?;
    }
    Ok(changed)
}

impl SecretRuntime {
    pub(super) fn cleanup_key_pictures(&self, chat_id: i32) {
        let prefix = export::key_picture_prefix(&self.label, chat_id);
        if export::cleanup_key_pictures(&self.state, &prefix, None).is_err() {
            tracing::warn!("Could not remove cached secret-chat key picture");
        }
    }

    pub(super) async fn rekey_chat(&self, id: i32) -> Result<Value> {
        self.manager.rekey(id).await?;
        self.cleanup_key_pictures(id);
        Ok(
            json!({"chat_id":id,"rekey_started":true,"state":format!("{:?}",self.status(id)?.state)}),
        )
    }

    pub(super) fn is_chat_closed_tombstone(&self, chat: &ChatSnapshot) -> bool {
        chat.state == ChatState::Closed
            || self.history.is_closed_tombstone(chat.id).unwrap_or(false)
            || (chat.paused
                && self
                    .manager
                    .pause_status(chat.id)
                    .ok()
                    .is_some_and(|p| p.paused && !p.resumable))
    }

    pub(super) fn list_chats_json(&self, include_closed: bool) -> Result<Value> {
        let mut rows = Vec::new();
        let mut hidden = 0usize;
        for chat in self.manager.list()? {
            if self.history.is_forgotten(chat.id)? {
                continue;
            }
            let closed = self.is_chat_closed_tombstone(&chat);
            if closed && !include_closed {
                hidden += 1;
                continue;
            }
            let mut row = super::accept::snapshot(chat);
            if closed {
                row["state"] = json!("closed");
                row["closed"] = json!(true);
                row["protocol_tombstone_retained"] = json!(true);
            }
            rows.push(row);
        }
        Ok(json!({"chats":rows,"closed_tombstones_hidden":hidden}))
    }

    pub(super) async fn chat_status_json(&self, id: i32) -> Result<Value> {
        let chat = self.status(id)?;
        let suspended = self.manager.is_suspended(id)?;
        let closed = self.is_chat_closed_tombstone(&chat);
        let mut status = super::accept::snapshot(chat);
        status["suspended"] = json!(suspended);
        status["backend_version"] = self.upgrade.json()["backend_version"].clone();
        if let Ok(map) = self.peer_read.lock()
            && let Some(&(max_date, read_at)) = map.get(&id)
        {
            status["peer_read_max_date"] = json!(max_date);
            status["peer_read_at"] = json!(read_at);
        }
        let typing_recent = self
            .peer_typing
            .lock()
            .ok()
            .and_then(|map| map.get(&id).copied())
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(6));
        status["peer_typing_recent"] = json!(typing_recent);
        if closed {
            status["state"] = json!("closed");
            status["closed"] = json!(true);
            status["protocol_tombstone_retained"] = json!(true);
        }
        status["key_picture_path"] = json!(self.key_picture(id).await?);
        Ok(status)
    }

    pub(super) async fn close_or_forget_chat(&self, method: &str, id: i32) -> Result<Value> {
        if method == "forget_secret_chat" {
            let state = self.manager.status(id)?.state;
            let closed =
                state == ChatState::Closed || self.history.is_closed_tombstone(id).unwrap_or(false);
            ensure!(closed, "Only a closed secret chat can be forgotten");
            forget_closed(&self.transport, &self.history, id, ChatState::Closed)?;
            self.cleanup_key_pictures(id);
            return Ok(
                json!({"chat_id":id,"closed":true,"forgotten":true,"protocol_tombstone_retained":true,"messages_removed":0}),
            );
        }
        let both = method == "delete_secret_chat_both_sides";
        retire_after_close(&self.transport, id, self.manager.close(id)).await?;
        let _ = self.history.mark_closed_tombstone(id);
        self.cleanup_key_pictures(id);
        let result = self
            .client
            .invoke(&tl::functions::messages::DiscardEncryption {
                delete_history: both,
                chat_id: id,
            })
            .await;
        let removed = if method != "close_secret_chat" {
            self.history.erase_local_chat(id)?
        } else {
            0
        };
        let remote_confirmed = matches!(result, Ok(true));
        Ok(
            json!({"chat_id":id,"closed":true,"remote_confirmed":remote_confirmed,"remote_outcome":if remote_confirmed {"confirmed"} else {"unconfirmed"},"messages_removed":removed,"protocol_tombstone_retained":true}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_transfer_config_matches_v100_concurrency_targets() {
        let cfg = initial_transfer_config();
        assert!((1..=16).contains(&cfg.upload_workers));
        assert!((1..=16).contains(&cfg.download_workers));
        assert!((1..=16).contains(&cfg.max_concurrent_transfers));
        assert!(cfg.part_retries <= 8);
        assert!(cfg.max_flood_wait_seconds <= 120);
        let j = transfer_config_json(TransferConfig::default());
        assert_eq!(j["upload_workers"], 8);
        assert_eq!(j["download_workers"], 8);
        assert_eq!(j["max_concurrent_transfers"], 4);
        assert_eq!(j["part_retries"], 3);
        assert_eq!(j["max_flood_wait_seconds"], 30);
    }
}
