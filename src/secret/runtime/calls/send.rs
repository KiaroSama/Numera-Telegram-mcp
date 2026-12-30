//! Outgoing secret-chat message and media sending, formatting/entity checks,
//! custom `file_name` handling, and local history recording.
use super::super::{arguments::*, media_prep, *};
use super::secret_error_detail;
use numera_grammers_secret_chat::media::{MediaKind, Metadata};
use serde_json::json;

/// Validate and normalize an optional outgoing `file_name` override while keeping
/// `VoiceNote` and `VideoNote` free of `DocumentAttributeFilename`.
pub(in crate::secret::runtime) fn resolve_media_upload_name(
    path: &Path,
    kind: Option<MediaKind>,
    explicit_name: Option<&str>,
    was_transcoded: bool,
) -> Result<Option<String>> {
    if matches!(kind, Some(MediaKind::VoiceNote | MediaKind::VideoNote)) {
        return Ok(None);
    }
    if let Some(raw) = explicit_name.filter(|s| !s.trim().is_empty()) {
        let cleaned = super::super::super::history::meta::sanitize_incoming_filename(raw)
            .context("file_name must be a safe filename without path separators")?;
        return Ok(Some(cleaned));
    }
    if was_transcoded {
        let ext = match kind {
            Some(MediaKind::VideoNote) => "mp4",
            Some(MediaKind::VoiceNote) => "ogg",
            _ => "bin",
        };
        return Ok(path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| format!("{s}.{ext}")));
    }
    Ok(None)
}

/// Record entities dropped either by the negotiated secret-chat layer or because
/// secret-chat media captions carry plain text on the wire without entity lists.
pub(in crate::secret::runtime) fn media_caption_dropped_formatting(
    entities: Option<&[tl::enums::MessageEntity]>,
    negotiated_layer: i32,
) -> Vec<Value> {
    let Some(list) = entities.filter(|l| !l.is_empty()) else {
        return Vec::new();
    };
    let mut dropped = entities_dropped_for_layer(list, negotiated_layer);
    if dropped.len() < list.len() {
        for entity in list {
            let (kind, offset, length) = match entity {
                tl::enums::MessageEntity::Bold(e) => ("bold", e.offset, e.length),
                tl::enums::MessageEntity::Italic(e) => ("italic", e.offset, e.length),
                tl::enums::MessageEntity::Underline(e) => ("underline", e.offset, e.length),
                tl::enums::MessageEntity::Strike(e) => ("strike", e.offset, e.length),
                tl::enums::MessageEntity::Spoiler(e) => ("spoiler", e.offset, e.length),
                tl::enums::MessageEntity::Code(e) => ("code", e.offset, e.length),
                tl::enums::MessageEntity::Pre(e) => ("pre", e.offset, e.length),
                tl::enums::MessageEntity::TextUrl(e) => ("text_url", e.offset, e.length),
                tl::enums::MessageEntity::Blockquote(e) => ("blockquote", e.offset, e.length),
                tl::enums::MessageEntity::CustomEmoji(e) => ("custom_emoji", e.offset, e.length),
                tl::enums::MessageEntity::Mention(e) => ("mention", e.offset, e.length),
                tl::enums::MessageEntity::Hashtag(e) => ("hashtag", e.offset, e.length),
                tl::enums::MessageEntity::BotCommand(e) => ("bot_command", e.offset, e.length),
                tl::enums::MessageEntity::Url(e) => ("url", e.offset, e.length),
                tl::enums::MessageEntity::Email(e) => ("email", e.offset, e.length),
                _ => ("entity", 0, 0),
            };
            let already = dropped.iter().any(|entry| {
                entry["type"].as_str() == Some(kind)
                    && entry["offset"].as_i64() == Some(i64::from(offset))
                    && entry["length"].as_i64() == Some(i64::from(length))
            });
            if !already {
                dropped.push(json!({
                    "type": kind,
                    "offset": offset,
                    "length": length,
                    "reason": "secret_media_caption_plain_only",
                }));
            }
        }
    }
    dropped
}

