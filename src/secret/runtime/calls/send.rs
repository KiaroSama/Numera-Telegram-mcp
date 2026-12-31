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

/// Record entities dropped by the negotiated secret-chat layer (or because a
/// captionless media kind like `Sticker` or `VideoNote` cannot carry entities).
pub(in crate::secret::runtime) fn media_caption_dropped_formatting(
    entities: Option<&[tl::enums::MessageEntity]>,
    negotiated_layer: i32,
    kind: Option<MediaKind>,
    caption: &str,
) -> Vec<Value> {
    let Some(list) = entities.filter(|l| !l.is_empty()) else {
        return Vec::new();
    };
    let captionless =
        caption.is_empty() || matches!(kind, Some(MediaKind::Sticker | MediaKind::VideoNote));
    if !captionless && negotiated_layer >= 45 {
        return entities_dropped_for_layer(list, negotiated_layer);
    }
    let reason = if captionless {
        "media_kind_has_no_caption"
    } else {
        "layer_below_45"
    };
    list.iter()
        .map(|entity| {
            let (kind_name, offset, length) = match entity {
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
            json!({
                "type": kind_name,
                "offset": offset,
                "length": length,
                "reason": reason,
            })
        })
        .collect()
}

pub(in crate::secret::runtime) struct SentMessageRecord<'a> {
    pub(in crate::secret::runtime) id: i32,
    pub(in crate::secret::runtime) random_id: i64,
    pub(in crate::secret::runtime) text: &'a str,
    pub(in crate::secret::runtime) media_kind: Option<&'a str>,
    pub(in crate::secret::runtime) reply_to: Option<i64>,
    pub(in crate::secret::runtime) entities: Option<&'a [tl::enums::MessageEntity]>,
    pub(in crate::secret::runtime) grouped_id: Option<i64>,
    pub(in crate::secret::runtime) negotiated_layer: i32,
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
        let silent = args["silent"].as_bool().unwrap_or(false);
        let no_webpage = args["no_webpage"].as_bool().unwrap_or(false);
        let timed = method.starts_with("send_timed_");
        let explicit_ttl = if timed {
            let ttl = i32::try_from(if !args["seconds"].is_null() {
                required_int(args, "seconds")?
            } else if !args["ttl_seconds"].is_null() {
                required_int(args, "ttl_seconds")?
            } else {
                required_int(args, "self_destruct_seconds")?
            })?;
            ensure!((1..=604800).contains(&ttl), "Invalid timed secret-chat TTL");
            Some(ttl)
        } else {
            let raw = integer(args, "self_destruct_seconds")?
                .or(integer(args, "ttl")?)
                .unwrap_or(0);
            ensure!(
                (0..=604800).contains(&raw),
                "Invalid self_destruct_seconds TTL"
            );
            (raw > 0).then_some(i32::try_from(raw)?)
        };
        let options = if let Some(ref resolved) = source {
            Some(self.file_options(
                args,
                resolved,
                &formatted,
                reply,
                entities.clone(),
                explicit_ttl,
                silent,
                no_webpage,
            )?)
        } else {
            None
        };
        let status = self.status(id)?;
        let previous = status.ttl;
        let negotiated_layer = status.capability_layer;
        let effective_ttl = explicit_ttl.unwrap_or(previous);
        // Run all local fallible preparation (transcode, thumbnail, filename check) off async workers.
        let explicit_name = args["file_name"].as_str().map(str::to_owned);
        let prepared = if let Some((path, mut options)) = source.zip(options) {
            let file_size = std::fs::metadata(&path).ok().map(|m| m.len());
            let (upload_path, temp_file, options) = tokio::task::spawn_blocking(move || {
                let (upload_path, temp_file) =
                    media_prep::prepare_outgoing_media(&path, &mut options)?;
                Ok::<_, anyhow::Error>((upload_path, temp_file, (path, options)))
            })
            .await
            .context("Media preparation task failed")??;
            let (path, mut options) = options;
            let orig_name = resolve_media_upload_name(
                &path,
                options.kind,
                explicit_name.as_deref(),
                temp_file.is_some(),
            )?;
            let outgoing_kind =
                external::resolve_outgoing_media_kind(&path, &options).unwrap_or("document");
            if matches!(outgoing_kind, "sticker" | "video_note")
                || formatted.is_empty()
                || negotiated_layer < 45
            {
                options.entities = None;
            }
            Some((
                upload_path,
                temp_file,
                orig_name,
                options,
                outgoing_kind,
                file_size,
            ))
        } else {
            None
        };
        let (outgoing_kind, grouped_id, file_size) = match &prepared {
            Some((_, _, _, opts, kind, size)) => (Some(*kind), opts.grouped_id, *size),
            None => (None, None, None),
        };
        let dropped = if media {
            let kind_opt = outgoing_kind.and_then(|k| MediaKind::parse(k).ok());
            media_caption_dropped_formatting(
                entities.as_deref(),
                negotiated_layer,
                kind_opt,
                &formatted,
            )
        } else {
            entities
                .as_deref()
                .map(|list| entities_dropped_for_layer(list, negotiated_layer))
                .unwrap_or_default()
        };
        let sent = if let Some((upload_path, _temp_file, orig_name, options, _, _)) = prepared {
            super::super::scope_secret_progress(
                file_size,
                self.manager.send_file(
                    id,
                    FileSource::Path {
                        path: upload_path,
                        name: orig_name,
                    },
                    options,
                ),
            )
            .await
        } else {
            self.manager
                .send_message_with_options(
                    id,
                    &formatted,
                    numera_grammers_secret_chat::manager::SendMessageOptions {
                        entities: entities.clone(),
                        reply_to_random_id: reply,
                        ttl: explicit_ttl,
                        silent,
                        no_webpage,
                    },
                )
                .await
        };
        let msg = match sent {
            Ok(id) => id,
            Err(error) => {
                let detail = secret_error_detail(&error);
                return Err(anyhow::Error::new(error)
                    .context(format!("Secret-chat send did not confirm ({detail})")));
            }
        };
        let recorded_entities = if media
            && (negotiated_layer < 45 || matches!(outgoing_kind, Some("sticker" | "video_note")))
        {
            None
        } else {
            entities.as_deref()
        };
        // CRITICAL: guard against `effective_ttl` (NOT `status.ttl`) so per-message timed sends
        // never leak into local plaintext history.
        let mut result = if effective_ttl == 0 {
            self.sent_result(SentMessageRecord {
                id,
                random_id: msg,
                text: &formatted,
                media_kind: outgoing_kind,
                reply_to: reply,
                entities: recorded_entities,
                grouped_id,
                negotiated_layer,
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
                    "Some caption formatting entities were omitted for the negotiated layer or media kind"
                );
            } else {
                result["entities_warning"] =
                    json!("Some entities require a higher secret-chat layer and were omitted");
            }
        }
        result["ttl_seconds"] = json!(effective_ttl);
        result["previous_timer"] = json!(previous);
        result["timer_restored"] = json!(true);
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::secret::runtime) fn file_options(
        &self,
        args: &Value,
        resolved_path: &Path,
        text: &str,
        reply_to: Option<i64>,
        entities: Option<Vec<tl::enums::MessageEntity>>,
        ttl: Option<i32>,
        silent: bool,
        no_webpage: bool,
    ) -> Result<SendFileOptions> {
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
        let mime_type = text_field("mime_type").filter(|m| !m.trim().is_empty());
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
        if let Some(thumb) = path(args, "thumbnail_path") {
            let thumb_path = self.state.resolve_file(thumb, FileAccess::Read)?;
            let is_photo = super::super::media_prep::effective_media_kind(
                resolved_path,
                kind,
                mime_type.as_deref(),
                text,
            ) == MediaKind::Photo;
            let (bytes, width, height) =
                crate::media_prep::prepare_custom_thumbnail(&thumb_path, is_photo)?;
            metadata.thumbnail_size = Some((width, height));
            metadata.thumbnail = Some(bytes);
        }
        Ok(SendFileOptions {
            caption: text.into(),
            mime_type,
            kind,
            reply_to,
            grouped_id: integer(args, "grouped_id")?,
            metadata,
            ttl,
            entities,
            silent,
            no_webpage,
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
            negotiated_layer,
        } = *record;
        if self.manager.status(id)?.ttl == 0 {
            let mut row = row_with_kind(random_id, true, text, 0, media_kind);
            if let Some(reply_id) = reply_to {
                row["reply_to_message_id"] = json!(reply_id);
                row["reply_to_message_id_str"] = json!(reply_id.to_string());
            }
            if let Some(list) = entities.filter(|list| !list.is_empty()) {
                let converted =
                    numera_grammers_secret_chat::entities::convert(list.to_vec(), negotiated_layer);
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
        let dropped = media_caption_dropped_formatting(
            Some(&entities),
            101,
            Some(MediaKind::Photo),
            "hi world",
        );
        assert_eq!(dropped.len(), 1);
        assert!(dropped.iter().any(|e| e["type"] == "custom_emoji"));

        let dropped_vn = media_caption_dropped_formatting(
            Some(&entities),
            144,
            Some(MediaKind::VideoNote),
            "hi world",
        );
        assert_eq!(dropped_vn.len(), 2);
        assert!(
            dropped_vn
                .iter()
                .any(|e| e["type"] == "bold" && e["reason"] == "media_kind_has_no_caption")
        );
    }
}
