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
        let ttl = row["self_destructs_after_seconds"].as_u64().unwrap_or(0);
        if let Some(media_entry) = media_entry {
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
        let ttl = record["ttl"].as_u64().unwrap_or(0);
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
                if let Some(records) = media.get_mut(&key) {
                    let records = records
                        .as_object_mut()
                        .context("Invalid secret-chat media registry")?;
                    for id in ids {
                        records.remove(&id.to_string());
                    }
                }
                if let Some(rows) = history.get_mut(&key) {
                    let rows = rows
                        .as_array_mut()
                        .context("Invalid secret-chat history rows")?;
                    let before = rows.len();
                    rows.retain(|row| message_id(row).is_none_or(|id| !ids.contains(&id)));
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

    pub(super) fn archive_rows(
        &self,
        state: &State,
        chat_id: i32,
    ) -> Result<Vec<(Value, PathBuf)>> {
        let _guard = self.guard()?;
        let settings = load(&self.settings)?;
        let mut rows = std::collections::BTreeMap::new();
        let folders = settings
            .get("archive_folders")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(settings.get("folder"));
        for folder in folders {
            let folder = Path::new(
                folder
                    .as_str()
                    .context("Invalid secret-chat archive folder")?,
            );
            let directory = folder.join(chat_id.to_string());
            let resolved = state.resolve_file(&directory, FileAccess::Write)?;
            if metadata(&directory)?.is_none() {
                continue;
            }
            let directory = resolved;
            for entry in fs::read_dir(&directory)? {
                let path = entry?.path();
                let Some(id) = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .and_then(|stem| stem.parse::<i64>().ok())
                else {
                    continue;
                };
                if path.extension().is_none_or(|extension| extension != "json") {
                    continue;
                }
                super::plain_file(&path)?;
                let path = state.resolve_file(&path, FileAccess::Read)?;
                ensure!(
                    path.starts_with(&directory),
                    "Secret-chat archive row is outside its directory"
                );
                let bytes = read_private(&path, MAX_BYTES)?
                    .context("Secret-chat archive row is missing")?;
                let row: Value =
                    serde_json::from_slice(&bytes).context("Invalid secret-chat archive row")?;
                ensure!(
                    message_id(&row) == Some(id),
                    "Secret-chat archive row ID does not match its filename"
                );
                if eligible(&row) {
                    rows.insert(id, (row, directory.clone()));
                }
            }
        }
        let mut rows: Vec<_> = rows.into_values().collect();
        rows.sort_by_cached_key(|(row, _)| message_date(row));
        Ok(rows)
    }

    pub(super) fn delete_saved_files(
        &self,
        state: &State,
        chat_id: i32,
        selected: Option<&[i64]>,
    ) -> Result<(usize, Vec<String>)> {
        let _guard = self.guard()?;
        let settings = load(&self.settings)?;
        let wanted: Option<std::collections::HashSet<i64>> =
            selected.map(|ids| ids.iter().copied().collect());
        let mut removed = 0usize;
        let mut failed = Vec::new();
        let folders = settings
            .get("archive_folders")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(settings.get("folder"));
        for folder in folders {
            let folder = Path::new(
                folder
                    .as_str()
                    .context("Invalid secret-chat archive folder")?,
            );
            let directory = folder.join(chat_id.to_string());
            let resolved = state.resolve_file(&directory, FileAccess::Write)?;
            if metadata(&directory)?.is_none() {
                continue;
            }
            let prefix = format!("secret-{chat_id}-");
            for entry in fs::read_dir(&resolved)? {
                let path = entry?.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let id = if let Some(stem) = name.strip_suffix(".json") {
                    stem.parse::<i64>().ok()
                } else {
                    format::parse_saved_media_id(&prefix, name)
                };
                let Some(id) = id else {
                    continue;
                };
                if wanted.as_ref().is_some_and(|set| !set.contains(&id)) {
                    continue;
                }
                if super::plain_file(&path).unwrap_or(false)
                    && state.resolve_file(&path, FileAccess::Write).is_ok()
                {
                    match fs::remove_file(&path) {
                        Ok(()) => removed += 1,
                        Err(_) => failed.push(path.display().to_string()),
                    }
                } else {
                    failed.push(path.display().to_string());
                }
            }
        }
        Ok((removed, failed))
    }

    pub(crate) fn archive_row(
        &self,
        state: &State,
        chat_id: i32,
        row: &Value,
    ) -> Result<Option<PathBuf>> {
        if !eligible(row) {
            return Ok(None);
        }
        let _guard = self.guard()?;
        let settings = load(&self.settings)?;
        if forgotten(&settings, &chat_id.to_string()) {
            return Ok(None);
        }
        let Some(folder) = settings.get("folder").and_then(Value::as_str) else {
            return Ok(None);
        };
        let folder = mkdir(state, &Path::new(folder).join(chat_id.to_string()))?;
        if let Some(id) = message_id(row) {
            let path = state.resolve_file(&folder.join(format!("{id}.json")), FileAccess::Write)?;
            if !super::plain_file(&path)? {
                write_atomic(&path, &serde_json::to_vec_pretty(row)?, false)?;
            }
        }
        Ok(Some(folder))
    }

    pub(crate) fn record_message(&self, message: &MessageReceived) -> Result<Value> {
        let mut row = received_row(
            message.random_id,
            &message.text,
            message.ttl,
            message.media.as_ref(),
            message.media_reference.is_some(),
            message.entities.as_deref(),
            message.reply_to,
        );
        apply_delivery_meta(&mut row, Some(message.seq_no), message.grouped_id);
        let stored = StoredSecretMedia::from_received(message);
        self.append_stored(message.chat_id, row.clone(), stored.as_ref())?;
        Ok(row)
    }

    pub(crate) fn record_service(&self, event: Event) -> Result<()> {
        let Event::ServiceActionReceived {
            chat_id,
            action_name,
            action,
            applied,
        } = event
        else {
            return Ok(());
        };
        if applied {
            match action {
                DecryptedMessageAction::DeleteMessages(action) => {
                    self.delete_saved(chat_id, Some(&action.random_ids))?;
                }
                DecryptedMessageAction::FlushHistory => {
                    self.clear(chat_id)?;
                }
                _ => {}
            }
        }
        self.append(chat_id, json!({"type":"service", "action":action_name, "applied":applied, "date":crate::time::now_utc_rfc3339()}), None)
    }
}

pub(crate) fn find_archived_media(
    folder: &Path,
    chat_id: i32,
    id: i64,
    recorded_name: Option<&str>,
) -> Result<Option<(PathBuf, String)>> {
    if let Some(name) = recorded_name.filter(|s| !s.is_empty()) {
        let path = Path::new(name);
        if path.components().count() == 1
            && path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            let full = folder.join(path);
            if super::plain_file(&full)? {
                return Ok(Some((full, name.to_owned())));
            }
        }
    }
    if metadata(folder)?.is_none() {
        return Ok(None);
    }
    let prefix = format!("secret-{chat_id}-");
    let mut legacy: Option<(PathBuf, String)> = None;
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if format::parse_saved_media_id(&prefix, name) != Some(id) || !super::plain_file(&path)? {
            continue;
        }
        if name.ends_with(".bin") {
            let owned = name.to_owned();
            legacy = Some((path, owned));
        } else {
            let owned = name.to_owned();
            return Ok(Some((path, owned)));
        }
    }
    Ok(legacy)
}

