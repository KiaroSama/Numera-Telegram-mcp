use super::*;
use anyhow::Context;
use std::{
    collections::HashSet,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::time::{Instant, timeout};
static ACTIVE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
struct Slot(String);
impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE.lock() {
            active.remove(&self.0);
        }
    }
}
struct Clear {
    slot: Option<Slot>,
    api: Option<Arc<dyn Telegram>>,
    request: Value,
    guard: Option<Arc<dyn Send + Sync>>,
}
impl Drop for Clear {
    fn drop(&mut self) {
        if let (Some(slot), Some(api), Ok(runtime)) = (
            self.slot.take(),
            self.api.take(),
            tokio::runtime::Handle::try_current(),
        ) {
            let req = self.request.take();
            let guard = self.guard.take();
            runtime.spawn(async move {
                let _slot = slot;
                let _guard = guard;
                let _ = timeout(
                    Duration::from_secs(3),
                    api.invoke("messages.setTyping", req),
                )
                .await;
            });
        }
    }
}
/// Map a human-readable status action name to its Telegram `SendMessageAction` TL object (Chigwell #728).
pub(super) fn typing_action_tl(name: &str) -> Result<Value> {
    let kind = match name.trim().to_ascii_lowercase().as_str() {
        "typing" => "sendMessageTypingAction",
        "record_audio" | "recording_voice" => "sendMessageRecordAudioAction",
        "record_video" | "recording_video" => "sendMessageRecordVideoAction",
        "record_round" | "recording_round" => "sendMessageRecordRoundAction",
        "upload_photo" | "uploading_photo" => "sendMessageUploadPhotoAction",
        "upload_video" | "uploading_video" => "sendMessageUploadVideoAction",
        "upload_audio" | "uploading_audio" => "sendMessageUploadAudioAction",
        "upload_document" | "uploading_document" => "sendMessageUploadDocumentAction",
        "choose_sticker" => "sendMessageChooseStickerAction",
        "cancel" => "sendMessageCancelAction",
        other => anyhow::bail!("Unsupported chat status action: {other}"),
    };
    Ok(json!({"_": kind}))
}

/// Sends a message after a bounded typing indicator delay (`1..=10s`, Chigwell #728).
pub(super) async fn send_like_human(api: &dyn Telegram, a: &Value) -> Result<Value> {
    let text = args::text(a, "message")?;
    let seconds = a
        .get("typing_seconds")
        .and_then(Value::as_f64)
        .unwrap_or_else(|| (text.chars().count() as f64 / 12.0).clamp(1.0, 5.0));
    ensure!(
        seconds.is_finite() && (0.5..=10.0).contains(&seconds),
        "typing_seconds must be between 0.5 and 10"
    );
    let mut typing_args = json!({
        "chat_id": a["chat_id"],
        "seconds": seconds,
    });
    if let Some(topic) = a.get("topic_id").filter(|v| !v.is_null()) {
        typing_args["topic_id"] = topic.clone();
    }
    if let Some(acc) = a.get("account").filter(|v| !v.is_null()) {
        typing_args["account"] = acc.clone();
    }
    let _ = run(api, &typing_args).await?;
    super::super::write::call(api, "send_message", a)
        .await
        .context("send_message handler unavailable")?
}

pub(super) async fn show_chat_status(api: &dyn Telegram, a: &Value) -> Result<Value> {
    let action_name = a.get("action").and_then(Value::as_str).unwrap_or("typing");
    let action_tl = typing_action_tl(action_name)?;
    let peer = args::peer(api, a, "chat_id").await?;
    let topic = a
        .get("topic_id")
        .filter(|v| !v.is_null())
        .map(|_| args::integer(a, "topic_id", 0))
        .transpose()?;
    let mut req = json!({"peer": peer, "action": action_tl});
    if let Some(t) = topic.filter(|&t| t > 0) {
        req["top_msg_id"] = json!(t);
    }
    let ok = api.invoke("messages.setTyping", req).await?;
    Ok(json!({
        "shown": action_name.trim().to_ascii_lowercase(),
        "ok": ok == true,
    }))
}