pub(in crate::secret::runtime) struct SentMessageRecord<'a> {
    pub(in crate::secret::runtime) id: i32,
    pub(in crate::secret::runtime) random_id: i64,
    pub(in crate::secret::runtime) text: &'a str,
    pub(in crate::secret::runtime) media_kind: Option<&'a str>,
    pub(in crate::secret::runtime) reply_to: Option<i64>,
    pub(in crate::secret::runtime) entities: Option<&'a [tl::enums::MessageEntity]>,
    pub(in crate::secret::runtime) grouped_id: Option<i64>,
}

impl SecretRuntime {
    pub(in crate::secret::runtime) async fn send(
        &self,
        id: i32,
        method: &str,
        args: &Value,
    ) -> Result<Value> {
        let media = method.ends_with("media");
        let text = if media {
            args["caption"].as_str().unwrap_or_default()
        } else {
            string(args, "message")?
        };
        let source = if media {
            Some(
                self.state
                    .resolve_file(Path::new(string(args, "file_path")?), FileAccess::Read)?,
            )
        } else {
            None
        };
        let reply = integer(args, "reply_to_message_id")?;
        let caption_entities = if media {
            args.get("caption_entities")
                .filter(|v| !v.is_null())
                .or_else(|| args.get("entities"))
        } else {
            args.get("entities")
        };
        let (formatted, entities) =
            format_message(text, args["parse_mode"].as_str(), caption_entities)?;
        let options = if media {
            Some(self.file_options(args, &formatted, reply)?)
        } else {
            None
        };
        let status = self.status(id)?;
        let previous = status.ttl;
        let negotiated_layer = status.capability_layer;
        let dropped = if media {
            media_caption_dropped_formatting(entities.as_deref(), negotiated_layer)
        } else {
            entities
                .as_deref()
                .map(|list| entities_dropped_for_layer(list, negotiated_layer))
                .unwrap_or_default()
        };
        let timed = method.starts_with("send_timed_");
        let ttl = if timed {
            let ttl = i32::try_from(if args["seconds"].is_null() {
                required_int(args, "ttl_seconds")?
            } else {
                required_int(args, "seconds")?
            })?;
            ensure!((1..=604800).contains(&ttl), "Invalid timed secret-chat TTL");
            ttl
        } else {
            previous
        };
        // Run all local fallible preparation (transcode, thumbnail, filename check)
        // BEFORE mutating the live secret-chat TTL.
        let explicit_name = args["file_name"].as_str();
        let prepared = if let Some((path, mut options)) = source.zip(options) {
            let (upload_path, temp_file) = media_prep::prepare_outgoing_media(&path, &mut options)?;
            let orig_name =
                resolve_media_upload_name(&path, options.kind, explicit_name, temp_file.is_some())?;
            let outgoing_kind =
                external::resolve_outgoing_media_kind(&path, &options).unwrap_or("document");
            Some((upload_path, temp_file, orig_name, options, outgoing_kind))
        } else {
            None
        };
        let (outgoing_kind, grouped_id) = match &prepared {
            Some((_, _, _, opts, kind)) => (Some(*kind), opts.grouped_id),
            None => (None, None),
        };
        if timed
            && ttl != previous
            && let Err(error) = self.manager.set_ttl(id, ttl).await
        {
            let outcome = match self.manager.status(id) {
                Ok(chat) if chat.ttl == previous => "the local timer is unchanged",
                Ok(_) if self.manager.set_ttl(id, previous).await.is_ok() => {
                    "the prior timer was restored"
                }
                _ => "restoration of the prior timer could not be confirmed",
            };
            return Err(anyhow::Error::new(error)
                .context(format!("Timed secret-chat message was not sent; {outcome}")));
        }
        if timed {
            let live_ttl = self.manager.status(id)?.ttl;
            if live_ttl != ttl {
                if live_ttl != previous {
                    let _ = self.manager.set_ttl(id, previous).await;
                }
                bail!(
                    "Secret-chat timer changed concurrently from {ttl}s to {live_ttl}s before sending; message was not sent"
                );
            }
        }
        let sent = if let Some((upload_path, _temp_file, orig_name, options, _)) = prepared {
            self.manager
                .send_file(
                    id,
                    FileSource::Path {
                        path: upload_path,
                        name: orig_name,
                    },
                    options,
                )
                .await
        } else {
            self.manager
                .send_message(id, &formatted, entities.clone(), reply)
                .await
        };
        let observed_ttl = self.manager.status(id).map(|chat| chat.ttl).unwrap_or(ttl);
        let restoration = if timed && observed_ttl != previous {
            self.manager.set_ttl(id, previous).await
        } else {
            Ok(())
        };
        let msg = match sent {
            Ok(id) => id,
            Err(error) => {
                let detail = secret_error_detail(&error);
                let message = if restoration.is_ok() {
                    format!("Secret-chat send did not confirm ({detail})")
                } else {
                    format!(
                        "Secret-chat send did not confirm and the prior timer could not be restored ({detail})"
                    )
                };
                return Err(anyhow::Error::new(error).context(message));
            }
        };
        let recorded_entities = if media { None } else { entities.as_deref() };
        let mut result = if observed_ttl == 0 {
            self.sent_result(SentMessageRecord {
                id,
                random_id: msg,
                text: &formatted,
                media_kind: outgoing_kind,
                reply_to: reply,
                entities: recorded_entities,
                grouped_id,
            })
        } else {
            let mut out = json!({"chat_id":id,"message_id":msg,"message_id_str":msg.to_string()});
            if let Some(reply_id) = reply {
                out["reply_to_message_id"] = json!(reply_id);
                out["reply_to_message_id_str"] = json!(reply_id.to_string());
            }
            out
        };
        if let Some(group) = grouped_id {
            result["grouped_id"] = json!(group);
            result["grouped_id_str"] = json!(group.to_string());
        }
        if !dropped.is_empty() {
            result["negotiated_layer"] = json!(negotiated_layer);
            result["dropped_entities"] = json!(dropped);
            if media {
                result["dropped_formatting"] = json!(dropped);
                result["formatting_warning"] = json!(
                    "Secret-chat media captions carry plain text on the wire; formatting entities were omitted"
                );
            } else {
                result["entities_warning"] =
                    json!("Some entities require a higher secret-chat layer and were omitted");
            }
        }
        result["ttl_seconds"] = json!(observed_ttl);
        if timed && observed_ttl != ttl {
            result["requested_ttl_seconds"] = json!(ttl);
            result["ttl_changed_concurrently"] = json!(true);
        }
        result["previous_timer"] = json!(previous);
        result["timer_restored"] = json!(restoration.is_ok());
        Ok(result)
    }

