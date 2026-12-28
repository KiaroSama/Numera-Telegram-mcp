//! One-step in-memory decrypted secret-chat media inspection and local-only
//! Whisper transcription (`MCP-v3141-02`). Secret media never leaves the device
//! or invokes hosted/cloud transcription services.
use super::super::{arguments::*, external::map_media_error, *};
use crate::{
    documents::{MAX_DOCUMENT_BYTES, PdfWorker, bounded_text, decode_text},
    secret::history::StoredSecretMedia,
    tools::messaging::media::previews,
};
use serde_json::json;
use zeroize::Zeroizing;

const MAX_INSPECT_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_INSPECT_BYTES: usize = MAX_DOCUMENT_BYTES as usize;

pub(in crate::secret::runtime) struct InspectRequest<'a> {
    pub chat_id: i32,
    pub message_id: i64,
    pub storage: &'a str,
    pub ttl: u64,
    pub count: i64,
    pub max_dimension: i64,
    pub hint_filename: Option<&'a str>,
}

/// Classify decrypted secret-chat media bytes into `pdf`, `image`, `video_or_animation`,
/// or `text`, and produce a bounded inspection payload without persisting bytes to disk.
pub(in crate::secret::runtime) async fn render_inspected_bytes(
    bytes: &[u8],
    req: InspectRequest<'_>,
) -> Result<Value> {
    let InspectRequest {
        chat_id,
        message_id,
        storage,
        ttl,
        count,
        max_dimension,
        hint_filename,
    } = req;
    ensure!(!bytes.is_empty(), "Decrypted secret media was empty");
    let mut metadata = json!({
        "chat_id": lifted(chat_id),
        "secret_chat_id": chat_id,
        "message_id": message_id,
        "message_id_str": message_id.to_string(),
        "bytes": bytes.len(),
        "storage": storage,
        "stored": false,
        "untrusted": true,
    });
    if let Some(name) = hint_filename.filter(|s| !s.is_empty()) {
        metadata["filename"] = json!(name);
    }
    if ttl > 0 {
        metadata["self_destructs_after_seconds"] = json!(ttl);
        metadata["timed_media"] = json!(true);
        metadata["can_be_saved"] = json!(false);
    }
    if bytes.starts_with(b"%PDF-") {
        let content = PdfWorker::current()?.extract(bytes).await?;
        metadata["kind"] = json!("pdf");
        return Ok(json!({
            "text": content["text"],
            "truncated": content["truncated"],
            "reason": content["reason"],
            "metadata": metadata,
        }));
    }
    let suffix = hint_filename
        .and_then(|n| n.rsplit_once('.').map(|(_, s)| s.to_ascii_lowercase()))
        .unwrap_or_default();
    let looks_text = matches!(
        suffix.as_str(),
        "txt" | "csv" | "tsv" | "json" | "md" | "log" | "xml" | "yaml" | "yml" | "toml"
    );
    if !looks_text && image::guess_format(bytes).is_ok() {
        let mut rendered = previews::image_content(bytes, max_dimension, metadata)?;
        rendered["metadata"]["kind"] = json!("image");
        return Ok(rendered);
    }
    let is_media_container = matches!(
        suffix.as_str(),
        "mp4" | "webm" | "mov" | "mkv" | "gif" | "tgs"
    ) || bytes.starts_with(b"\x1f\x8b")
        || bytes.starts_with(b"GIF8")
        || (bytes.len() >= 12 && &bytes[4..8] == b"ftyp")
        || bytes.starts_with(b"\x1a\x45\xdf\xa3");
    if is_media_container {
        let mut rendered = previews::render(bytes, count, max_dimension).await?;
        let mut meta = rendered["metadata"].clone();
        if let Some(target) = meta.as_object_mut()
            && let Some(src) = metadata.as_object()
        {
            for (k, v) in src {
                target.entry(k.clone()).or_insert_with(|| v.clone());
            }
            target.insert("kind".into(), json!("video_or_animation"));
        }
        rendered["metadata"] = meta;
        return Ok(rendered);
    }
    let text = decode_text(bytes)?;
    let (text, truncated) = bounded_text(text);
    metadata["kind"] = json!("text");
    Ok(json!({
        "text": text,
        "truncated": truncated,
        "metadata": metadata,
    }))
}

impl SecretRuntime {
    async fn decrypt_stored_bytes(
        &self,
        id: i32,
        message_id: i64,
        maximum: usize,
        honour: bool,
    ) -> Result<(Zeroizing<Vec<u8>>, &'static str, u64, Option<String>)> {
        let (stored, ttl) = match self.history.stored_media_with_ttl(id, message_id, honour) {
            Ok(found) => found,
            Err(history_err) => self
                .pending_stored_media(id, message_id, honour)?
                .ok_or(history_err)?,
        };
        let hint_name = match &stored {
            StoredSecretMedia::Encrypted(reference) => {
                use grammers_tl_types::Deserializable;
                numera_grammers_secret_chat::enums::DecryptedMessageMedia::from_bytes(
                    reference.media_bytes(),
                )
                .ok()
                .and_then(|media| {
                    super::super::super::history::meta::media_original_filename(&media)
                })
            }
            StoredSecretMedia::ExternalDocument(document) => {
                super::super::super::history::format::attr_filename(&document.attributes)
                    .and_then(super::super::super::history::meta::sanitize_incoming_filename)
            }
        };
        let (bytes, storage) = match stored {
            StoredSecretMedia::Encrypted(reference) => {
                let bytes = Zeroizing::new(
                    self.manager
                        .receive_file_with_limit(&reference, maximum)
                        .await
                        .map_err(|error| map_media_error(error, maximum, false))?,
                );
                (bytes, "encrypted")
            }
            StoredSecretMedia::ExternalDocument(document) => {
                let bytes = Zeroizing::new(
                    self.manager
                        .receive_external_document(id, &document, maximum)
                        .await
                        .map_err(|error| map_media_error(error, maximum, false))?,
                );
                (bytes, "cloud_external")
            }
        };
        Ok((bytes, storage, ttl, hint_name))
    }

