use super::{
    MAX_BYTES, SecretRuntime,
    arguments::{chat_id, integer, path, required_int},
    delivery_snapshot, export,
};
use crate::secret::history::{
    StoredSecretMedia,
    external::{
        external_document_filename, external_document_metadata, parse_external_document_value,
    },
    format::document_kind,
    message_id, row_with_kind,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use numera_grammers_secret_chat::{
    error::Error as SecretError,
    manager::SendFileOptions,
    media::{guess_mime, resolve_kind},
    types,
};
use serde_json::{Value, json};
use std::{io::Read, path::Path};
use zeroize::Zeroizing;

pub(super) fn resolve_outgoing_media_kind(
    file_path: &Path,
    options: &SendFileOptions,
) -> Option<&'static str> {
    if let Some(kind) = options.kind {
        return Some(kind.as_str());
    }
    let name = file_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    let mime = guess_mime(name);
    let mut header = Vec::new();
    if let Ok(file) = std::fs::File::open(file_path) {
        let _ = file.take(64 * 1024).read_to_end(&mut header);
    }
    resolve_kind(None, &mime, &options.caption, &header)
        .ok()
        .map(|kind| kind.as_str())
}

pub(super) fn map_media_error(
    error: SecretError,
    maximum: usize,
    saving_to_disk: bool,
) -> anyhow::Error {
    let cause = match &error {
        SecretError::Context(context) => context.refusal(),
        other => other,
    };
    match cause {
        SecretError::Capacity => anyhow::anyhow!(
            "Secret media exceeds max_bytes ({maximum} bytes); increase max_bytes and retry"
        ),
        SecretError::Paused if saving_to_disk => anyhow::anyhow!(
            "Cannot save secret media to disk while custody is in protected mode; use receive_secret_media with max_bytes instead"
        ),
        _ => anyhow::Error::new(error),
    }
}

pub(super) fn parse_external_document_args(
    args: &Value,
    history: &crate::secret::history::SecretHistory,
) -> Result<types::DecryptedMessageMediaExternalDocument> {
    if args.get("from_chat_id").is_some_and(|v| !v.is_null())
        && args.get("message_id").is_some_and(|v| !v.is_null())
    {
        let from = chat_id(args, "from_chat_id")?;
        let message = required_int(args, "message_id")?;
        return match history.stored_media(from, message, true)? {
            StoredSecretMedia::ExternalDocument(doc) => Ok(doc),
            StoredSecretMedia::Encrypted(_) => bail!(
                "Message {message} is an encrypted secret-chat file; use forward_secret_media instead"
            ),
        };
    }
    parse_external_document_value(args)
}

impl SecretRuntime {
    pub(super) async fn auto_save_message_media(
        &self,
        message: &numera_grammers_secret_chat::manager::MessageReceived,
    ) -> std::result::Result<(), SecretError> {
        let _order_guard = self.auto_save_lock.lock().await;
        let row = self
            .history
            .record_message(message)
            .map_err(|_| SecretError::Storage)?;
        let archived = self
            .history
            .archive_row(&self.state, message.chat_id, &row)
            .map_err(|_| SecretError::Storage)?;
        let media_dir = match archived {
            Some(folder) => Some(folder),
            None => self
                .history
                .auto_save_dir_for_media(&self.state, message.chat_id)
                .map_err(|_| SecretError::Storage)?,
        };
        if let Some(folder) = media_dir {
            let mut saved_file: Option<(String, std::path::PathBuf)> = None;
            let recorded_name = row.get("saved_media_file").and_then(Value::as_str);
            if let Some(reference) = &message.media_reference
                && crate::secret::history::find_archived_media(
                    &folder,
                    message.chat_id,
                    message.random_id,
                    recorded_name,
                )
                .map_err(|_| {
                    tracing::warn!(
                        operation = "auto_save_lookup",
                        "Auto-save archive lookup failed"
                    );
                    SecretError::Storage
                })?
                .is_none()
            {
                let (saved, _) = self
                    .write_media(reference, message.random_id, Some(&folder), None)
                    .await
                    .map_err(|_| {
                        tracing::warn!(
                            operation = "auto_save_media",
                            "Auto-save failed for encrypted secret-chat media"
                        );
                        SecretError::Storage
                    })?;
                if let Some(name) = saved.file_name().and_then(|n| n.to_str()) {
                    saved_file = Some((name.to_owned(), saved.clone()));
                    if message.ttl == 0 {
                        let _ = self.history.record_saved_media_file(
                            &self.state,
                            message.chat_id,
                            message.random_id,
                            name,
                        );
                    }
                }
            } else if let Some(StoredSecretMedia::ExternalDocument(doc)) =
                StoredSecretMedia::from_received(message)
            {
                let fname = external_document_filename(message.chat_id, message.random_id, &doc);
                if let Ok(target) = export::output(&self.state, Some(&folder), &fname)
                    && !crate::secret::plain_file(&target).unwrap_or(false)
                    && self
                        .manager
                        .save_external_document(message.chat_id, &doc, &target, MAX_BYTES)
                        .await
                        .is_ok()
                {
                    saved_file = Some((fname.clone(), target));
                    if message.ttl == 0 {
                        let _ = self.history.record_saved_media_file(
                            &self.state,
                            message.chat_id,
                            message.random_id,
                            &fname,
                        );
                    }
                }
            }
            if let Some((ref name, ref path)) = saved_file {
                let mut notice = json!({
                    "message_id": message.random_id,
                    "message_id_str": message.random_id.to_string(),
                    "seq_no": message.seq_no,
                    "grouped_id": message.grouped_id,
                    "type": row.get("type").cloned().unwrap_or(json!("media")),
                    "date": row.get("date").cloned().unwrap_or(Value::Null),
                    "self_destructs_after_seconds": message.ttl.max(0),
                    "timed_media": message.ttl > 0,
                    "saved_media_file": name,
                    "saved_path": path,
                    "can_be_saved": message.ttl == 0,
                });
                if let Some(group) = message.grouped_id {
                    notice["grouped_id_str"] = json!(group.to_string());
                }
                let _ = self
                    .history
                    .update_order_manifest(&self.state, &folder, notice.clone());
                if message.ttl > 0 {
                    let _ = self
                        .history
                        .record_timed_media_notice(message.chat_id, notice);
                }
            }
        }
        Ok(())
    }

