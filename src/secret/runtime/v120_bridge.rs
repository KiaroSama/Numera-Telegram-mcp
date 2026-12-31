//! Integration helpers for `numera-grammers-secret-chat v1.2.0` features:
//! FFmpeg thumbnail provider, monotonic transfer progress forwarding, and
//! durable ingress diagnostics JSON.
use super::media_prep;
use numera_grammers_secret_chat::{
    manager::StrongSecretChatManager,
    media::{
        GeneratedThumbnail, MediaKind, ThumbnailProvider, TransferDirection,
        scope_transfer_progress,
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
};

pub(super) struct FfmpegThumbnailProvider;

impl ThumbnailProvider for FfmpegThumbnailProvider {
    fn generate(
        &self,
        kind: MediaKind,
        path: Option<&Path>,
        _mime: &str,
    ) -> Option<GeneratedThumbnail> {
        if !matches!(
            kind,
            MediaKind::Video | MediaKind::VideoNote | MediaKind::Animation
        ) {
            return None;
        }
        let path = path?;
        let frame = media_prep::extract_video_frame(path)?;
        let (jpeg_bytes, width, height) = media_prep::encode_jpeg_under_limit(
            &frame,
            media_prep::MEDIA_THUMB_MAX_DIM,
            media_prep::MEDIA_THUMB_MAX_BYTES,
        )?;
        Some(GeneratedThumbnail {
            jpeg_bytes,
            width,
            height,
        })
    }
}

/// Bridges `numera-grammers-secret-chat` transfer progress events into MCP
/// `notifications/progress` with strictly monotonic multi-transfer aggregation.
pub(in crate::secret::runtime) async fn scope_secret_progress<F, T>(
    batch_total_bytes: Option<u64>,
    future: F,
) -> T
where
    F: std::future::Future<Output = T>,
{
    let Some(reporter) = crate::server::request_context::current_progress_reporter() else {
        return future.await;
    };
    let handle = tokio::runtime::Handle::current();
    let tracker = Arc::new(Mutex::new(BTreeMap::<u64, (u64, u64)>::new()));
    scope_transfer_progress(
        move |p| {
            let Ok(mut map) = tracker.lock() else {
                return;
            };
            map.insert(p.transfer_id, (p.bytes_done, p.bytes_total));
            let done: u64 = map.values().map(|&(d, _)| d).sum();
            let observed_total: u64 = map.values().map(|&(_, t)| t).sum();
            let total = batch_total_bytes.map_or(observed_total, |f| f.max(observed_total));
            let stage = match p.direction {
                TransferDirection::Upload => "uploading",
                TransferDirection::Download => "downloading",
            };
            let force = p.bytes_total > 0 && p.bytes_done >= p.bytes_total;
            reporter.emit_nonblocking(
                &handle,
                done as f64,
                (total > 0).then_some(total as f64),
                stage,
                force,
            );
        },
        future,
    )
    .await
}

pub(in crate::secret::runtime) fn ingress_diagnostics_json(
    manager: &StrongSecretChatManager,
) -> Option<Value> {
    let diag = manager.ingress_diagnostics().ok()?;
    let deferred: serde_json::Map<String, Value> = diag
        .deferred_rows_by_chat
        .into_iter()
        .map(|(k, v)| (k.to_string(), json!(v)))
        .collect();
    Some(json!({
        "total_bytes": diag.total_bytes,
        "batch_count": diag.batch_count,
        "input_count": diag.input_count,
        "deferred_rows_by_chat": deferred,
        "oldest_batch_age_ms": diag.oldest_batch_age_ms,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn thumbnail_provider_and_progress_bridge_basics() {
        let provider = FfmpegThumbnailProvider;
        assert!(
            provider
                .generate(MediaKind::Photo, None, "image/jpeg")
                .is_none()
        );
        assert!(
            provider
                .generate(MediaKind::Video, None, "video/mp4")
                .is_none()
        );
        assert!(
            provider
                .generate(
                    MediaKind::Video,
                    Some(Path::new("nonexistent-numera-thumb-fixture.mp4")),
                    "video/mp4",
                )
                .is_none()
        );
        assert_eq!(scope_secret_progress(Some(100), async { 42 }).await, 42);
    }
}
