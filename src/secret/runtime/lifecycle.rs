use super::{
    calls::{forget_closed, retire_after_close},
    export, *,
};
use serde_json::json;

impl SecretRuntime {
    pub(super) fn cleanup_key_pictures(&self, chat_id: i32) {
        let prefix = export::key_picture_prefix(&self.label, chat_id);
        if let Err(error) = export::cleanup_key_pictures(&self.state, &prefix, None) {
            tracing::warn!(chat_id, %error, "Could not remove cached secret-chat key picture");
        }
    }

    pub(super) async fn rekey_chat(&self, id: i32) -> Result<Value> {
        self.manager.rekey(id).await?;
        self.cleanup_key_pictures(id);
        Ok(
            json!({"chat_id":id,"rekey_started":true,"state":format!("{:?}",self.status(id)?.state)}),
        )
    }

    pub(super) async fn close_or_forget_chat(&self, method: &str, id: i32) -> Result<Value> {
        if method == "forget_secret_chat" {
            forget_closed(
                &self.transport,
                &self.history,
                id,
                self.manager.status(id)?.state,
            )?;
            self.cleanup_key_pictures(id);
            return Ok(
                json!({"chat_id":id,"closed":true,"forgotten":true,"protocol_tombstone_retained":true,"messages_removed":0}),
            );
        }
        let both = method == "delete_secret_chat_both_sides";
        retire_after_close(&self.transport, id, self.manager.close(id)).await?;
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
