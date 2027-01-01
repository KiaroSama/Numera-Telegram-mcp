//! Native secret-chat geo/venue/contact senders and ordered sequential batch sends.
use super::{
    SecretRuntime,
    arguments::{integer, string},
};
use crate::secret::history::{apply_delivery_meta, row_with_kind};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

fn require_coord(args: &Value, key: &str, min: f64, max: f64) -> Result<f64> {
    let val = args
        .get(key)
        .and_then(Value::as_f64)
        .with_context(|| format!("{key} must be a finite number"))?;
    ensure!(
        val.is_finite() && (min..=max).contains(&val),
        "{key} must be between {min} and {max}"
    );
    Ok(val)
}

// Resolve all timer spellings before selecting the upload path. The concurrent
// uploader deliberately has no per-message TTL override, so errors must not
// be interpreted as an absent timer.
const BATCH_TTL_KEYS: [&str; 4] = ["seconds", "ttl_seconds", "self_destruct_seconds", "ttl"];

fn batch_ttl(item: &Value) -> Result<i64> {
    let mut timer = None;
    for key in BATCH_TTL_KEYS {
        if let Some(value) = integer(item, key)? {
            ensure!((0..=604800).contains(&value), "Invalid {key} TTL");
            ensure!(
                timer.is_none_or(|prior| prior == value),
                "Conflicting batch TTL fields"
            );
            timer = Some(value);
        }
    }
    Ok(timer.unwrap_or(0))
}

fn is_concurrent_batch_media(item: &Value) -> bool {
    matches!(batch_ttl(item), Ok(0))
        && item["file_path"].as_str().is_some_and(|s| !s.is_empty())
}

impl SecretRuntime {
    fn inline_media_options(
        args: &Value,
        reply_to: Option<i64>,
    ) -> Result<numera_grammers_secret_chat::manager::InlineMediaOptions> {
        let ttl_raw = integer(args, "self_destruct_seconds")?
            .or(integer(args, "ttl")?)
            .unwrap_or(0);
        ensure!(
            (0..=604800).contains(&ttl_raw),
            "Invalid self_destruct_seconds TTL"
        );
        Ok(numera_grammers_secret_chat::manager::InlineMediaOptions {
            reply_to,
            ttl: (ttl_raw > 0).then_some(i32::try_from(ttl_raw)?),
            silent: args["silent"].as_bool().unwrap_or(false),
            grouped_id: integer(args, "grouped_id")?,
        })
    }

    pub(super) async fn send_location(&self, id: i32, args: &Value) -> Result<Value> {
        let lat = require_coord(args, "lat", -90.0, 90.0)?;
        let long = require_coord(args, "long", -180.0, 180.0)?;
        let reply_to = integer(args, "reply_to_message_id")?;
        let opts = Self::inline_media_options(args, reply_to)?;
        let status = self.status(id)?;
        let effective_ttl = opts.ttl.unwrap_or(status.ttl);
        let sent_id = self
            .manager
            .send_geo_point_with_options(id, lat, long, opts)
            .await?;
        Ok(self.record_structured_sent(
            id,
            sent_id,
            "geo_point",
            "geo",
            json!({"lat": lat, "long": long}),
            reply_to,
            effective_ttl,
        ))
    }

    pub(super) async fn send_venue(&self, id: i32, args: &Value) -> Result<Value> {
        let lat = require_coord(args, "lat", -90.0, 90.0)?;
        let long = require_coord(args, "long", -180.0, 180.0)?;
        let title = string(args, "title")?;
        let address = string(args, "address")?;
        let provider = args["provider"].as_str().unwrap_or_default();
        let venue_id = args["venue_id"].as_str().unwrap_or_default();
        let reply_to = integer(args, "reply_to_message_id")?;
        let opts = Self::inline_media_options(args, reply_to)?;
        let status = self.status(id)?;
        let effective_ttl = opts.ttl.unwrap_or(status.ttl);
        let sent_id = self
            .manager
            .send_venue_with_options(
                id,
                numera_grammers_secret_chat::manager::Venue {
                    lat,
                    long,
                    title: title.to_owned(),
                    address: address.to_owned(),
                    provider: provider.to_owned(),
                    venue_id: venue_id.to_owned(),
                },
                opts,
            )
            .await?;
        Ok(self.record_structured_sent(
            id,
            sent_id,
            "venue",
            "venue",
            json!({
                "lat": lat,
                "long": long,
                "title": title,
                "address": address,
                "provider": provider,
                "venue_id": venue_id,
            }),
            reply_to,
            effective_ttl,
        ))
    }