    pub(super) fn pending_stored_media(
        &self,
        id: i32,
        target_message_id: i64,
        honour: bool,
    ) -> Result<Option<(StoredSecretMedia, u64)>> {
        for delivery in self.manager.pending_deliveries(id)? {
            let Some((row, stored)) = delivery_snapshot(&delivery)? else {
                continue;
            };
            if message_id(&row) != Some(target_message_id) {
                continue;
            }
            let ttl = row["self_destructs_after_seconds"].as_u64().unwrap_or(0);
            ensure!(
                !honour || ttl == 0,
                "This message arrived under a self-destruct timer"
            );
            return Ok(stored.map(|media| (media, ttl)));
        }
        Ok(None)
    }

    pub(super) async fn receive_media_inline(&self, id: i32, args: &Value) -> Result<Value> {
        let message = required_int(args, "message_id")?;
        let maximum = usize::try_from(required_int(args, "max_bytes")?)?;
        ensure!(
            (1..=MAX_BYTES).contains(&maximum),
            "Secret media byte budget must be between 1 byte and 64 MiB"
        );
        let honour = args["honour_sender_restriction"].as_bool().unwrap_or(false);
        let (stored, ttl) = match self.history.stored_media_with_ttl(id, message, honour) {
            Ok(found) => found,
            Err(history_err) => self
                .pending_stored_media(id, message, honour)?
                .ok_or(history_err)?,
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
        let mut out = json!({
            "secret_chat_id": id,
            "chat_id": super::arguments::lifted(id),
            "message_id": message,
            "message_id_str": message.to_string(),
            "encoding": "base64",
            "content": STANDARD.encode(&*bytes),
            "bytes": bytes.len(),
            "max_bytes": maximum,
            "content_file_created": false,
            "acknowledged": false,
        });
        if storage == "cloud_external" {
            out["storage"] = json!(storage);
        }
        if ttl > 0 {
            out["self_destructs_after_seconds"] = json!(ttl);
            out["timed_media"] = json!(true);
            out["can_be_saved"] = json!(false);
        }
        Ok(out)
    }

    pub(super) async fn save_media_concurrent(&self, id: i32, args: &Value) -> Result<Value> {
        let raw_ids = args["message_ids"]
            .as_array()
            .context("message_ids must be a non-empty array")?;
        ensure!(
            !raw_ids.is_empty() && raw_ids.len() <= 50,
            "message_ids must contain between 1 and 50 entries"
        );
        let honour = args["honour_sender_restriction"].as_bool().unwrap_or(false);
        let dest = path(args, "destination");
        let mut pairs = Vec::with_capacity(raw_ids.len());
        let mut meta = Vec::with_capacity(raw_ids.len());
        let mut ext_items = Vec::new();
        let mut ordered_slots: Vec<Result<(usize, bool)>> = Vec::with_capacity(raw_ids.len());
        let mut seen_ids = std::collections::HashSet::with_capacity(raw_ids.len());
        let mut reserved = std::collections::HashSet::with_capacity(raw_ids.len());
        for raw in raw_ids {
            let msg_id = raw
                .as_i64()
                .or_else(|| raw.as_str()?.parse::<i64>().ok())
                .context("Invalid message_id in message_ids")?;
            if !seen_ids.insert(msg_id) {
                continue;
            }
            let (stored, ttl) = match self.history.stored_media_with_ttl(id, msg_id, honour) {
                Ok(found) => found,
                Err(history_err) => self
                    .pending_stored_media(id, msg_id, honour)?
                    .ok_or(history_err)?,
            };
            let reserve_key = |p: &Path| {
                let s = p.to_string_lossy();
                if cfg!(windows) {
                    s.to_ascii_lowercase()
                } else {
                    s.into_owned()
                }
            };
            match stored {
                StoredSecretMedia::Encrypted(reference) => {
                    let media = {
                        use grammers_tl_types::Deserializable;
                        numera_grammers_secret_chat::enums::DecryptedMessageMedia::from_bytes(
                            reference.media_bytes(),
                        )
                        .ok()
                    };
                    let fname = super::super::history::format::media_filename(
                        id,
                        msg_id,
                        media.as_ref(),
                        None,
                    );
                    let mut target = export::output(&self.state, dest, &fname)?;
                    let mut attempt = 0u32;
                    while crate::secret::plain_file(&target)?
                        || reserved.contains(&reserve_key(&target))
                    {
                        let suffix = if attempt == 0 {
                            msg_id.to_string()
                        } else {
                            format!("{msg_id}-{attempt}")
                        };
                        let unique =
                            super::super::history::meta::disambiguate_filename(&fname, &suffix);
                        target = export::output(&self.state, dest, &unique)?;
                        attempt += 1;
                    }
                    reserved.insert(reserve_key(&target));
                    let slot_idx = pairs.len();
                    pairs.push((reference, target));
                    meta.push((msg_id, ttl));
                    ordered_slots.push(Ok((slot_idx, false)));
                }
                StoredSecretMedia::ExternalDocument(document) => {
                    let fname = external_document_filename(id, msg_id, &document);
                    let mut target = export::output(&self.state, dest, &fname)?;
                    let mut attempt = 0u32;
                    while crate::secret::plain_file(&target)?
                        || reserved.contains(&reserve_key(&target))
                    {
                        let suffix = if attempt == 0 {
                            msg_id.to_string()
                        } else {
                            format!("{msg_id}-{attempt}")
                        };
                        let unique =
                            super::super::history::meta::disambiguate_filename(&fname, &suffix);
                        target = export::output(&self.state, dest, &unique)?;
                        attempt += 1;
                    }
                    reserved.insert(reserve_key(&target));
                    let slot_idx = ext_items.len();
                    ext_items.push((document, target, msg_id, ttl));
                    ordered_slots.push(Ok((slot_idx, true)));
                }
            }
        }
        let strip_watermark = args["strip_watermark"].as_bool().unwrap_or(false);
        let saved_encrypted = if pairs.is_empty() {
            Vec::new()
        } else {
            self.manager
                .save_files_concurrent(pairs)
                .await
                .map_err(|error| map_media_error(error, MAX_BYTES, true))?
        };
        let mut ext_results = Vec::with_capacity(ext_items.len());
        for (document, target, msg_id, ttl) in ext_items {
            let saved_path = self
                .manager
                .save_external_document(id, &document, &target, MAX_BYTES)
                .await
                .map_err(|error| map_media_error(error, MAX_BYTES, true))?;
            let mut item = json!({
                "message_id": msg_id,
                "message_id_str": msg_id.to_string(),
                "saved": true,
                "path": saved_path,
                "external_document": true,
            });
            if ttl > 0 {
                item["self_destructs_after_seconds"] = json!(ttl);
                item["timed_media"] = json!(true);
                item["can_be_saved"] = json!(false);
            }
            ext_results.push(item);
        }
        let enc_results: Vec<Value> = meta
            .into_iter()
            .zip(saved_encrypted)
            .map(|((msg_id, ttl), saved_path)| {
                let mut item = json!({
                    "message_id": msg_id,
                    "message_id_str": msg_id.to_string(),
                    "saved": true,
                    "path": saved_path,
                });
                if strip_watermark
                    && saved_path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| {
                            matches!(
                                e.to_ascii_lowercase().as_str(),
                                "mp4" | "mov" | "mkv" | "webm"
                            )
                        })
                {
                    match crate::media_prep::strip_video_note_corner_watermark(&saved_path) {
                        Ok(()) => item["watermark_stripped"] = json!(true),
                        Err(err) => item["watermark_warning"] = json!(err.to_string()),
                    }
                }
                if ttl > 0 {
                    item["self_destructs_after_seconds"] = json!(ttl);
                    item["timed_media"] = json!(true);
                    item["can_be_saved"] = json!(false);
                }
                item
            })
            .collect();
        let mut results = Vec::with_capacity(ordered_slots.len());
        for slot in ordered_slots {
            let (idx, is_ext) = slot?;
            if is_ext {
                results.push(ext_results[idx].clone());
            } else {
                results.push(enc_results[idx].clone());
            }
        }
        Ok(json!({
            "chat_id": super::arguments::lifted(id),
            "secret_chat_id": id,
            "count": results.len(),
            "results": results,
        }))
    }