    pub(in crate::secret::runtime) fn file_options(
        &self,
        args: &Value,
        text: &str,
        reply_to: Option<i64>,
    ) -> Result<SendFileOptions> {
        ensure!(
            integer(args, "self_destruct_seconds")?.unwrap_or(0) == 0,
            "Per-message media TTL is unsupported; use the timed media tool"
        );
        let kind = if args["as_voice"] == true {
            Some(MediaKind::VoiceNote)
        } else if args["as_video_note"] == true {
            Some(MediaKind::VideoNote)
        } else {
            args["kind"].as_str().map(MediaKind::parse).transpose()?
        };
        let number = |name| -> Result<Option<i32>> {
            integer(args, name)?
                .map(i32::try_from)
                .transpose()
                .map_err(Into::into)
        };
        let text_field = |name: &str| args[name].as_str().map(str::to_owned);
        let mut metadata = Metadata {
            duration: number("duration")?,
            width: number("width")?,
            height: number("height")?,
            title: text_field("title"),
            performer: text_field("performer"),
            sticker_alt: text_field("sticker_alt"),
            ..Default::default()
        };
        if !args["waveform"].is_null() {
            let raw: Vec<u8> = serde_json::from_value(args["waveform"].clone())
                .context("Invalid voice waveform")?;
            metadata.waveform = Some(super::super::super::history::meta::pack_waveform_samples(
                &raw,
            ));
        }
        if let Some(path) = path(args, "thumbnail_path") {
            let thumb_path = self.state.resolve_file(path, FileAccess::Read)?;
            let is_photo = match super::super::arguments::path(args, "file_path") {
                Some(target) => {
                    super::super::media_prep::effective_media_kind(
                        target,
                        kind,
                        args["mime_type"].as_str(),
                        text,
                    ) == MediaKind::Photo
                }
                None => kind == Some(MediaKind::Photo),
            };
            let (bytes, width, height) =
                crate::media_prep::prepare_custom_thumbnail(&thumb_path, is_photo)?;
            metadata.thumbnail_size = Some((width, height));
            metadata.thumbnail = Some(bytes);
        }
        Ok(SendFileOptions {
            caption: text.into(),
            kind,
            reply_to,
            grouped_id: integer(args, "grouped_id")?,
            metadata,
            ..Default::default()
        })
    }

