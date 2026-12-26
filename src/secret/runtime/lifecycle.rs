use super::{
    calls::{forget_closed, retire_after_close},
    export, *,
};
use serde_json::json;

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