    pub(super) async fn save_media_to_disk(
        &self,
        id: i32,
        method: &str,
        args: &Value,
    ) -> Result<Value> {
        let message = required_int(args, "message_id")?;
        let honour = args["honour_sender_restriction"].as_bool().unwrap_or(false);
        let _ = method;
        let name_override = args["file_name"].as_str().filter(|s| !s.is_empty());
        let (stored, ttl) = match self.history.stored_media_with_ttl(id, message, honour) {
            Ok(found) => found,
            Err(history_err) => self
                .pending_stored_media(id, message, honour)?
                .ok_or(history_err)?,
        };
        let (saved_path, durable, storage) = match stored {
            StoredSecretMedia::Encrypted(reference) => {
                let (saved_path, durable) = self
                    .write_media(
                        &reference,
                        message,
                        path(args, "destination"),
                        name_override,
                    )
                    .await?;
                (saved_path, durable, "encrypted")
            }
            StoredSecretMedia::ExternalDocument(document) => {
                let maximum = match integer(args, "max_bytes")? {
                    Some(raw) => {
                        let parsed = usize::try_from(raw)?;
                        ensure!(
                            (1..=MAX_BYTES).contains(&parsed),
                            "Secret media byte budget must be between 1 byte and 64 MiB"
                        );
                        parsed
                    }
                    None => MAX_BYTES,
                };
                if (document.size as u64) > maximum as u64 {
                    bail!(
                        "Secret media exceeds max_bytes ({maximum} bytes); increase max_bytes and retry"
                    );
                }
                let filename = match name_override {
                    Some(custom) if !custom.trim().is_empty() => custom.trim().to_owned(),
                    _ => external_document_filename(id, message, &document),
                };
                let target = export::output(&self.state, path(args, "destination"), &filename)?;
                ensure!(
                    !crate::secret::plain_file(&target)?,
                    "Secret-chat media destination already exists"
                );
                let saved = self
                    .manager
                    .save_external_document(id, &document, &target, maximum)
                    .await
                    .map_err(|error| map_media_error(error, maximum, true))?;
                (saved, true, "cloud_external")
            }
        };
        let mut out = json!({
            "chat_id": super::arguments::lifted(id),
            "secret_chat_id": id,
            "message_id": message,
            "message_id_str": message.to_string(),
            "saved": true,
            "path": saved_path,
            "durability_confirmed": durable,
        });
        if args["strip_watermark"].as_bool().unwrap_or(false)
            && saved_path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| {
                    matches!(
                        e.to_ascii_lowercase().as_str(),
                        "mp4" | "mov" | "mkv" | "webm"
                    )
                })
        {
            crate::media_prep::strip_video_note_corner_watermark(&saved_path)?;
            out["watermark_stripped"] = json!(true);
        }
        if storage == "cloud_external" {
            out["storage"] = json!(storage);
        }
        if ttl > 0 {
            out["self_destructs_after_seconds"] = json!(ttl);
            out["timed_media"] = json!(true);
            out["can_be_saved"] = json!(false);
        }
        if !durable {
            out["warning"] = json!(
                "Destination was published, but directory durability could not be confirmed."
            );
        }
        Ok(out)
    }

    pub(super) async fn forward_media(&self, args: &Value) -> Result<Value> {
        let from = chat_id(args, "from_chat_id")?;
        let to = chat_id(args, "to_chat_id")?;
        let message_id = required_int(args, "message_id")?;
        let reply_to = integer(args, "reply_to_message_id")?;
        let caption = args["caption"].as_str().unwrap_or_default();
        let stored = self.history.stored_media(from, message_id, true)?;
        let kind = stored.kind_label().unwrap_or("document");
        match stored {
            StoredSecretMedia::Encrypted(reference) => {
                let sent_id = self
                    .manager
                    .forward_file(to, &reference, caption, reply_to)
                    .await?;
                Ok(self.sent_result(super::calls::send::SentMessageRecord {
                    id: to,
                    random_id: sent_id,
                    text: caption,
                    media_kind: Some(kind),
                    reply_to,
                    entities: None,
                    grouped_id: None,
                }))
            }
            StoredSecretMedia::ExternalDocument(document) => {
                let sent_id = self
                    .manager
                    .send_external_document(to, document.clone(), reply_to)
                    .await?;
                Ok(self.record_external_sent(to, sent_id, &document, reply_to))
            }
        }
    }

    pub(super) async fn send_external_document(&self, id: i32, args: &Value) -> Result<Value> {
        let document = parse_external_document_args(args, &self.history)?;
        let reply_to = integer(args, "reply_to_message_id")?;
        self.status(id)?;
        let sent_id = self
            .manager
            .send_external_document(id, document.clone(), reply_to)
            .await?;
        Ok(self.record_external_sent(id, sent_id, &document, reply_to))
    }

    fn record_external_sent(
        &self,
        id: i32,
        random_id: i64,
        document: &types::DecryptedMessageMediaExternalDocument,
        reply_to: Option<i64>,
    ) -> Value {
        let kind = document_kind(&document.attributes);
        let mut result = json!({
            "chat_id": id,
            "message_id": random_id,
            "message_id_str": random_id.to_string(),
            "type": kind,
            "storage": "cloud_external",
        });
        if let Some(reply_id) = reply_to {
            result["reply_to_message_id"] = json!(reply_id);
            result["reply_to_message_id_str"] = json!(reply_id.to_string());
        }
        let saved = (|| -> Result<()> {
            if self.manager.status(id)?.ttl == 0 {
                let mut row = row_with_kind(random_id, true, "", 0, Some(kind));
                row["has_encrypted_file"] = json!(false);
                row["can_download"] = json!(true);
                row["external_document"] = external_document_metadata(document);
                if let Some(reply_id) = reply_to {
                    row["reply_to_message_id"] = json!(reply_id);
                    row["reply_to_message_id_str"] = json!(reply_id.to_string());
                }
                if let Ok(seq) = self.history.next_outgoing_seq(id) {
                    row["seq_no"] = json!(seq);
                }
                super::super::history::apply_delivery_meta(&mut row, None, None);
                let stored = StoredSecretMedia::ExternalDocument(document.clone());
                self.history.append_stored(id, row.clone(), Some(&stored))?;
                self.history.archive_row(&self.state, id, &row)?;
            }
            Ok(())
        })();
        if saved.is_err() {
            result["history_warning"] =
                json!("Telegram confirmed the send, but local history could not be saved");
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use numera_grammers_secret_chat::media::{MediaKind, Metadata};

    #[test]
    fn capacity_error_reports_limit_not_paused_and_protected_mode_explained() {
        let cap = map_media_error(SecretError::Capacity, 4096, false).to_string();
        assert!(cap.contains("4096"));
        assert!(cap.contains("max_bytes"));
        assert!(!cap.to_ascii_lowercase().contains("paused"));

        let protected = map_media_error(SecretError::Paused, 4096, true).to_string();
        assert!(protected.contains("protected mode"));
    }

    #[test]
    fn outgoing_media_kind_resolves_photo_video_animation_and_document() {
        let mut opts = SendFileOptions {
            kind: Some(MediaKind::Photo),
            ..Default::default()
        };
        assert_eq!(
            resolve_outgoing_media_kind(Path::new("pic.png"), &opts),
            Some("photo")
        );

        opts.kind = Some(MediaKind::Animation);
        opts.metadata = Metadata {
            duration: Some(4),
            ..Default::default()
        };
        assert_eq!(opts.metadata.validate(MediaKind::Animation).ok(), Some(()));
        assert_eq!(
            resolve_outgoing_media_kind(Path::new("clip.mp4"), &opts),
            Some("animation")
        );

        opts.kind = None;
        assert_eq!(
            resolve_outgoing_media_kind(Path::new("movie.mp4"), &opts),
            Some("video")
        );
        assert_eq!(
            resolve_outgoing_media_kind(Path::new("report.pdf"), &opts),
            Some("document")
        );
    }
}
