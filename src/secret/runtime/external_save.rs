//! Concurrent batch saving for incoming secret-chat encrypted media and
//! cloud `ExternalDocument` attachments using `save_files_concurrent_settled`.
use super::{
    SecretRuntime,
    arguments::path,
    export,
    external::{check_encrypted_save_limit, map_media_error, save_maximum},
};
use crate::secret::history::{StoredSecretMedia, external::external_document_filename};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

fn reserve_key(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s.into_owned()
    }
}

enum SaveSlot {
    Encrypted(usize),
    External(usize),
    Rejected(Value),
}

impl SaveSlot {
    fn resolve(self, encrypted: &[Value], external: &[Value]) -> Value {
        match self {
            Self::Encrypted(idx) => encrypted[idx].clone(),
            Self::External(idx) => external[idx].clone(),
            Self::Rejected(item) => item,
        }
    }
}

impl SecretRuntime {
    pub(super) async fn save_media_concurrent(&self, id: i32, args: &Value) -> Result<Value> {
        let raw_ids = args["message_ids"]
            .as_array()
            .context("message_ids must be a non-empty array")?;
        ensure!(
            !raw_ids.is_empty() && raw_ids.len() <= 50,
            "message_ids must contain between 1 and 50 entries"
        );
        let honour = args["honour_sender_restriction"].as_bool().unwrap_or(false);
        let maximum = save_maximum(args)?;
        let dest = path(args, "destination");
        let mut pairs = Vec::with_capacity(raw_ids.len());
        let mut meta = Vec::with_capacity(raw_ids.len());
        let mut ext_items = Vec::new();
        let mut ordered_slots = Vec::with_capacity(raw_ids.len());
        let mut seen_ids = HashSet::with_capacity(raw_ids.len());
        let mut reserved = HashSet::with_capacity(raw_ids.len());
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
            match stored {
                StoredSecretMedia::Encrypted(reference) => {
                    if let Err(error) = check_encrypted_save_limit(&reference, maximum) {
                        ordered_slots.push(SaveSlot::Rejected(json!({
                            "message_id": msg_id,
                            "message_id_str": msg_id.to_string(),
                            "saved": false,
                            "error": error.to_string(),
                        })));
                        continue;
                    }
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
                    ordered_slots.push(SaveSlot::Encrypted(slot_idx));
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
                    ordered_slots.push(SaveSlot::External(slot_idx));
                }
            }
        }
        let strip_watermark = args["strip_watermark"].as_bool().unwrap_or(false);
        let saved_encrypted = if pairs.is_empty() {
            Vec::new()
        } else {
            super::scope_secret_progress(None, self.manager.save_files_concurrent_settled(pairs))
                .await
                .map_err(|error| map_media_error(error, maximum, true))?
        };
        let mut ext_results = Vec::with_capacity(ext_items.len());
        for (document, target, msg_id, ttl) in ext_items {
            if (document.size as u64) > maximum as u64 {
                ext_results.push(json!({
                    "message_id": msg_id,
                    "message_id_str": msg_id.to_string(),
                    "saved": false,
                    "external_document": true,
                    "error": format!("Secret media exceeds max_bytes ({maximum} bytes); increase max_bytes and retry"),
                }));
                continue;
            }
            match self
                .manager
                .save_external_document(id, &document, &target, maximum)
                .await
            {
                Ok(saved_path) => {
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
                Err(error) => {
                    ext_results.push(json!({
                        "message_id": msg_id,
                        "message_id_str": msg_id.to_string(),
                        "saved": false,
                        "external_document": true,
                        "error": map_media_error(error, maximum, true).to_string(),
                    }));
                }
            }
        }
        let enc_results: Vec<Value> = meta
            .into_iter()
            .zip(saved_encrypted)
            .map(|((msg_id, ttl), outcome)| {
                let saved_path = match outcome {
                    Ok(p) => p,
                    Err(error) => {
                        return json!({
                            "message_id": msg_id,
                            "message_id_str": msg_id.to_string(),
                            "saved": false,
                            "error": map_media_error(error, maximum, true).to_string(),
                        });
                    }
                };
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
        let mut saved_count = 0usize;
        let mut failed_count = 0usize;
        for slot in ordered_slots {
            let item = slot.resolve(&enc_results, &ext_results);
            if item["saved"] == true {
                saved_count += 1;
            } else {
                failed_count += 1;
            }
            results.push(item);
        }
        Ok(json!({
            "chat_id": super::arguments::lifted(id),
            "secret_chat_id": id,
            "count": results.len(),
            "saved_count": saved_count,
            "failed_count": failed_count,
            "results": results,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capped_batch_slots_preserve_order_after_preflight_failure() {
        let enc_results = [
            json!({"message_id": 1, "saved": true}),
            json!({"message_id": 4, "saved": true}),
        ];
        let ext_results = [json!({"message_id": 3, "saved": true})];
        let slots = [
            SaveSlot::Encrypted(0),
            SaveSlot::Rejected(json!({"message_id": 2, "saved": false})),
            SaveSlot::External(0),
            SaveSlot::Encrypted(1),
        ];
        let rows: Vec<_> = slots
            .into_iter()
            .map(|slot| slot.resolve(&enc_results, &ext_results))
            .collect();
        assert_eq!(
            rows.iter()
                .map(|row| row["message_id"].as_i64().unwrap())
                .collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
        assert_eq!(rows.iter().filter(|row| row["saved"] == true).count(), 3);
        assert_eq!(rows[1]["saved"], false);
    }
}