pub(super) fn received_row(
    id: i64,
    text: &str,
    ttl: i32,
    media: Option<&DecryptedMessageMedia>,
    has_file: bool,
    entities: Option<&[MessageEntity]>,
    reply_to: Option<i64>,
) -> Value {
    let details = media.and_then(format::media_details);
    let caption = details
        .as_ref()
        .map(|d| d.caption)
        .filter(|caption| !caption.is_empty())
        .unwrap_or(text);
    let is_media = details.is_some() || has_file;
    let mut row = row(id, false, caption, ttl, is_media);
    if let Some(details) = details {
        row["type"] = json!(details.kind);
        row["has_encrypted_file"] = json!(has_file);
        row["can_download"] = json!(has_file || details.is_external_document);
        if let Some((field, value)) = details.extra_field {
            row[field] = value;
        }
        if let Some(media) = media {
            meta::populate_media_fields(&mut row, media);
        }
        if !text.is_empty() && text != caption {
            row["text"] = json!(text);
        }
    } else if has_file {
        row["has_encrypted_file"] = json!(true);
        row["can_download"] = json!(true);
    }
    if let Some(entities) = entities.filter(|list| !list.is_empty()) {
        row["entities"] = json!(format::serialize_entities(entities));
    }
    if let Some(reply_id) = reply_to {
        row["reply_to_message_id"] = json!(reply_id);
        row["reply_to_message_id_str"] = json!(reply_id.to_string());
    }
    row["grouped_id"] = Value::Null;
    row
}

