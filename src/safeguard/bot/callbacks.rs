use super::*;

impl ApprovalBot {
    pub(super) fn render_view(&self, view: View, lang: Language) -> Value {
        language::format_menu(view.render(
            &self.state,
            &self.config.token,
            &self.observed_accounts(),
            lang,
        ))
    }

    pub(super) fn bypass_callback(
        &self,
        key: &str,
        owner: i64,
        lang: Language,
    ) -> (String, Option<CallbackMenu>) {
        use crate::safeguard::bypass::BypassPreset;
        let Some((_, preset)) = BypassPreset::MENU
            .iter()
            .find(|(selector, _)| *selector == key)
        else {
            return (
                lang.pick(
                    "This menu is outdated. Send /bypass again.",
                    "این منو قدیمی است. دوباره /bypass را بفرستید.",
                )
                .to_owned(),
                None,
            );
        };
        match crate::safeguard::bot_bypass::apply(&self.state, *preset, owner) {
            Ok(true) => {
                // The state is saved either way; a failed edit only leaves an older view.
                let notice = if *preset == BypassPreset::Off {
                    lang.pick("🔒 Bypass is off", "🔒 تأیید خودکار خاموش است")
                        .to_owned()
                } else {
                    lang.pick("🔓 Bypass is on", "🔓 تأیید خودکار روشن است")
                        .to_owned()
                };
                (notice, Some(CallbackMenu::Edit(View::Bypass)))
            }
            Ok(false) => (
                lang.pick("✏️ Send a custom duration", "✏️ مدت دلخواهتان را بفرستید")
                    .to_owned(),
                Some(CallbackMenu::Send(View::Instructions)),
            ),
            Err(error) => (error.bypass_error(lang).to_owned(), None),
        }
    }

    /// Replace a menu in place with the same chat and message identity.
    pub(super) async fn edit_menu(
        &self,
        owner: i64,
        message_id: i64,
        mut body: Value,
    ) -> Result<()> {
        body["chat_id"] = json!(owner);
        body["message_id"] = json!(message_id);
        self.api("editMessageText", body).await.map(|_| ())
    }

    pub(super) async fn edit_view(&self, owner: i64, message: i64, view: View) -> bool {
        let lang = self.languages.get(owner);
        if self
            .edit_menu(owner, message, self.render_view(view, lang))
            .await
            .is_ok()
        {
            self.languages.record(owner, message, view, lang);
            true
        } else {
            false
        }
    }

    pub(super) async fn send_menu(&self, owner: i64, view: View) {
        let lang = self.languages.get(owner);
        let mut body = self.render_view(view, lang);
        body["chat_id"] = json!(owner);
        if let Ok(result) = self.api("sendMessage", body.clone()).await
            && let Some(id) = result["message_id"].as_i64().filter(|id| *id > 0)
        {
            self.languages.record(owner, id, view, lang);
            if !matches!(view, View::Language)
                && let Ok(mut menus) = self.menus.lock()
            {
                menus.record(owner, id, &body);
            }
        }
    }

    pub(super) async fn decide(
        &self,
        code: &str,
        action: &str,
        owner: i64,
        message_id: i64,
    ) -> Result<bool> {
        let (fingerprint, always) = {
            let pending = self
                .pending
                .lock()
                .map_err(|_| anyhow::anyhow!("Approval bot request lock is unavailable"))?;
            let Some(request) = pending.get(code).filter(|request| {
                request.reply.is_some()
                    && request.deadline > Instant::now()
                    && request.messages.get(&owner) == Some(&message_id)
            }) else {
                return Ok(false);
            };
            (request.fingerprint.clone(), request.always)
        };
        let state = Arc::clone(&self.state);
        let action_owned = action.to_owned();
        let fp = fingerprint.clone();
        let outcome = tokio::task::spawn_blocking(move || -> Result<Option<Outcome>> {
            match action_owned.as_str() {
                "once" => {
                    crate::safeguard::terminal::accept_bot(&state, &fp, false)?;
                    Ok(Some(Outcome::Approved))
                }
                "always" if always => {
                    crate::safeguard::terminal::accept_bot(&state, &fp, true)?;
                    Ok(Some(Outcome::Approved))
                }
                "deny" => {
                    state.update_json("approval-pending.json", json!({}), |rows| {
                        rows.as_object_mut()
                            .context("Approval request record is invalid")?
                            .remove(&fp);
                        Ok(())
                    })?;
                    Ok(Some(Outcome::Denied))
                }
                _ => Ok(None),
            }
        })
        .await
        .context("Approval decision worker stopped unexpectedly")??;
        let Some(outcome) = outcome else {
            return Ok(false);
        };
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| anyhow::anyhow!("Approval bot request lock is unavailable"))?;
        if let Some(request) = pending
            .get_mut(code)
            .filter(|r| r.fingerprint == fingerprint)
            && let Some(reply) = request.reply.take()
        {
            let _ = reply.send(outcome);
        }
        Ok(true)
    }

    pub(super) fn remove_pending(&self, fingerprint: &str) -> Result<()> {
        self.state
            .update_json("approval-pending.json", json!({}), |rows| {
                rows.as_object_mut()
                    .context("Approval request record is invalid")?
                    .remove(fingerprint);
                Ok(())
            })
    }

    pub(crate) fn begin(
        self: &Arc<Self>,
        fingerprint: &str,
        tool: &str,
        args: &Value,
    ) -> Result<Option<Request>> {
        ensure!(
            request_fingerprint(tool, args)? == fingerprint,
            "Approval request identity changed"
        );
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| anyhow::anyhow!("Approval bot request lock is unavailable"))?;
        if pending
            .values()
            .any(|request| request.fingerprint == fingerprint)
        {
            return Ok(None);
        }
        let code = loop {
            let code = format!("{:016x}", rand::random::<u64>());
            if !pending.contains_key(&code) {
                break code;
            }
        };
        let (reply, outcome) = oneshot::channel();
        let deadline = Instant::now() + self.config.timeout;
        pending.insert(
            code.clone(),
            Pending {
                fingerprint: fingerprint.to_owned(),
                deadline,
                always: chat_target(args).is_some(),
                reply: Some(reply),
                messages: HashMap::new(),
                view: None,
                #[cfg(test)]
                acknowledged_messages: HashMap::new(),
            },
        );
        Ok(Some(Request {
            bot: Arc::clone(self),
            code,
            deadline,
            outcome,
        }))
    }
}

pub(super) fn prompt_buttons(code: &str, always: bool, lang: Language) -> Vec<Value> {
    let mut buttons = vec![
        json!({"text":bidi(lang.pick("✅ Approve once", "✅ تأیید برای یک بار")),"callback_data":format!("ap:{code}:once")}),
    ];
    if always {
        buttons
            .push(json!({"text":bidi(lang.pick("♾️ Always approve", "♾️ تأیید همیشگی")),"callback_data":format!("ap:{code}:always")}));
    }
    buttons.push(json!({"text":bidi(lang.pick("❌ Deny", "❌ رد درخواست")),"callback_data":format!("ap:{code}:deny")}));
    buttons
}