    pub(super) async fn send_contact(&self, id: i32, args: &Value) -> Result<Value> {
        let phone = string(args, "phone_number")?;
        let first_name = string(args, "first_name")?;
        let last_name = args["last_name"].as_str().unwrap_or_default();
        let user_id = i32::try_from(integer(args, "user_id")?.unwrap_or(0))
            .context("user_id must fit in a 32-bit integer")?;
        let reply_to = integer(args, "reply_to_message_id")?;
        let opts = Self::inline_media_options(args, reply_to)?;
        let status = self.status(id)?;
        let effective_ttl = opts.ttl.unwrap_or(status.ttl);
        let sent_id = self
            .manager
            .send_contact_with_options(id, phone, first_name, last_name, user_id, opts)
            .await?;
        Ok(self.record_structured_sent(
            id,
            sent_id,
            "contact",
            "contact",
            json!({
                "phone_number": phone,
                "first_name": first_name,
                "last_name": last_name,
                "user_id": user_id,
            }),
            reply_to,
            effective_ttl,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn record_structured_sent(
        &self,
        id: i32,
        random_id: i64,
        kind: &str,
        field: &str,
        payload: Value,
        reply_to: Option<i64>,
        effective_ttl: i32,
    ) -> Value {
        let mut result = json!({
            "chat_id": id,
            "message_id": random_id,
            "message_id_str": random_id.to_string(),
            "type": kind,
            field: payload.clone(),
        });
        if let Some(reply_id) = reply_to {
            result["reply_to_message_id"] = json!(reply_id);
            result["reply_to_message_id_str"] = json!(reply_id.to_string());
        }
        let saved = (|| -> Result<()> {
            if effective_ttl == 0 {
                let mut row = row_with_kind(random_id, true, "", 0, Some(kind));
                row["has_encrypted_file"] = json!(false);
                row["can_download"] = json!(false);
                row[field] = payload;
                if let Some(reply_id) = reply_to {
                    row["reply_to_message_id"] = json!(reply_id);
                    row["reply_to_message_id_str"] = json!(reply_id.to_string());
                }
                let seq = self.history.next_outgoing_seq(id)?;
                row["seq_no"] = json!(seq);
                apply_delivery_meta(&mut row, None, None);
                self.history.append_stored(id, row.clone(), None)?;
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

    /// Execute 1..=50 secret-chat send items in strict `0..N` order.
    /// Contiguous non-timed `media` runs use `v1.0.3`'s concurrent `send_files_batch`
    /// under semaphore backpressure while committing messages in exact input order.
    /// Supports chunked continuation (`start_index`, `max_items`) and string 64-bit IDs.
    pub(super) async fn send_batch(&self, id: i32, args: &Value) -> Result<Value> {
        let items = args["items"]
            .as_array()
            .context("items must be a non-empty array")?;
        ensure!(
            !items.is_empty() && items.len() <= 50,
            "items must contain between 1 and 50 entries"
        );
        let start_index = usize::try_from(integer(args, "start_index")?.unwrap_or(0))
            .context("start_index must be a non-negative integer")?;
        ensure!(
            start_index < items.len(),
            "start_index must be smaller than items length"
        );
        let max_items = match integer(args, "max_items")? {
            Some(n) => {
                let parsed = usize::try_from(n)?;
                ensure!((1..=50).contains(&parsed), "max_items must be 1..=50");
                parsed
            }
            None => items.len() - start_index,
        };
        let end_index = start_index.saturating_add(max_items).min(items.len());
        // Reject invalid or conflicting timer fields before sending any item in this chunk.
        for (offset, item) in items[start_index..end_index].iter().enumerate() {
            batch_ttl(item)
                .with_context(|| format!("Invalid batch timer at item {}", start_index + offset))?;
        }
        let stop_on_error = args["stop_on_error"].as_bool().unwrap_or(true);
        let group_media = args["group_media"].as_bool().unwrap_or(false);
        let shared_group = integer(args, "grouped_id")?.or_else(|| {
            group_media.then(|| {
                let bytes: [u8; 8] = rand::random();
                ((u64::from_le_bytes(bytes) & (i64::MAX as u64)) as i64).max(1)
            })
        });
        let mut results = Vec::with_capacity(end_index - start_index);
        let mut sent = 0usize;
        let mut failed = 0usize;
        let mut index = start_index;
        while index < end_index {
            let mut item_args = items[index].clone();
            let ttl = batch_ttl(&item_args)?;
            let Some(obj) = item_args.as_object_mut() else {
                bail!("Batch item {index} must be an object");
            };
            obj.insert("chat_id".into(), json!(id));
            for key in BATCH_TTL_KEYS {
                obj.remove(key);
            }
            if ttl > 0 {
                obj.insert("self_destruct_seconds".into(), json!(ttl));
            }
            let kind = obj
                .get("action")
                .or_else(|| obj.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("message")
                .to_owned();
            // Coerce decimal-string 64-bit IDs to avoid float64 rounding in JSON.
            for id_key in ["grouped_id", "reply_to_message_id", "message_id"] {
                if let Some(parsed) = obj
                    .get(id_key)
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<i64>().ok())
                {
                    obj.insert(id_key.into(), json!(parsed));
                }
            }
            if matches!(kind.as_str(), "message" | "text")
                && obj.get("message").is_none_or(Value::is_null)
                && let Some(txt) = obj.get("text").cloned()
            {
                obj.insert("message".into(), txt);
            }
            if kind == "media"
                && let Some(group) = shared_group
                && obj.get("grouped_id").is_none_or(Value::is_null)
            {
                obj.insert("grouped_id".into(), json!(group));
            }
            // Fast path: coalesce contiguous non-timed `media` items via `send_files_batch_settled`.
            if kind == "media" && is_concurrent_batch_media(&item_args) {
                let run_start = index;
                let mut run_end = index + 1;
                while run_end < end_index {
                    let Some(next_obj) = items[run_end].as_object() else {
                        break;
                    };
                    let next_kind = next_obj
                        .get("action")
                        .or_else(|| next_obj.get("type"))
                        .and_then(Value::as_str)
                        .unwrap_or("message");
                    if next_kind == "media" && is_concurrent_batch_media(&items[run_end]) {
                        run_end += 1;
                    } else {
                        break;
                    }
                }
                if run_end - run_start >= 2 {
                    match self
                        .send_media_run_concurrent(id, &items[run_start..run_end], shared_group)
                        .await
                    {
                        Ok(outcomes) => {
                            let mut stopped = false;
                            for (offset, item_outcome) in outcomes.into_iter().enumerate() {
                                let item_idx = run_start + offset;
                                match item_outcome {
                                    Ok(val) => {
                                        sent += 1;
                                        results.push(json!({
                                            "index": item_idx,
                                            "ok": true,
                                            "result": val,
                                        }));
                                    }
                                    Err(err) => {
                                        failed += 1;
                                        results.push(json!({
                                            "index": item_idx,
                                            "ok": false,
                                            "error": err.to_string(),
                                        }));
                                        if stop_on_error {
                                            index = item_idx + 1;
                                            stopped = true;
                                            break;
                                        }
                                    }
                                }
                            }
                            if !stopped {
                                index = run_end;
                            }
                            crate::server::request_context::report_progress(
                                (index.saturating_sub(start_index)) as f64,
                                Some(end_index.saturating_sub(start_index) as f64),
                                "batch_sending",
                                false,
                            )
                            .await;
                            if stopped {
                                break;
                            }
                            continue;
                        }
                        Err(error) => {
                            failed += 1;
                            results.push(json!({
                                "index": run_start,
                                "ok": false,
                                "error": error.to_string(),
                            }));
                            index = run_start + 1;
                            if stop_on_error {
                                break;
                            }
                            continue;
                        }
                    }
                }
            }
            let is_timed = ttl > 0;
            let outcome = match kind.as_str() {
                "message" | "text" => {
                    let m = if is_timed {
                        "send_timed_secret_message"
                    } else {
                        "send_secret_message"
                    };
                    self.send(id, m, &item_args).await
                }
                "media" => {
                    let m = if is_timed {
                        "send_timed_secret_media"
                    } else {
                        "send_secret_media"
                    };
                    self.send(id, m, &item_args).await
                }
                "external_document" | "sticker" => {
                    self.send_external_document(id, &item_args).await
                }
                "location" | "geo_point" => self.send_location(id, &item_args).await,
                "venue" => self.send_venue(id, &item_args).await,
                "contact" => self.send_contact(id, &item_args).await,
                other => Err(anyhow::anyhow!("Unsupported batch item action: {other}")),
            };
            match outcome {
                Ok(value) => {
                    sent += 1;
                    results.push(json!({"index": index, "ok": true, "result": value}));
                }
                Err(error) => {
                    failed += 1;
                    results.push(json!({"index": index, "ok": false, "error": error.to_string()}));
                    if stop_on_error {
                        break;
                    }
                }
            }
            index += 1;
            crate::server::request_context::report_progress(
                (index.saturating_sub(start_index)) as f64,
                Some(end_index.saturating_sub(start_index) as f64),
                "batch_sending",
                false,
            )
            .await;
        }
        let mut out = json!({
            "chat_id": id,
            "total": items.len(),
            "start_index": start_index,
            "next_index": index,
            "has_more": index < items.len(),
            "sent": sent,
            "failed": failed,
            "grouped_id": shared_group,
            "results": results,
        });
        if let Some(group) = shared_group {
            out["grouped_id_str"] = json!(group.to_string());
        }
        Ok(out)
    }

    async fn send_media_run_concurrent(
        &self,
        id: i32,
        slice: &[Value],
        shared_group: Option<i64>,
    ) -> Result<Vec<Result<Value>>> {
        use numera_grammers_secret_chat::{manager::BatchFileItem, media::FileSource};
        let mut batch_items = Vec::with_capacity(slice.len());
        let mut _temps = Vec::with_capacity(slice.len());
        let mut meta = Vec::with_capacity(slice.len());
        let mut total_bytes = 0u64;
        let negotiated_layer = self.status(id)?.capability_layer;
        for raw in slice {
            let mut item_args = raw.clone();
            if let Some(obj) = item_args.as_object_mut() {
                for id_key in ["grouped_id", "reply_to_message_id", "message_id"] {
                    if let Some(parsed) = obj
                        .get(id_key)
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<i64>().ok())
                    {
                        obj.insert(id_key.into(), json!(parsed));
                    }
                }
                if let Some(group) = shared_group
                    && obj.get("grouped_id").is_none_or(Value::is_null)
                {
                    obj.insert("grouped_id".into(), json!(group));
                }
            }
            let file_path = self.state.resolve_file(
                std::path::Path::new(string(&item_args, "file_path")?),
                crate::state::FileAccess::Read,
            )?;
            let raw_caption = item_args["caption"].as_str().unwrap_or_default();
            let caption_entities = item_args
                .get("caption_entities")
                .filter(|v| !v.is_null())
                .or_else(|| item_args.get("entities"));
            let (caption, parsed_entities) = super::arguments::format_message(
                raw_caption,
                item_args["parse_mode"].as_str(),
                caption_entities,
            )?;
            let reply_to = integer(&item_args, "reply_to_message_id")?;
            let silent = item_args["silent"].as_bool().unwrap_or(false);
            let no_webpage = item_args["no_webpage"].as_bool().unwrap_or(false);
            let mut options = self.file_options(
                &item_args,
                &file_path,
                &caption,
                reply_to,
                parsed_entities.clone(),
                None,
                silent,
                no_webpage,
            )?;
            total_bytes = total_bytes
                .saturating_add(std::fs::metadata(&file_path).ok().map_or(0, |m| m.len()));
            let fp_clone = file_path.clone();
            let (upload_path, temp, options) = tokio::task::spawn_blocking(move || {
                let (upload_path, temp) =
                    super::media_prep::prepare_outgoing_media(&fp_clone, &mut options)?;
                Ok::<_, anyhow::Error>((upload_path, temp, options))
            })
            .await
            .context("Media preparation task failed")??;
            let orig_name = super::calls::send::resolve_media_upload_name(
                &file_path,
                options.kind,
                item_args["file_name"].as_str(),
                temp.is_some(),
            )?;
            let kind_label = super::external::resolve_outgoing_media_kind(&file_path, &options)
                .unwrap_or("document");
            let effective_kind =
                numera_grammers_secret_chat::media::MediaKind::parse(kind_label).ok();
            let dropped = super::calls::send::media_caption_dropped_formatting(
                parsed_entities.as_deref(),
                negotiated_layer,
                effective_kind,
                &caption,
            );
            let mut options = options;
            if matches!(kind_label, "sticker" | "video_note")
                || caption.is_empty()
                || negotiated_layer < 45
            {
                options.entities = None;
            }
            let group = options.grouped_id;
            batch_items.push(BatchFileItem {
                source: FileSource::Path {
                    path: upload_path,
                    name: orig_name,
                },
                options,
            });
            _temps.push(temp);
            meta.push((
                caption,
                kind_label,
                reply_to,
                group,
                dropped,
                parsed_entities,
            ));
        }
        let outcomes = super::scope_secret_progress(
            (total_bytes > 0).then_some(total_bytes),
            self.manager.send_files_batch_settled(id, batch_items),
        )
        .await
        .map_err(|err| anyhow::anyhow!("Concurrent secret-chat batch upload failed ({err})"))?;
        let mut out = Vec::with_capacity(outcomes.len());
        for (res, (caption, kind_label, reply_to, group, dropped, parsed_entities)) in
            outcomes.into_iter().zip(meta)
        {
            match res {
                Ok(msg_id) => {
                    let recorded_entities = if negotiated_layer < 45
                        || matches!(kind_label, "sticker" | "video_note")
                    {
                        None
                    } else {
                        parsed_entities.as_deref()
                    };
                    let mut val = self.sent_result(super::calls::send::SentMessageRecord {
                        id,
                        random_id: msg_id,
                        text: &caption,
                        media_kind: Some(kind_label),
                        reply_to,
                        entities: recorded_entities,
                        grouped_id: group,
                        negotiated_layer,
                    });
                    if let Some(g) = group {
                        val["grouped_id"] = json!(g);
                        val["grouped_id_str"] = json!(g.to_string());
                    }
                    if !dropped.is_empty() {
                        val["negotiated_layer"] = json!(negotiated_layer);
                        val["dropped_entities"] = json!(dropped);
                        val["dropped_formatting"] = json!(dropped);
                        val["formatting_warning"] = json!(
                            "Some caption formatting entities were omitted for the negotiated layer or media kind"
                        );
                    }
                    out.push(Ok(val));
                }
                Err(err) => out.push(Err(anyhow::anyhow!(
                    "{}",
                    super::calls::secret_error_detail(&err)
                ))),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_batch_media_never_enters_untimed_fast_path() {
        for key in ["seconds", "ttl_seconds", "self_destruct_seconds", "ttl"] {
            let mut item = json!({"action": "media", "file_path": "fixture.png"});
            item[key] = json!(30);
            assert_eq!(batch_ttl(&item).unwrap(), 30);
            assert!(!is_concurrent_batch_media(&item));
            for invalid in [json!(-1), json!(604801), json!(true), json!("bad")] {
                item[key] = invalid;
                assert!(batch_ttl(&item).is_err());
                assert!(!is_concurrent_batch_media(&item));
            }
        }
        let plain = json!({"action": "media", "file_path": "fixture.png"});
        assert!(is_concurrent_batch_media(&plain));
        assert_eq!(batch_ttl(&plain).unwrap(), 0);
        let conflicting = json!({"seconds": 20, "ttl_seconds": 30, "file_path": "fixture.png"});
        assert!(batch_ttl(&conflicting).is_err());
        assert!(!is_concurrent_batch_media(&conflicting));
        let matching = json!({"seconds": "30", "ttl_seconds": 30});
        assert_eq!(batch_ttl(&matching).unwrap(), 30);
    }

    #[test]
    fn validates_geo_coordinate_bounds() {
        assert_eq!(
            require_coord(&json!({"lat": 35.6892}), "lat", -90.0, 90.0).ok(),
            Some(35.6892)
        );
        assert!(require_coord(&json!({"lat": 91.0}), "lat", -90.0, 90.0).is_err());
        assert!(require_coord(&json!({"long": -181.0}), "long", -180.0, 180.0).is_err());
        assert!(require_coord(&json!({"lat": "bad"}), "lat", -90.0, 90.0).is_err());
    }
}