pub(super) fn apply_delivery_meta(row: &mut Value, seq_no: Option<i32>, grouped_id: Option<i64>) {
    if let Some(seq) = seq_no {
        row["seq_no"] = json!(seq);
    }
    match grouped_id {
        Some(group) => {
            row["grouped_id"] = json!(group);
            row["grouped_id_str"] = json!(group.to_string());
        }
        None => {
            row["grouped_id"] = Value::Null;
        }
    }
}

pub(super) fn normalize_row_ids(row: &mut Value) {
    if let Some(id) = message_id(row)
        && row.get("message_id_str").is_none()
    {
        row["message_id_str"] = json!(id.to_string());
    }
    if let Some(reply) = row
        .get("reply_to_message_id")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
        && row.get("reply_to_message_id_str").is_none()
    {
        row["reply_to_message_id_str"] = json!(reply.to_string());
    }
    if let Some(group) = row
        .get("grouped_id")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
        && row.get("grouped_id_str").is_none()
    {
        row["grouped_id_str"] = json!(group.to_string());
    }
}

pub(super) fn row(id: i64, outgoing: bool, text: &str, ttl: i32, media: bool) -> Value {
    row_with_kind(id, outgoing, text, ttl, media.then_some("document"))
}

pub(super) fn row_with_kind(
    id: i64,
    outgoing: bool,
    text: &str,
    ttl: i32,
    media_kind: Option<&str>,
) -> Value {
    let media = media_kind.is_some();
    let mut row = json!({
        "message_id": id,
        "message_id_str": id.to_string(),
        "is_outgoing": outgoing,
        "can_be_saved": ttl == 0,
        "date": crate::time::now_utc_rfc3339(),
        "type": media_kind.unwrap_or("text"),
    });
    row[if media { "caption" } else { "text" }] = json!(text);
    if ttl > 0 {
        row["self_destructs_after_seconds"] = json!(ttl);
    }
    row
}

pub(super) fn message_date(row: &Value) -> Option<PersistedDate> {
    PersistedDate::parse(row["date"].as_str()?).ok()
}

pub(super) fn message_id(row: &Value) -> Option<i64> {
    row["message_id"]
        .as_i64()
        .or_else(|| row["message_id"].as_str()?.parse().ok())
}

fn forgotten(settings: &Map<String, Value>, key: &str) -> bool {
    settings.get("forgotten").and_then(|ids| ids.get(key)) == Some(&Value::Bool(true))
}

fn load(path: &Path) -> Result<Map<String, Value>> {
    let Some(bytes) = read_private(path, MAX_BYTES)? else {
        return Ok(Map::new());
    };
    super::migration::strict_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("Secret-chat history or media registry is not valid JSON"))
}

fn save(path: &Path, rows: &Map<String, Value>) -> Result<()> {
    let bytes = serde_json::to_vec(rows)?;
    ensure!(
        bytes.len() <= MAX_BYTES,
        "Secret-chat history exceeds its byte budget"
    );
    write_atomic(path, &bytes, true)
}

pub(super) fn mkdir(state: &State, directory: &Path) -> Result<PathBuf> {
    let path = state.resolve_file(directory, FileAccess::Write)?;
    if metadata(&path)?.is_none() {
        fs::create_dir_all(&path)?;
    }
    let path = state.resolve_file(&path, FileAccess::Write)?;
    ensure!(
        metadata(&path)?.is_some_and(|m| m.is_dir()),
        "Secret-chat archive destination must be a directory"
    );
    Ok(path)
}
