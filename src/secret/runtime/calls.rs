use super::{accept::snapshot, arguments::*, *};
use crate::{secret::history::message_date, time::PersistedDate};

use numera_grammers_secret_chat::{
    enums::SendMessageAction,
    media::{MediaKind, Metadata},
};
use serde_json::json;

pub(super) async fn retire_after_close(
    transport: &GrammersTransport,
    chat_id: i32,
    commit: impl std::future::Future<Output = std::result::Result<(), SecretError>>,
) -> Result<()> {
    commit.await?;
    // A local terminal commit retires the access hash even if raw discard fails.
    transport.unregister_chat(chat_id);
    Ok(())
}

pub(super) fn forget_closed(
    transport: &GrammersTransport,
    history: &SecretHistory,
    id: i32,
    state: ChatState,
) -> Result<()> {
    ensure!(
        state == ChatState::Closed,
        "Only a closed secret chat can be forgotten"
    );
    history.forget_chat(id)?;
    transport.unregister_chat(id);
    Ok(())
}

pub(super) fn on_chat_closed(
    transport: &GrammersTransport,
    history: &SecretHistory,
    event: Event,
) -> std::result::Result<(), SecretError> {
    if let Event::ChatClosed {
        chat_id,
        reason,
        history_deleted,
    } = event
    {
        tracing::warn!(chat_id, reason, history_deleted, "Secret chat closed");
        // Ingress retains non-resumable paused custody even after a terminal event.
        transport.unregister_chat(chat_id);
        let _ = history.mark_closed_tombstone(chat_id);
        let cleared = if history_deleted {
            history.clear(chat_id).map(|_| ())
        } else {
            history.clear_media(chat_id)
        };
        cleared.map_err(|_| SecretError::Storage)?;
    }
    Ok(())
}

pub(super) fn on_decrypt_failed(event: Event) -> std::result::Result<(), SecretError> {
    if let Event::DecryptFailed { chat_id, reason } = event {
        tracing::warn!(chat_id, reason, "Secret chat decryption failed");
    }
    Ok(())
}

pub(super) fn secret_error_detail(error: &SecretError) -> String {
    let inner = match error {
        SecretError::Context(ctx) => ctx.refusal(),
        other => other,
    };
    let variant = match inner {
        SecretError::Paused => "Paused",
        SecretError::ChatClosed { .. } => "ChatClosed",
        SecretError::ChatEnded { .. } => "ChatEnded",
        SecretError::ChatNotReady { .. } => "ChatNotReady",
        SecretError::ChatNotSendable { .. } => "ChatNotSendable",
        SecretError::UnknownChat { .. } => "UnknownChat",
        SecretError::Capacity => "Capacity",
        SecretError::Media => "Media",
        SecretError::MediaField { .. } => "MediaField",
        SecretError::MediaKind { .. } => "MediaKind",
        SecretError::MediaKindMismatch { .. } => "MediaKindMismatch",
        SecretError::MediaCaption { .. } => "MediaCaption",
        SecretError::SendPending { .. } => "SendPending",
        SecretError::Storage => "Storage",
        SecretError::Transport => "Transport",
        SecretError::Authorization => "Authorization",
        SecretError::IngressUnavailable => "IngressUnavailable",
        SecretError::ManagerStopping => "ManagerStopping",
        SecretError::NotRunning => "NotRunning",
        SecretError::Sequence => "Sequence",
        SecretError::ChatState => "ChatState",
        _ => "SecretError",
    };
    format!("{variant}: {error}")
}

