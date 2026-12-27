use super::*;

impl SecretHistory {
    pub(super) fn trim_existing_history(&self) -> Result<()> {
        let mut history = load(&self.history)?;
        let mut changed = false;
        for rows in history.values_mut() {
            let rows = rows
                .as_array_mut()
                .context("Invalid secret-chat history rows")?;
            let before = rows.len();
            retain_history(rows);
            changed |= rows.len() != before;
        }
        if changed {
            save(&self.history, &history)?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(in crate::secret) fn commit_delivery(
        &self,
        chat_id: i32,
        seq: i32,
        row: Value,
        reference: Option<&MediaReference>,
    ) -> Result<()> {
        let stored = reference.cloned().map(StoredSecretMedia::Encrypted);
        self.commit_delivery_stored(chat_id, seq, row, stored.as_ref())
    }

    pub(in crate::secret) fn commit_delivery_stored(
        &self,
        chat_id: i32,
        seq: i32,
        row: Value,
        media: Option<&StoredSecretMedia>,
    ) -> Result<()> {
        let id = message_id(&row).context("Secret-chat delivery has no message ID")?;
        ensure!(
            row["self_destructs_after_seconds"].as_u64().unwrap_or(0) == 0,
            "Timed secret-chat deliveries cannot be persisted into ordinary consumer snapshots; delivery left pending"
        );
        let _guard = self.guard()?;
        let mut settings = load(&self.settings)?;
        let chat = chat_id.to_string();
        ensure!(
            !forgotten(&settings, &chat),
            "Secret chat was forgotten locally"
        );
        let receipts = settings
            .entry("delivery_receipts")
            .or_insert_with(|| json!({}));
        let key = format!("{chat_id}:{seq}");
        if let Some(saved) = receipts.get(&key) {
            ensure!(
                saved.as_i64() == Some(id),
                "Secret-chat delivery identity changed"
            );
        }
        self.append_locked(chat, row, media)?;
        receipts
            .as_object_mut()
            .context("Invalid secret-chat delivery receipts")?
            .insert(key, json!(id));
        save(&self.settings, &settings)
    }

    pub(in crate::secret) fn delivery_committed(&self, chat_id: i32, seq: i32) -> Result<bool> {
        let _guard = self.guard()?;
        Ok(load(&self.settings)?
            .get("delivery_receipts")
            .and_then(|receipts| receipts.get(format!("{chat_id}:{seq}")))
            .and_then(Value::as_i64)
            .is_some())
    }

    pub(in crate::secret) fn mark_closed_tombstone(&self, chat_id: i32) -> Result<()> {
        let _guard = self.guard()?;
        let mut settings = load(&self.settings)?;
        let entry = settings
            .entry("closed_tombstones")
            .or_insert_with(|| json!({}));
        entry
            .as_object_mut()
            .context("Invalid closed_tombstones map")?
            .insert(chat_id.to_string(), json!(true));
        save(&self.settings, &settings)
    }

    pub(in crate::secret) fn is_closed_tombstone(&self, chat_id: i32) -> Result<bool> {
        let _guard = self.guard()?;
        Ok(load(&self.settings)?
            .get("closed_tombstones")
            .and_then(|m| m.get(chat_id.to_string()))
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    /// Assign a strictly increasing per-chat sequence number for outgoing history rows
    /// so sequential sends within the same second always stay in send order.
    pub(in crate::secret) fn next_outgoing_seq(&self, chat_id: i32) -> Result<i64> {
        let _guard = self.guard()?;
        let mut settings = load(&self.settings)?;
        let map = settings
            .entry("outgoing_seq")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .context("Invalid outgoing_seq map")?;
        let key = chat_id.to_string();
        let next = map.get(&key).and_then(Value::as_i64).unwrap_or(0) + 1;
        map.insert(key, json!(next));
        save(&self.settings, &settings)?;
        Ok(next)
    }

    /// Resolve the per-chat auto-save directory for incoming media files, including
    /// timed/self-destructing media (`ttl > 0`). Does not write plaintext chat JSON.
    pub(in crate::secret) fn auto_save_dir_for_media(
        &self,
        state: &State,
        chat_id: i32,
    ) -> Result<Option<PathBuf>> {
        let _guard = self.guard()?;
        let settings = load(&self.settings)?;
        if forgotten(&settings, &chat_id.to_string()) {
            return Ok(None);
        }
        let Some(folder) = settings.get("folder").and_then(Value::as_str) else {
            return Ok(None);
        };
        Ok(Some(mkdir(
            state,
            &Path::new(folder).join(chat_id.to_string()),
        )?))
    }

    /// Record the preserved on-disk filename on an archived non-timed JSON row so
    /// `export_secret_chat` locates original-filename downloads without renaming them.
    pub(in crate::secret) fn record_saved_media_file(
        &self,
        state: &State,
        chat_id: i32,
        id: i64,
        file_name: &str,
    ) -> Result<()> {
        let _guard = self.guard()?;
        let settings = load(&self.settings)?;
        let Some(folder) = settings.get("folder").and_then(Value::as_str) else {
            return Ok(());
        };
        let row_path = Path::new(folder)
            .join(chat_id.to_string())
            .join(format!("{id}.json"));
        let Ok(resolved) = state.resolve_file(&row_path, FileAccess::Write) else {
            return Ok(());
        };
        let Some(bytes) = read_private(&resolved, MAX_BYTES)? else {
            return Ok(());
        };
        let mut row: Value = serde_json::from_slice(&bytes)?;
        if row.get("saved_media_file").and_then(Value::as_str) == Some(file_name) {
            return Ok(());
        }
        row["saved_media_file"] = json!(file_name);
        write_atomic(&resolved, &serde_json::to_vec_pretty(&row)?, true)
    }

    /// Record a metadata-only notice for an auto-saved timed media message (`ttl > 0`)
    /// so callers can discover saved files without polluting durable plaintext history.
    pub(in crate::secret) fn record_timed_media_notice(
        &self,
        chat_id: i32,
        notice: Value,
    ) -> Result<()> {
        let Some(id) = message_id(&notice) else {
            return Ok(());
        };
        let _guard = self.guard()?;
        let mut settings = load(&self.settings)?;
        let map = settings
            .entry("timed_media_notices")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .context("Invalid timed_media_notices map")?;
        let key = chat_id.to_string();
        let list = map
            .entry(key)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .context("Invalid timed_media_notices list")?;
        list.retain(|entry| message_id(entry) != Some(id));
        list.push(notice);
        list.sort_by_key(|entry| {
            (
                entry
                    .get("seq_no")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MAX),
                message_date(entry),
                message_id(entry).unwrap_or(0),
            )
        });
        if list.len() > 200 {
            let drain = list.len() - 200;
            list.drain(..drain);
        }
        save(&self.settings, &settings)
    }

    /// Return metadata-only notices for auto-saved timed media (`ttl > 0`) in ascending `seq_no` order.
    pub(in crate::secret) fn list_timed_media_notices(
        &self,
        chat_id: i32,
        limit: usize,
    ) -> Result<Vec<Value>> {
        let _guard = self.guard()?;
        let settings = load(&self.settings)?;
        let Some(list) = settings
            .get("timed_media_notices")
            .and_then(|m| m.get(chat_id.to_string()))
            .and_then(Value::as_array)
        else {
            return Ok(Vec::new());
        };
        let mut items = list.clone();
        items.sort_by_key(|entry| {
            (
                entry
                    .get("seq_no")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MAX),
                message_date(entry),
                message_id(entry).unwrap_or(0),
            )
        });
        if items.len() > limit {
            items = items.split_off(items.len() - limit);
        }
        Ok(items)
    }

    /// Update a per-chat `seq_no`-ordered manifest inside `auto_save_folder/<chat_id>/order-manifest.json`
    /// covering ordinary, album (`grouped_id`), and timed (`ttl > 0`) saved media.
    pub(in crate::secret) fn update_order_manifest(
        &self,
        state: &State,
        folder: &Path,
        entry: Value,
    ) -> Result<()> {
        let Some(id) = message_id(&entry) else {
            return Ok(());
        };
        let manifest_path = folder.join("order-manifest.json");
        let Ok(resolved) = state.resolve_file(&manifest_path, FileAccess::Write) else {
            return Ok(());
        };
        let mut entries: Vec<Value> = read_private(&resolved, MAX_BYTES)?
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        entries.retain(|item| message_id(item) != Some(id));
        entries.push(entry);
        entries.sort_by_key(|item| {
            (
                item.get("seq_no")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MAX),
                message_date(item),
                message_id(item).unwrap_or(0),
            )
        });
        if entries.len() > 2000 {
            let drain = entries.len() - 2000;
            entries.drain(..drain);
        }
        write_atomic(&resolved, &serde_json::to_vec_pretty(&entries)?, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn tracks_closed_tombstones_outgoing_seq_and_timed_media_autosave_dir() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        let files_dir = dir.path().join("files");
        std::fs::create_dir_all(&files_dir).unwrap();
        let state = State::at(state_dir, vec![files_dir.clone()]).unwrap();
        let hist = SecretHistory::open(dir.path(), "tomb_test", &BTreeMap::new()).unwrap();

        assert!(!hist.is_closed_tombstone(1777113207).unwrap());
        hist.mark_closed_tombstone(1777113207).unwrap();
        assert!(hist.is_closed_tombstone(1777113207).unwrap());

        assert_eq!(hist.next_outgoing_seq(42).unwrap(), 1);
        assert_eq!(hist.next_outgoing_seq(42).unwrap(), 2);
        assert_eq!(hist.next_outgoing_seq(43).unwrap(), 1);

        let folder = files_dir.join("auto");
        hist.set_auto_save_folder(&state, Some(&folder)).unwrap();
        let media_dir = hist.auto_save_dir_for_media(&state, 42).unwrap().unwrap();
        assert_eq!(
            media_dir,
            std::fs::canonicalize(&folder).unwrap().join("42")
        );

        hist.record_timed_media_notice(
            42,
            json!({"message_id": 20, "seq_no": 4, "date": "2026-12-27T00:00:01Z", "timed_media": true, "self_destructs_after_seconds": 10}),
        )
        .unwrap();
        hist.record_timed_media_notice(
            42,
            json!({"message_id": 10, "seq_no": 2, "date": "2026-12-27T00:00:02Z", "timed_media": true, "self_destructs_after_seconds": 10}),
        )
        .unwrap();
        let notices = hist.list_timed_media_notices(42, 10).unwrap();
        assert_eq!(notices.len(), 2);
        assert_eq!(notices[0]["seq_no"], 2);
        assert_eq!(notices[1]["seq_no"], 4);

        hist.update_order_manifest(
            &state,
            &media_dir,
            json!({"message_id": 20, "seq_no": 4, "date": "2026-12-27T00:00:01Z"}),
        )
        .unwrap();
        hist.update_order_manifest(
            &state,
            &media_dir,
            json!({"message_id": 10, "seq_no": 2, "date": "2026-12-27T00:00:02Z"}),
        )
        .unwrap();
        let manifest: Vec<Value> =
            serde_json::from_slice(&std::fs::read(media_dir.join("order-manifest.json")).unwrap())
                .unwrap();
        assert_eq!(manifest[0]["message_id"], 10);
        assert_eq!(manifest[1]["message_id"], 20);

        hist.forget_chat(42).unwrap();
        assert!(hist.auto_save_dir_for_media(&state, 42).unwrap().is_none());
        assert!(hist.list_timed_media_notices(42, 10).unwrap().is_empty());
    }
}