    /// Decrypt secret-chat media directly in memory and return rendered image/frame
    /// previews, PDF text, or bounded UTF-8 text without saving to disk.
    pub(in crate::secret::runtime) async fn inspect_media(
        &self,
        id: i32,
        args: &Value,
    ) -> Result<Value> {
        let message_id = required_int(args, "message_id")?;
        let maximum = match integer(args, "max_bytes") {
            Some(raw) => usize::try_from(raw)?,
            None => DEFAULT_INSPECT_BYTES,
        };
        ensure!(
            (1..=MAX_INSPECT_BYTES).contains(&maximum),
            "Secret media byte budget must be between 1 byte and 64 MiB"
        );
        let honour = args["honour_sender_restriction"].as_bool().unwrap_or(false);
        let count = integer(args, "count").unwrap_or(4).clamp(1, 12);
        let max_dimension = integer(args, "max_dimension")
            .unwrap_or(1568)
            .clamp(64, 2048);
        let (bytes, storage, ttl, hint_name) = self
            .decrypt_stored_bytes(id, message_id, maximum, honour)
            .await?;
        render_inspected_bytes(
            &bytes,
            InspectRequest {
                chat_id: id,
                message_id,
                storage,
                ttl,
                count,
                max_dimension,
                hint_filename: hint_name.as_deref(),
            },
        )
        .await
    }

    /// Decrypt a secret-chat voice note or audio attachment in memory, stage it
    /// briefly in an auto-deleted private temp file, and transcribe strictly with
    /// local native Whisper (never Telegram cloud or hosted transcription APIs).
    pub(in crate::secret::runtime) async fn transcribe_voice(
        &self,
        id: i32,
        args: &Value,
    ) -> Result<Value> {
        let message_id = required_int(args, "message_id")?;
        let maximum = match integer(args, "max_bytes") {
            Some(raw) => usize::try_from(raw)?,
            None => DEFAULT_INSPECT_BYTES,
        };
        ensure!(
            (1..=MAX_INSPECT_BYTES).contains(&maximum),
            "Secret media byte budget must be between 1 byte and 64 MiB"
        );
        let honour = args["honour_sender_restriction"].as_bool().unwrap_or(false);
        let (bytes, storage, ttl, hint_name) = self
            .decrypt_stored_bytes(id, message_id, maximum, honour)
            .await?;
        let ext = hint_name
            .as_deref()
            .and_then(|n| n.rsplit_once('.').map(|(_, s)| s.to_ascii_lowercase()))
            .filter(|s| {
                matches!(
                    s.as_str(),
                    "ogg" | "oga" | "opus" | "mp3" | "wav" | "m4a" | "flac" | "mp4" | "webm"
                )
            })
            .unwrap_or_else(|| {
                if crate::media_prep::is_ogg_opus(&bytes) {
                    "ogg".to_owned()
                } else {
                    "bin".to_owned()
                }
            });
        let temp = crate::media_prep::allocate_temp_path(
            self.state.file_roots().first().map(PathBuf::as_path),
            ".secret-whisper-",
            &format!(".{ext}"),
        )?;
        std::fs::write(&temp, &*bytes)?;
        let mut out = crate::tools::messaging::transcribe::transcribe_audio_with_state(
            &self.state,
            &json!({"file_path": temp.display().to_string()}),
        )
        .await?;
        drop(temp);
        if let Some(obj) = out.as_object_mut() {
            obj.insert("chat_id".into(), json!(lifted(id)));
            obj.insert("secret_chat_id".into(), json!(id));
            obj.insert("message_id".into(), json!(message_id));
            obj.insert("message_id_str".into(), json!(message_id.to_string()));
            obj.insert("storage".into(), json!(storage));
            obj.insert("stored".into(), json!(false));
            obj.insert("local_only".into(), json!(true));
            if ttl > 0 {
                obj.insert("self_destructs_after_seconds".into(), json!(ttl));
                obj.insert("timed_media".into(), json!(true));
                obj.insert("can_be_saved".into(), json!(false));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn inspects_decrypted_text_and_image_bytes_in_memory() {
        let text_out = render_inspected_bytes(
            b"secret note content",
            InspectRequest {
                chat_id: 42,
                message_id: 99,
                storage: "encrypted",
                ttl: 10,
                count: 4,
                max_dimension: 512,
                hint_filename: Some("note.txt"),
            },
        )
        .await
        .unwrap();
        assert_eq!(text_out["text"], "secret note content");
        assert_eq!(text_out["metadata"]["kind"], "text");
        assert_eq!(text_out["metadata"]["stored"], false);
        assert_eq!(text_out["metadata"]["timed_media"], true);
        assert_eq!(text_out["metadata"]["message_id_str"], "99");

        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            32,
            32,
            image::Rgb([20, 140, 220]),
        ));
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let img_out = render_inspected_bytes(
            &png.into_inner(),
            InspectRequest {
                chat_id: 42,
                message_id: 100,
                storage: "encrypted",
                ttl: 0,
                count: 4,
                max_dimension: 256,
                hint_filename: Some("pic.png"),
            },
        )
        .await
        .unwrap();
        assert_eq!(img_out["metadata"]["kind"], "image");
        assert_eq!(img_out["content"][0]["type"], "image");
        assert_eq!(img_out["content"][0]["mimeType"], "image/png");
    }
}