fn select_read_messages(
    history: &SecretHistory,
    chat_id: i32,
    args: &Value,
) -> Result<(Vec<i64>, Option<String>)> {
    let input = &args["max_date_or_ids"];
    let (selected, cutoff) = if args["message_id"].is_null() && input.is_array() {
        (ids(input)?, None)
    } else {
        let rows = history.read(chat_id, usize::MAX)?;
        let received = rows
            .iter()
            .filter(|row| row["is_outgoing"] == false)
            .filter_map(|row| Some((message_id(row)?, message_date(row)?)));
        let cutoff = if !args["message_id"].is_null() {
            let wanted = required_int(args, "message_id")?;
            Some(
                received
                    .clone()
                    .find(|(id, _)| *id == wanted)
                    .context("No received message with that ID and date is retained")?
                    .1,
            )
        } else if let Some(time) = input.as_i64() {
            Some(PersistedDate::from_second(time).context("Invalid secret-chat read cutoff")?)
        } else {
            received.clone().map(|(_, date)| date).max()
        };
        (
            received
                .filter(|(_, date)| cutoff.is_some_and(|cutoff| *date <= cutoff))
                .map(|(id, _)| id)
                .collect(),
            cutoff,
        )
    };
    Ok((selected, cutoff.map(PersistedDate::format_utc)))
}