    pub(in crate::secret::runtime) fn sent_result(&self, record: SentMessageRecord<'_>) -> Value {
        let mut result = json!({
            "chat_id": record.id,
            "message_id": record.random_id,
            "message_id_str": record.random_id.to_string(),
        });
        if let Some(kind) = record.media_kind {
            result["type"] = json!(kind);
        }
        if let Some(reply_id) = record.reply_to {
            result["reply_to_message_id"] = json!(reply_id);
            result["reply_to_message_id_str"] = json!(reply_id.to_string());
        }
        if self.record_sent(&record).is_err() {
            result["history_warning"] =
                json!("Telegram confirmed the send, but local history could not be saved");
        }
        result
    }

    fn record_sent(&self, record: &SentMessageRecord<'_>) -> Result<()> {
        let SentMessageRecord {
            id,
            random_id,
            text,
            media_kind,
            reply_to,
            entities,
            grouped_id,
        } = *record;
        if self.manager.status(id)?.ttl == 0 {
            let mut row = row_with_kind(random_id, true, text, 0, media_kind);
            if let Some(reply_id) = reply_to {
                row["reply_to_message_id"] = json!(reply_id);
                row["reply_to_message_id_str"] = json!(reply_id.to_string());
            }
            if let Some(list) = entities.filter(|list| !list.is_empty()) {
                use grammers_tl_types::{Deserializable, Serializable};
                let converted: Vec<_> = list
                    .iter()
                    .filter_map(|e| {
                        numera_grammers_secret_chat::enums::MessageEntity::from_bytes(&e.to_bytes())
                            .ok()
                    })
                    .collect();
                if !converted.is_empty() {
                    row["entities"] = json!(
                        super::super::super::history::format::serialize_entities(&converted)
                    );
                }
            }
            if let Ok(seq) = self.history.next_outgoing_seq(id) {
                row["seq_no"] = json!(seq);
            }
            super::super::super::history::apply_delivery_meta(&mut row, None, grouped_id);
            self.history.append(id, row.clone(), None)?;
            self.history.archive_row(&self.state, id, &row)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_upload_name_honors_explicit_name_and_omits_for_voice_and_video_notes() {
        let path = Path::new("clip.mp4");
        assert_eq!(
            resolve_media_upload_name(path, Some(MediaKind::VideoNote), Some("custom.mp4"), true)
                .unwrap(),
            None
        );
        assert_eq!(
            resolve_media_upload_name(path, Some(MediaKind::VoiceNote), Some("voice.ogg"), true)
                .unwrap(),
            None
        );
        assert_eq!(
            resolve_media_upload_name(
                path,
                Some(MediaKind::Document),
                Some("../../report.pdf"),
                false
            )
            .unwrap(),
            Some("report.pdf".to_owned())
        );
        assert!(
            resolve_media_upload_name(path, Some(MediaKind::Document), Some("CON.txt"), false)
                .is_err()
        );
    }

    #[test]
    fn media_caption_reports_dropped_formatting_for_plain_wire_captions() {
        let entities = vec![
            tl::types::MessageEntityBold {
                offset: 0,
                length: 5,
            }
            .into(),
            tl::types::MessageEntityCustomEmoji {
                offset: 6,
                length: 2,
                document_id: 12345,
            }
            .into(),
        ];
        let dropped = media_caption_dropped_formatting(Some(&entities), 101);
        assert_eq!(dropped.len(), 2);
        assert!(
            dropped
                .iter()
                .any(|e| e["type"] == "bold" && e["reason"] == "secret_media_caption_plain_only")
        );
        assert!(dropped.iter().any(|e| e["type"] == "custom_emoji"));
    }
}