pub(super) async fn run(api: &dyn Telegram, a: &Value) -> Result<Value> {
    let (seconds, topic) = validate_typing(a)?;
    let peer = args::peer(api, a, "chat_id").await?;
    let key = json!([
        api.cache_key(),
        a["account"],
        crate::server::access::marked_peer(&peer).unwrap_or_else(|| peer.to_string()),
        topic
    ])
    .to_string();
    ensure!(
        ACTIVE
            .lock()
            .map_err(|_| anyhow::anyhow!("Typing state unavailable"))?
            .insert(key.clone()),
        "Another typing indicator is active in this chat or topic"
    );
    let mut req = json!({"peer":peer,"action":{"_":"sendMessageTypingAction"}});
    if let Some(topic) = topic {
        req["top_msg_id"] = json!(topic);
    }
    let mut stop = req.clone();
    stop["action"] = json!({"_":"sendMessageCancelAction"});
    let mut clear = Clear {
        slot: Some(Slot(key)),
        api: api.clone_handle(),
        request: stop.clone(),
        guard: api.operation_guard(),
    };
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    loop {
        api.invoke("messages.setTyping", req.clone()).await?;
        let now = Instant::now();
        if now >= end {
            break;
        }
        tokio::time::sleep_until((now + Duration::from_secs(4)).min(end)).await;
        if Instant::now() >= end {
            break;
        }
    }
    let result = timeout(
        Duration::from_secs(3),
        api.invoke("messages.setTyping", stop),
    )
    .await;
    clear.api = None;
    result.map_err(|_| anyhow::anyhow!("Timed out clearing typing indicator"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;

    #[derive(Default)]
    struct MockTyping {
        calls: Mutex<Vec<(String, Value)>>,
    }

    #[async_trait]
    impl Telegram for MockTyping {
        async fn invoke(&self, method: &str, params: Value) -> Result<Value> {
            self.calls.lock().unwrap().push((method.to_owned(), params));
            match method {
                "messages.setTyping" => Ok(json!(true)),
                "messages.sendMessage" => Ok(json!({"_":"updates","updates":[]})),
                other => anyhow::bail!("unexpected method {other}"),
            }
        }

        async fn resolve_peer(&self, input: &Value) -> Result<Value> {
            Ok(json!({"_":"inputPeerUser","user_id":input.clone(),"access_hash":"1"}))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn typing_action_show_status_and_send_like_human() {
        for (input, expected) in [
            ("typing", "sendMessageTypingAction"),
            ("record_audio", "sendMessageRecordAudioAction"),
            ("recording_voice", "sendMessageRecordAudioAction"),
            ("record_video", "sendMessageRecordVideoAction"),
            ("recording_round", "sendMessageRecordRoundAction"),
            ("upload_photo", "sendMessageUploadPhotoAction"),
            ("uploading_video", "sendMessageUploadVideoAction"),
            ("upload_audio", "sendMessageUploadAudioAction"),
            ("uploading_document", "sendMessageUploadDocumentAction"),
            ("choose_sticker", "sendMessageChooseStickerAction"),
            ("cancel", "sendMessageCancelAction"),
        ] {
            assert_eq!(typing_action_tl(input).unwrap()["_"], expected);
        }
        assert!(typing_action_tl("unknown_action").is_err());

        let mock = MockTyping::default();
        let shown = show_chat_status(
            &mock,
            &json!({"chat_id": 7, "action": "upload_photo", "topic_id": 3}),
        )
        .await
        .unwrap();
        assert_eq!(shown["shown"], "upload_photo");
        assert_eq!(shown["ok"], true);
        let calls = mock.calls.lock().unwrap().clone();
        assert_eq!(calls[0].0, "messages.setTyping");
        assert_eq!(calls[0].1["top_msg_id"], 3);

        assert!(
            send_like_human(
                &mock,
                &json!({"chat_id": 7, "message": "hi", "typing_seconds": 15.0}),
            )
            .await
            .is_err()
        );

        let sent = send_like_human(
            &mock,
            &json!({"chat_id": 7, "message": "hi", "typing_seconds": 0.5}),
        )
        .await
        .unwrap();
        assert_eq!(sent["_"], "updates");
    }
}