impl SecretRuntime {
    /// Dispatch a public secret-chat method using its tool parameter names.
    pub async fn call(&self, api: &dyn Telegram, method: &str, args: Value) -> Result<Value> {
        ensure!(args.is_object(), "Secret-chat arguments must be an object");
        if method == "accept_secret_chat" {
            let id = args["chat_id"]
                .as_i64()
                .and_then(crate::secret::wire_chat_id)
                .context("Invalid secret-chat ID")?;
            if args["account"]
                .as_str()
                .is_some_and(|account| account != self.label)
            {
                return Ok(json!({"status":"refused","code":"not_found"}));
            }
            return Ok(self.accept_incoming(id, None).await);
        }
        let mutations = Arc::clone(&self.mutations).lock_owned().await;
        let id = || alias_chat(&args, "chat_id", "secret_chat_id");
        let close_id = || alias_chat(&args, "secret_chat_id", "chat_id");
        let limit = || integer(&args, "limit").unwrap_or(50).clamp(1, 1000) as usize;
        match method {
            "secret_chat_status"
                if args["chat_id"].is_null() && args["secret_chat_id"].is_null() =>
            {
                self.backend_status_live()
            }
            "get_secret_backend_status" => self.backend_status_live(),
            "configure_secret_backend" => {
                let mode = args["mode"].as_str().unwrap_or("ingress");
                ensure!(
                    matches!(mode, "ingress" | "strong" | "normal"),
                    "The native backend cannot switch to bounded custody; strong ingress remains active"
                );
                ensure!(
                    args["options"].is_null()
                        || args["options"]
                            .as_object()
                            .is_some_and(|options| options.is_empty()),
                    "Changing the running strong-ingress limits is unsupported"
                );
                for key in [
                    "records",
                    "bytes",
                    "age_seconds",
                    "chats",
                    "frame_bytes",
                    "operation_seconds",
                    "tasks",
                ] {
                    ensure!(
                        args[key].is_null(),
                        "Changing the running strong-ingress limit {key} is unsupported"
                    );
                }
                let updated = lifecycle::apply_transfer_config_args(&self.manager, &args)?;
                let mut status = self.backend_status_live()?;
                if updated {
                    status["transfer_config_updated"] = json!(true);
                }
                if mode == "normal" {
                    status["unchanged"] = json!(true);
                    status["note"] = json!("The native backend keeps durable ingress enabled");
                }
                Ok(status)
            }
            "secret_chat_status" => self.chat_status_json(id()?).await,
            "rekey_secret_chat" => self.rekey_chat(id()?).await,
            "list_secret_chats" => {
                self.list_chats_json(args["include_closed"].as_bool().unwrap_or(false))
            }
            "create_secret_chat" => {
                let peer = api.resolve_peer(&args["user_id"]).await?;
                ensure!(
                    peer["_"].as_str() == Some("inputPeerUser"),
                    "Secret chat requires another Telegram user"
                );
                let user = tl::types::InputUser {
                    user_id: required_int(&peer, "user_id")?,
                    access_hash: required_int(&peer, "access_hash")?,
                };
                Ok(snapshot(self.manager.create(user.into()).await?))
            }
            "set_secret_chat_timer" => {
                let id = id()?;
                let seconds = i32::try_from(required_int(&args, "seconds")?)?;
                self.manager.set_ttl(id, seconds).await?;
                Ok(json!({"chat_id":id,"seconds":seconds}))
            }
            "close_secret_chat"
            | "delete_secret_chat"
            | "delete_secret_chat_both_sides"
            | "forget_secret_chat" => self.close_or_forget_chat(method, close_id()?).await,
            "send_secret_message"
            | "send_secret_media"
            | "send_timed_secret_message"
            | "send_timed_secret_media" => {
                let chat = id()?;
                if method.starts_with("send_timed_") {
                    let runtime = self.clone();
                    let method = method.to_owned();
                    return tokio::spawn(async move {
                        let _mutations = mutations;
                        runtime.send(chat, &method, &args).await
                    })
                    .await
                    .context("Timed secret-chat send worker did not finish")?;
                }
                self.send(chat, method, &args).await
            }
            "read_secret_messages" => {
                let id = id()?;
                if !self.history.is_forgotten(id)? {
                    self.manager.status(id)?;
                }
                let lim = limit();
                let mut out = json!({"chat_id":id,"messages":self.history.read(id, lim)?});
                let notices = self.history.list_timed_media_notices(id, lim)?;
                out["timed_media_count"] = json!(notices.len());
                if args["include_timed_notices"].as_bool().unwrap_or(false) {
                    out["timed_media_notices"] = json!(notices);
                }
                Ok(out)
            }
            "search_secret_messages" => {
                let id = if args["chat_id"].is_null() {
                    None
                } else {
                    Some(id()?)
                };
                Ok(json!({"messages":self.history.search(id, string(&args,"query")?,limit())?}))
            }
            "send_secret_external_document" => self.send_external_document(id()?, &args).await,
            "send_secret_location" => self.send_location(id()?, &args).await,
            "send_secret_venue" => self.send_venue(id()?, &args).await,
            "send_secret_contact" => self.send_contact(id()?, &args).await,
            "send_secret_batch" => self.send_batch(id()?, &args).await,
            "receive_secret_media" if !args["max_bytes"].is_null() => {
                self.receive_media_inline(id()?, &args).await
            }
            "save_secret_media" if args["message_ids"].is_array() => {
                self.save_media_concurrent(id()?, &args).await
            }
            "save_secret_media" | "receive_secret_media" => {
                self.save_media_to_disk(id()?, method, &args).await
            }
            "forward_secret_media" => self.forward_media(&args).await,
            "copy_into_secret_chat" => {
                let target = alias_chat(&args, "to_chat_id", "to_secret_chat_id")?;
                let peer = api.resolve_peer(&args["from_chat_id"]).await?;
                let source_id = i32::try_from(required_int(&args, "message_id")?)?;
                let input = json!({"_":"inputMessageID","id":source_id});
                let result = if peer["_"].as_str() == Some("inputPeerChannel") {
                    let channel = json!({"_":"inputChannel","channel_id":peer["channel_id"],"access_hash":peer["access_hash"]});
                    api.invoke(
                        "channels.getMessages",
                        json!({"channel":channel,"id":[input]}),
                    )
                    .await?
                } else {
                    api.invoke("messages.getMessages", json!({"id":[input]}))
                        .await?
                };
                let expected = crate::server::access::marked_peer(&peer)
                    .context("Source chat cannot be verified")?;
                let source = result["messages"]
                    .as_array()
                    .and_then(|rows| {
                        rows.iter().find(|message| {
                            integer(message, "id") == Some(i64::from(source_id))
                                && crate::server::access::marked_peer(&message["peer_id"])
                                    .as_deref()
                                    == Some(&expected)
                        })
                    })
                    .context("Source message is unavailable in the requested chat")?;
                ensure!(
                    source["noforwards"] != true,
                    "The source message cannot be copied"
                );
                ensure!(
                    source["media"].is_null()
                        || source["media"]["_"].as_str() == Some("messageMediaEmpty"),
                    "Copying cloud media into a secret chat is not supported by the pinned backend"
                );
                let text = string(source, "message")?;
                let sent = self
                    .manager
                    .send_message(target, text, Some(Vec::new()), None)
                    .await?;
                Ok(self.sent_result(target, sent, text, None, None, None, None))
            }
            "delete_secret_message" => {
                let id = id()?;
                let ids = if args["message_id"].is_null() {
                    ids(&args["message_ids"])?
                } else {
                    vec![required_int(&args, "message_id")?]
                };
                ensure!(
                    !ids.is_empty(),
                    "Select at least one secret message to delete"
                );
                self.manager.delete_messages(id, ids.clone()).await?;
                Ok(
                    json!({"chat_id":id,"messages_removed":self.history.delete_saved(id,Some(&ids))?}),
                )
            }
            "clear_secret_history" => {
                let id = id()?;
                ensure!(
                    chat_id(&args, "confirm_chat_id")? == id,
                    "Secret chat confirmation does not match"
                );
                self.manager.flush_history(id).await?;
                Ok(
                    json!({"chat_id":lifted(id),"secret_chat_id":id,"messages_removed":self.history.clear(id)?}),
                )
            }
            "delete_saved_secret_messages" => {
                let id = id()?;
                let selected = if args["message_ids"].is_null() {
                    None
                } else {
                    Some(ids(&args["message_ids"])?)
                };
                let (deleted, failed) =
                    self.history
                        .delete_saved_files(&self.state, id, selected.as_deref())?;
                Ok(
                    json!({"chat_id":lifted(id),"secret_chat_id":id,"deleted":deleted,"failed":failed}),
                )
            }
            "mark_secret_read" => {
                let id = id()?;
                let (ids, cutoff) = select_read_messages(&self.history, id, &args)?;
                let marked = ids.len();
                if marked > 0 {
                    self.manager.mark_read(id, ids).await?;
                }
                Ok(json!({"chat_id":id,"marked":marked,"read_up_to_date":cutoff}))
            }
            "send_secret_screenshot_notification" => {
                let id = id()?;
                let random_ids = if args["message_ids"].is_null() {
                    Vec::new()
                } else {
                    ids(&args["message_ids"])?
                };
                let count = random_ids.len();
                self.manager.screenshot(id, random_ids).await?;
                Ok(json!({"chat_id":lifted(id),"secret_chat_id":id,"notified_count":count}))
            }
            "send_secret_typing" => {
                let id = id()?;
                use numera_grammers_secret_chat::types::*;
                let name = args["action"].as_str().unwrap_or("typing");
                let action: SendMessageAction = match name {
                    "typing" => SendMessageTypingAction {}.into(),
                    "recording_voice" => SendMessageRecordAudioAction {}.into(),
                    "recording_video" => SendMessageRecordVideoAction {}.into(),
                    "uploading_photo" => SendMessageUploadPhotoAction {}.into(),
                    "uploading_video" => SendMessageUploadVideoAction {}.into(),
                    "uploading_document" => SendMessageUploadDocumentAction {}.into(),
                    "cancel" => SendMessageCancelAction {}.into(),
                    _ => bail!("Unsupported secret-chat typing action"),
                };
                self.manager.set_typing(id, Some(action)).await?;
                Ok(json!({"chat_id":lifted(id),"secret_chat_id":id,"shown":name}))
            }
            "start_secret_auto_save" => Ok(
                json!({"enabled":true,"folder":self.history.set_auto_save_folder(&self.state,Some(Path::new(string(&args,"folder")?)))?}),
            ),
            "stop_secret_auto_save" => {
                self.history.set_auto_save_folder(&self.state, None)?;
                Ok(json!({"enabled":false}))
            }
            "export_secret_chat" => self.start_export(id()?, &args),
            "pause_secret_chat" | "get_secret_pause_status" | "resume_secret_chat" => {
                let id = id()?;
                match method {
                    "pause_secret_chat" => self.manager.pause_chat(id)?,
                    "resume_secret_chat" => self.manager.resume_chat(id).await?,
                    _ => {}
                }
                let pause = self.manager.pause_status(id)?;
                let suspended = self.manager.is_suspended(id)?;
                Ok(
                    json!({"chat_id":id,"paused":pause.paused,"suspended":suspended,"resumable":pause.resumable,"reason":pause.reason.map(|reason|format!("{reason:?}")),"records":pause.records,"bytes":pause.bytes}),
                )
            }
            "retry_pending_secret_messages" => {
                let id = id()?;
                self.manager.retry_pending(id).await?;
                Ok(json!({"chat_id":id,"retried":true}))
            }
            "set_secret_accepting_requests" => {
                let enabled = args["enabled"]
                    .as_bool()
                    .context("enabled must be a boolean")?;
                self.manager.set_accepting_requests(enabled)?;
                Ok(json!({"account":self.label,"accepting_requests":enabled}))
            }
            "check_secret_custody" => Ok(
                json!({"paused_chats":self.manager.check_custody()?,"mode":"ingress","custody_upgrade":self.upgrade.json()}),
            ),
            "list_secret_deliveries" => {
                let id = id()?;
                let offset = integer(&args, "offset").unwrap_or_default().clamp(0, 4096) as usize;
                let mut pending = self.manager.pending_deliveries(id)?;
                pending.sort_by_key(|d| d.seq_no);
                let rows: Vec<_> = pending.into_iter().skip(offset).take(limit()).map(|delivery| {
                    let message = delivery_snapshot(&delivery)?.map(|(row, _)| row);
                    Ok::<_, anyhow::Error>(json!({"chat_id":lifted(id),"secret_chat_id":id,"seq_no":delivery.seq_no,"message":message}))
                }).collect::<Result<_>>()?;
                Ok(json!({"chat_id":id,"deliveries":rows}))
            }
            "acknowledge_secret_delivery" => {
                let id = id()?;
                let seq = i32::try_from(required_int(&args, "seq_no")?)?;
                self.status(id)?;
                if let Some(delivery) = self
                    .manager
                    .pending_deliveries(id)?
                    .into_iter()
                    .find(|delivery| delivery.seq_no == seq)
                {
                    let (row, stored) = delivery_snapshot(&delivery)?
                        .context("No message snapshot for this secret-chat delivery")?;
                    self.history
                        .commit_delivery_stored(id, seq, row, stored.as_ref())?;
                    self.manager.acknowledge_delivery(id, seq)?;
                } else {
                    ensure!(
                        self.history.delivery_committed(id, seq)?,
                        "Unknown secret-chat delivery sequence"
                    );
                }
                Ok(json!({"chat_id":id,"seq_no":seq,"acknowledged":true}))
            }
            _ => bail!("Unknown secret-chat method"),
        }
    }

