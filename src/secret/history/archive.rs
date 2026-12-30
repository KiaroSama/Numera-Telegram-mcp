use super::*;

impl SecretHistory {
    pub(in crate::secret) fn archive_rows(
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
                crate::secret::plain_file(&path)?;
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

    pub(in crate::secret) fn delete_saved_files(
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
            let mut deleted_ids = std::collections::HashSet::new();
            let mut extra_media_names = Vec::new();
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
                if name.ends_with(".json")
                    && crate::secret::plain_file(&path).unwrap_or(false)
                    && let Ok(Some(bytes)) = read_private(&path, MAX_BYTES)
                    && let Ok(row) = serde_json::from_slice::<Value>(&bytes)
                {
                    if let Some(saved_name) = row.get("saved_media_file").and_then(Value::as_str)
                        && !saved_name.contains(['/', '\\'])
                        && saved_name != "."
                        && saved_name != ".."
                    {
                        extra_media_names.push(saved_name.to_owned());
                    }
                    deleted_ids.insert(id);
                }
                if crate::secret::plain_file(&path).unwrap_or(false)
                    && state.resolve_file(&path, FileAccess::Write).is_ok()
                {
                    match fs::remove_file(&path) {
                        Ok(()) => {
                            removed += 1;
                            deleted_ids.insert(id);
                        }
                        Err(_) => failed.push(path.display().to_string()),
                    }
                } else {
                    failed.push(path.display().to_string());
                }
            }
            for media_name in extra_media_names {
                let target = resolved.join(&media_name);
                if metadata(&target).ok().flatten().is_some()
                    && crate::secret::plain_file(&target).unwrap_or(false)
                    && state.resolve_file(&target, FileAccess::Write).is_ok()
                {
                    match fs::remove_file(&target) {
                        Ok(()) => removed += 1,
                        Err(_) => failed.push(target.display().to_string()),
                    }
                }
            }
            if !deleted_ids.is_empty() {
                let manifest = resolved.join("order-manifest.json");
                if metadata(&manifest).ok().flatten().is_some()
                    && let Ok(resolved_manifest) = state.resolve_file(&manifest, FileAccess::Write)
                    && let Ok(Some(bytes)) = read_private(&resolved_manifest, MAX_BYTES)
                    && let Ok(mut entries) = serde_json::from_slice::<Vec<Value>>(&bytes)
                {
                    let before = entries.len();
                    entries.retain(|item| {
                        message_id(item).is_none_or(|mid| !deleted_ids.contains(&mid))
                    });
                    if entries.len() != before {
                        let _ = write_atomic(
                            &resolved_manifest,
                            &serde_json::to_vec_pretty(&entries)?,
                            true,
                        );
                    }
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
            if !crate::secret::plain_file(&path)? {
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
            if crate::secret::plain_file(&full)? {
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
        if format::parse_saved_media_id(&prefix, name) != Some(id)
            || !crate::secret::plain_file(&path)?
        {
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

pub(in crate::secret) fn received_row(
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

pub(in crate::secret) fn apply_delivery_meta(
    row: &mut Value,
    seq_no: Option<i32>,
    grouped_id: Option<i64>,
) {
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

pub(in crate::secret) fn normalize_row_ids(row: &mut Value) {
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

pub(in crate::secret) fn row(id: i64, outgoing: bool, text: &str, ttl: i32, media: bool) -> Value {
    row_with_kind(id, outgoing, text, ttl, media.then_some("document"))
}

pub(in crate::secret) fn row_with_kind(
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

pub(in crate::secret) fn message_date(row: &Value) -> Option<PersistedDate> {
    PersistedDate::parse(row["date"].as_str()?).ok()
}

pub(in crate::secret) fn message_id(row: &Value) -> Option<i64> {
    row["message_id"]
        .as_i64()
        .or_else(|| row["message_id"].as_str()?.parse().ok())
}

pub(in crate::secret) fn forgotten(settings: &Map<String, Value>, key: &str) -> bool {
    settings.get("forgotten").and_then(|ids| ids.get(key)) == Some(&Value::Bool(true))
}

pub(in crate::secret) fn load(path: &Path) -> Result<Map<String, Value>> {
    let Some(bytes) = read_private(path, MAX_BYTES)? else {
        return Ok(Map::new());
    };
    crate::secret::migration::strict_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("Secret-chat history or media registry is not valid JSON"))
}

pub(in crate::secret) fn save(path: &Path, rows: &Map<String, Value>) -> Result<()> {
    let bytes = serde_json::to_vec(rows)?;
    ensure!(
        bytes.len() <= MAX_BYTES,
        "Secret-chat history exceeds its byte budget"
    );
    write_atomic(path, &bytes, true)
}

pub(in crate::secret) fn mkdir(state: &State, directory: &Path) -> Result<PathBuf> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn archives_finds_normalizes_and_deletes_saved_secret_rows() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::at(dir.path().join("state"), vec![dir.path().to_owned()]).unwrap();
        let archive_dir = dir.path().join("archive");
        let hist = SecretHistory::open(dir.path(), "arch_test", &BTreeMap::new()).unwrap();
        let mut settings = Map::new();
        settings.insert("folder".into(), json!(archive_dir.to_string_lossy()));
        save(&hist.settings, &settings).unwrap();

        let mut r1 = row_with_kind(101, false, "hello", 0, Some("photo"));
        apply_delivery_meta(&mut r1, Some(3), Some(9_007_199_254_740_993));
        r1["reply_to_message_id"] = json!("55");
        normalize_row_ids(&mut r1);
        assert_eq!(r1["message_id_str"], "101");
        assert_eq!(r1["reply_to_message_id_str"], "55");
        assert_eq!(r1["grouped_id_str"], "9007199254740993");
        assert_eq!(r1["seq_no"], 3);

        let folder = hist.archive_row(&state, 42, &r1).unwrap().unwrap();
        let media_path = folder.join("secret-42-101.bin");
        std::fs::write(&media_path, b"payload").unwrap();
        let found = find_archived_media(&folder, 42, 101, None)
            .unwrap()
            .unwrap();
        assert_eq!(found.1, "secret-42-101.bin");
        let found_named = find_archived_media(&folder, 42, 101, Some("secret-42-101.bin"))
            .unwrap()
            .unwrap();
        assert_eq!(found_named.1, "secret-42-101.bin");
        assert!(
            find_archived_media(&dir.path().join("missing"), 42, 101, None)
                .unwrap()
                .is_none()
        );

        let timed = row_with_kind(102, false, "ephemeral", 10, None);
        assert!(hist.archive_row(&state, 42, &timed).unwrap().is_none());

        let rows = hist.archive_rows(&state, 42).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(message_id(&rows[0].0), Some(101));

        let (removed, failed) = hist.delete_saved_files(&state, 42, Some(&[101])).unwrap();
        assert_eq!(removed, 2);
        assert!(failed.is_empty());
        assert!(hist.archive_rows(&state, 42).unwrap().is_empty());

        assert!(!forgotten(&settings, "42"));
        assert!(
            hist.record_service(Event::ServiceActionReceived {
                chat_id: 42,
                action_name: "flush_history".into(),
                action: DecryptedMessageAction::FlushHistory,
                applied: true,
            })
            .is_ok()
        );
    }
}
