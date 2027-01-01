mod archive;
pub(crate) mod external;
pub(crate) mod format;
pub(crate) mod meta;
mod receipts;

pub(crate) use external::StoredSecretMedia;

use super::{MAX_BYTES, metadata, read_private, write_atomic};
use crate::state::{FileAccess, State};
use crate::time::PersistedDate;
use anyhow::{Context, Result, ensure};
use numera_grammers_secret_chat::{
    enums::{DecryptedMessageAction, DecryptedMessageMedia, MessageEntity},
    manager::{Event, MessageReceived},
    media::MediaReference,
};
use serde_json::{Map, Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

use super::receipts::{eligible, retain_history};

pub struct SecretHistory {
    history: PathBuf,
    media: PathBuf,
    settings: PathBuf,
    lock: Mutex<()>,
}

/// Media receipts may enter from older ordinary history rows with no timer
/// fields, but persisted media records always carry an explicit integer TTL.
fn checked_media_ttl(row: &Value, field: &str, allow_missing: bool) -> Result<u64> {
    let ttl = match row.get(field) {
        None if allow_missing => 0,
        Some(value) => value.as_u64().context("Invalid secret-chat media timer")?,
        None => anyhow::bail!("Missing secret-chat media timer"),
    };
    ensure!(ttl <= i32::MAX as u64, "Invalid secret-chat media timer");
    ensure!(
        row.get("can_be_saved")
            .is_none_or(|v| v.as_bool() == Some(ttl == 0))
            && row.get("timed_media").is_none_or(|v| v.as_bool() == Some(ttl > 0))
            && row.get("expired").is_none_or(|v| v == false)
            && row.get("expires_at").is_none_or(Value::is_null),
        "Inconsistent or expired secret-chat media timer"
    );
    Ok(ttl)
}

impl SecretHistory {
    pub fn open(
        directory: &Path,
        label: &str,
        legacy_settings: &std::collections::BTreeMap<String, Value>,
    ) -> Result<Self> {
        crate::session::validate_label(label)?;
        let history = Self {
            history: directory.join(format!("{label}.history.v1.json")),
            media: directory.join(format!("{label}.media.v1.json")),
            settings: directory.join(format!("{label}.archive.v1.json")),
            lock: Mutex::new(()),
        };
        history.trim_existing_history()?;
        load(&history.media)?;
        if !super::plain_file(&history.settings)?
            && let Some(value) = legacy_settings
                .get("auto_save_secret_chats")
                .or_else(|| legacy_settings.get("auto_save"))
            && let Some(folder) = value["folder"].as_str().filter(|_| value["on"] == true)
        {
            save(
                &history.settings,
                &Map::from_iter([("folder".into(), json!(folder))]),
            )?;
        }
        load(&history.settings)?;
        Ok(history)
    }

    fn guard(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        self.lock
            .lock()
            .map_err(|_| anyhow::anyhow!("Secret-chat history lock is unavailable"))
    }

    pub fn append(
        &self,
        chat_id: i32,
        row: Value,
        reference: Option<&MediaReference>,
    ) -> Result<()> {
        let stored = reference.cloned().map(StoredSecretMedia::Encrypted);
        self.append_stored(chat_id, row, stored.as_ref())
    }

    pub(crate) fn append_stored(
        &self,
        chat_id: i32,
        row: Value,
        media: Option<&StoredSecretMedia>,
    ) -> Result<()> {
        ensure!(
            chat_id != 0 && row.is_object(),
            "Invalid secret-chat history entry"
        );
        let _guard = self.guard()?;
        let key = chat_id.to_string();
        if forgotten(&load(&self.settings)?, &key) {
            return Ok(());
        }
        self.append_locked(key, row, media)
    }

    fn append_locked(
        &self,
        key: String,
        row: Value,
        media_entry: Option<&StoredSecretMedia>,
    ) -> Result<()> {
        let id = message_id(&row);
        if let Some(media_entry) = media_entry {
            let ttl = checked_media_ttl(&row, "self_destructs_after_seconds", true)?;
            let id = id.context("Secret-chat media entry needs a message ID")?;
            let mut media = load(&self.media)?;
            let records = media.entry(&key).or_insert_with(|| json!({}));
            let records = records
                .as_object_mut()
                .context("Invalid secret-chat media registry")?;
            let id = id.to_string();
            let payload = match media_entry {
                StoredSecretMedia::Encrypted(reference) => json!({
                    "reference": reference.to_json()?,
                    "ttl": ttl,
                    "received_at": row["date"],
                }),
                StoredSecretMedia::ExternalDocument(doc) => json!({
                    "external_document_bytes": external::encode_external_document(doc),
                    "ttl": ttl,
                    "received_at": row["date"],
                }),
            };
            let unchanged = records.get(&id).is_some_and(|saved| {
                saved["ttl"] == payload["ttl"]
                    && saved.get("reference") == payload.get("reference")
                    && saved.get("external_document_bytes")
                        == payload.get("external_document_bytes")
            });
            if !unchanged {
                records.insert(id, payload);
                save(&self.media, &media)?;
            }
        }
        if !eligible(&row) {
            return Ok(());
        }
        let mut history = load(&self.history)?;
        let rows = history.entry(key).or_insert_with(|| json!([]));
        let rows = rows
            .as_array_mut()
            .context("Invalid secret-chat history rows")?;
        if id.is_some() && rows.iter().any(|prior| message_id(prior) == id) {
            return Ok(());
        }
        if id.is_none()
            && rows
                .last()
                .is_some_and(|prior| prior["action"] == row["action"] && !row["action"].is_null())
        {
            return Ok(());
        }
        rows.push(row);
        retain_history(rows);
        save(&self.history, &history)
    }

    pub fn read(&self, chat_id: i32, limit: usize) -> Result<Vec<Value>> {
        let _guard = self.guard()?;
        let history = load(&self.history)?;
        let mut rows = match history.get(&chat_id.to_string()) {
            Some(rows) => rows
                .as_array()
                .context("Invalid secret-chat history rows")?
                .clone(),
            None => return Ok(Vec::new()),
        };
        retain_history(&mut rows);
        rows.drain(..rows.len().saturating_sub(limit));
        for row in &mut rows {
            normalize_row_ids(row);
        }
        Ok(rows)
    }

    pub fn search(&self, chat_id: Option<i32>, query: &str, limit: usize) -> Result<Vec<Value>> {
        ensure!(
            !query.trim().is_empty(),
            "Secret-chat search query is empty"
        );
        let _guard = self.guard()?;
        let query = query.to_lowercase();
        let history = load(&self.history)?;
        let mut hits = Vec::new();
        for (id, mut rows) in history {
            let id: i32 = id
                .parse()
                .context("Invalid secret-chat history identifier")?;
            if chat_id.is_some_and(|chat| chat != id) {
                continue;
            }
            let rows = rows
                .as_array_mut()
                .context("Invalid secret-chat history rows")?;
            retain_history(rows);
            for row in rows.iter().rev() {
                if ["text", "caption"].iter().any(|name| {
                    row[name]
                        .as_str()
                        .is_some_and(|text| text.to_lowercase().contains(&query))
                }) {
                    let mut row = row.clone();
                    normalize_row_ids(&mut row);
                    row["chat_id"] = json!(id);
                    hits.push(row);
                }
            }
        }
        hits.sort_by_cached_key(|row| std::cmp::Reverse(message_date(row)));
        hits.truncate(limit);
        Ok(hits)
    }

    pub fn media(&self, chat_id: i32, message_id: i64) -> Result<MediaReference> {
        self.media_with_restriction(chat_id, message_id, true)
    }

    pub fn media_with_restriction(
        &self,
        chat_id: i32,
        message_id: i64,
        honour: bool,
    ) -> Result<MediaReference> {
        match self.stored_media(chat_id, message_id, honour)? {
            StoredSecretMedia::Encrypted(reference) => Ok(reference),
            StoredSecretMedia::ExternalDocument(_) => {
                anyhow::bail!("This secret-chat message holds a cloud external document")
            }
        }
    }

    pub(crate) fn stored_media(
        &self,
        chat_id: i32,
        message_id: i64,
        honour: bool,
    ) -> Result<StoredSecretMedia> {
        Ok(self.stored_media_with_ttl(chat_id, message_id, honour)?.0)
    }

    pub(crate) fn stored_media_with_ttl(
        &self,
        chat_id: i32,
        message_id: i64,
        honour: bool,
    ) -> Result<(StoredSecretMedia, u64)> {
        let _guard = self.guard()?;
        let records = load(&self.media)?;
        let key = chat_id.to_string();
        let record = records
            .get(&key)
            .and_then(|rows| rows.get(message_id.to_string()))
            .context("No secret-chat media is saved for this message")?;
        let ttl = checked_media_ttl(record, "ttl", false)?;
        ensure!(
            !honour || ttl == 0,
            "This message arrived under a self-destruct timer"
        );
        if let Some(encoded) = record
            .get("external_document_bytes")
            .and_then(Value::as_str)
        {
            return Ok((
                StoredSecretMedia::ExternalDocument(external::decode_external_document(encoded)?),
                ttl,
            ));
        }
        let reference = MediaReference::from_json(record["reference"].clone())
            .context("This saved media reference is not compatible with the native backend")?;
        ensure!(
            reference.chat_id == chat_id,
            "Saved secret media belongs to a different chat"
        );
        Ok((StoredSecretMedia::Encrypted(reference), ttl))
    }

    pub fn delete_saved(&self, chat_id: i32, ids: Option<&[i64]>) -> Result<usize> {
        let _guard = self.guard()?;
        let mut media = load(&self.media)?;
        let mut history = load(&self.history)?;
        let key = chat_id.to_string();
        let count = match ids {
            Some(ids) => {
                let wanted: std::collections::HashSet<i64> = ids.iter().copied().collect();
                if let Some(records) = media.get_mut(&key) {
                    let records = records
                        .as_object_mut()
                        .context("Invalid secret-chat media registry")?;
                    for id in &wanted {
                        records.remove(&id.to_string());
                    }
                }
                if let Some(rows) = history.get_mut(&key) {
                    let rows = rows
                        .as_array_mut()
                        .context("Invalid secret-chat history rows")?;
                    let before = rows.len();
                    rows.retain(|row| message_id(row).is_none_or(|id| !wanted.contains(&id)));
                    before - rows.len()
                } else {
                    0
                }
            }
            None => {
                media.remove(&key);
                history
                    .remove(&key)
                    .and_then(|rows| rows.as_array().map(Vec::len))
                    .unwrap_or(0)
            }
        };
        save(&self.media, &media)?;
        save(&self.history, &history)?;
        Ok(count)
    }

    pub(crate) fn clear_media(&self, chat_id: i32) -> Result<()> {
        let _guard = self.guard()?;
        let mut media = load(&self.media)?;
        if media.remove(&chat_id.to_string()).is_some() {
            save(&self.media, &media)?;
        }
        Ok(())
    }

    pub fn clear(&self, chat_id: i32) -> Result<usize> {
        self.delete_saved(chat_id, None)
    }

    pub fn erase_local_chat(&self, chat_id: i32) -> Result<usize> {
        let count = self.clear(chat_id)?;
        self.forget_chat(chat_id)?;
        Ok(count)
    }

    pub(super) fn forget_chat(&self, chat_id: i32) -> Result<()> {
        let _guard = self.guard()?;
        let key = chat_id.to_string();
        let mut media = load(&self.media)?;
        if media.remove(&key).is_some() {
            save(&self.media, &media)?;
        }
        let mut settings = load(&self.settings)?;
        if let Some(notices) = settings
            .get_mut("timed_media_notices")
            .and_then(Value::as_object_mut)
        {
            notices.remove(&key);
        }
        settings.entry("forgotten").or_insert_with(|| json!({}))[key] = json!(true);
        save(&self.settings, &settings)
    }

    pub fn is_forgotten(&self, chat_id: i32) -> Result<bool> {
        let _guard = self.guard()?;
        Ok(forgotten(&load(&self.settings)?, &chat_id.to_string()))
    }

    pub fn auto_save_folder(&self) -> Result<Option<PathBuf>> {
        let _guard = self.guard()?;
        Ok(load(&self.settings)?
            .get("folder")
            .and_then(Value::as_str)
            .map(PathBuf::from))
    }

    pub fn set_auto_save_folder(
        &self,
        state: &State,
        folder: Option<&Path>,
    ) -> Result<Option<PathBuf>> {
        let folder = folder.map(|path| mkdir(state, path)).transpose()?;
        let _guard = self.guard()?;
        let mut settings = load(&self.settings)?;
        if let Some(previous) = settings.remove("folder") {
            let folders = settings
                .entry("archive_folders")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .context("Invalid secret-chat archive folders")?;
            if !folders.contains(&previous) {
                folders.push(previous);
            }
        }
        if let Some(folder) = &folder {
            settings.insert("folder".into(), serde_json::to_value(folder)?);
        }
        save(&self.settings, &settings)?;
        Ok(folder)
    }
}

#[cfg(test)]
pub(in crate::secret) use archive::row;
pub(in crate::secret) use archive::{
    apply_delivery_meta, find_archived_media, forgotten, load, message_date, message_id, mkdir,
    normalize_row_ids, received_row, row_with_kind, save,
};