    pub(super) async fn send(&self, id: i32, method: &str, args: &Value) -> Result<Value> {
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
        let reply = integer(args, "reply_to_message_id");
        let (formatted, entities) = if media {
            (text.to_owned(), None)
        } else {
            format_message(text, args["parse_mode"].as_str(), args.get("entities"))?
        };
        let options = if media {
            Some(self.file_options(args, text, reply)?)
        } else {
            None
        };
        let status = self.status(id)?;
        let previous = status.ttl;
        let negotiated_layer = status.capability_layer;
        let dropped = entities
            .as_deref()
            .map(|list| entities_dropped_for_layer(list, negotiated_layer))
            .unwrap_or_default();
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
        let (outgoing_kind, grouped_id) = match (source.as_deref(), options.as_ref()) {
            (Some(path), Some(opts)) => (
                Some(external::resolve_outgoing_media_kind(path, opts).unwrap_or("document")),
                opts.grouped_id,
            ),
            _ => (None, None),
        };
        let sent = if let Some((path, mut options)) = source.zip(options) {
            let (upload_path, _temp_file) =
                media_prep::prepare_outgoing_media(&path, &mut options)?;
            let orig_name = if _temp_file.is_some() {
                let ext = if options.kind == Some(MediaKind::VideoNote) {
                    "mp4"
                } else {
                    "ogg"
                };
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| format!("{s}.{ext}"))
            } else {
                None
            };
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
        let mut result = if observed_ttl == 0 {
            self.sent_result(
                id,
                msg,
                &formatted,
                outgoing_kind,
                reply,
                entities.as_deref(),
                grouped_id,
            )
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
            result["entities_warning"] =
                json!("Some entities require a higher secret-chat layer and were omitted");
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

    pub(super) fn file_options(
        &self,
        args: &Value,
        text: &str,
        reply_to: Option<i64>,
    ) -> Result<SendFileOptions> {
        ensure!(
            integer(args, "self_destruct_seconds").unwrap_or(0) == 0,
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
            integer(args, name)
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
            metadata.waveform = Some(super::super::history::meta::pack_waveform_samples(&raw));
        }
        if let Some(path) = path(args, "thumbnail_path") {
            let path = self.state.resolve_file(path, FileAccess::Read)?;
            let (bytes, width, height) =
                crate::media_prep::prepare_custom_thumbnail(&path, kind == Some(MediaKind::Photo))?;
            metadata.thumbnail_size = Some((width, height));
            metadata.thumbnail = Some(bytes);
        }
        Ok(SendFileOptions {
            caption: text.into(),
            kind,
            reply_to,
            grouped_id: integer(args, "grouped_id"),
            metadata,
            ..Default::default()
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn sent_result(
        &self,
        id: i32,
        random_id: i64,
        text: &str,
        media_kind: Option<&str>,
        reply_to: Option<i64>,
        entities: Option<&[tl::enums::MessageEntity]>,
        grouped_id: Option<i64>,
    ) -> Value {
        let mut result =
            json!({"chat_id":id,"message_id":random_id,"message_id_str":random_id.to_string()});
        if let Some(kind) = media_kind {
            result["type"] = json!(kind);
        }
        if let Some(reply_id) = reply_to {
            result["reply_to_message_id"] = json!(reply_id);
            result["reply_to_message_id_str"] = json!(reply_id.to_string());
        }
        if self
            .record_sent(
                id, random_id, text, media_kind, reply_to, entities, grouped_id,
            )
            .is_err()
        {
            result["history_warning"] =
                json!("Telegram confirmed the send, but local history could not be saved");
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn record_sent(
        &self,
        id: i32,
        random_id: i64,
        text: &str,
        media_kind: Option<&str>,
        reply_to: Option<i64>,
        entities: Option<&[tl::enums::MessageEntity]>,
        grouped_id: Option<i64>,
    ) -> Result<()> {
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
                    row["entities"] = json!(super::super::history::format::serialize_entities(
                        &converted
                    ));
                }
            }
            if let Ok(seq) = self.history.next_outgoing_seq(id) {
                row["seq_no"] = json!(seq);
            }
            super::super::history::apply_delivery_meta(&mut row, None, grouped_id);
            self.history.append(id, row.clone(), None)?;
            self.history.archive_row(&self.state, id, &row)?;
        }
        Ok(())
    }

    fn backend_status_live(&self) -> Result<Value> {
        let mut status = Self::backend_status(&self.label, &self.history, self.upgrade)?;
        status["transfer_config"] = lifecycle::transfer_config_json(self.manager.transfer_config());
        Ok(status)
    }

    fn backend_status(
        label: &str,
        history: &SecretHistory,
        upgrade: crate::secret::CustodyUpgrade,
    ) -> Result<Value> {
        Ok(
            json!({"account":label,"mode":"ingress","ready":true,"durable_ingress":true,"auto_save_folder":history.auto_save_folder()?,"custody_upgrade":upgrade.json()}),
        )
    }
}

#[cfg(test)]
mod upgrade_tests;
