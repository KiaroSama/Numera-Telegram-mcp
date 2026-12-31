use super::*;

impl AccessPolicy {
    pub(super) async fn scoped_secret(
        &self,
        name: &str,
        args: &Value,
        api: &dyn Telegram,
    ) -> Result<Self> {
        let fields = secret_chat_fields(name);
        if self.has_allowlist && fields.is_empty() && name != "create_secret_chat" {
            bail!(
                "This account-wide secret-chat operation is unavailable while a chat allowlist is active"
            );
        }
        let mut scoped = self.clone();
        if !self.allowed_folders.is_empty() {
            for peer_id in folders::resolve_folder_peers(api, &self.allowed_folders).await? {
                scoped.bind(Some(peer_id), &None);
            }
            scoped.has_allowlist = true;
        }
        if !self.blocked.is_empty() {
            for entry in &self.blocked {
                if entry.parse::<i64>().is_ok() {
                    continue;
                }
                let peer = api
                    .resolve_peer(&json!(format!("@{entry}")))
                    .await
                    .context("Could not resolve a TELEGRAM_BLOCKED_CHAT_IDS username; refusing fail-open")?;
                if let Some(id) = marked_peer(&peer).or_else(|| api.pinned_identity(&peer)) {
                    scoped.blocked.insert(id);
                }
            }
        }
        scoped.secret_chats.clear();
        for &field in fields {
            let raw = args.get(field).filter(|v| !v.is_null());
            let Some(raw) = raw else {
                let is_optional = (name == "send_secret_external_document"
                    && field == "from_chat_id")
                    || (matches!(name, "search_secret_messages" | "secret_chat_status")
                        && field == "chat_id");
                if is_optional && !scoped.has_allowlist {
                    continue;
                }
                bail!("A valid {field} is required while a chat allowlist is active");
            };
            let id = wire_secret_chat_id(raw).with_context(|| {
                format!("A valid {field} is required while a chat allowlist is active")
            })?;
            let lifted = (-2_000_000_000_000i64).saturating_add(i64::from(id));
            ensure!(
                !scoped.blocked.contains(&id.to_string())
                    && !scoped.blocked.contains(&lifted.to_string()),
                "Secret chat is blocked by TELEGRAM_BLOCKED_CHAT_IDS"
            );
            ensure!(
                !scoped.has_allowlist || self.secret_chats.contains(&id),
                "Secret chat is outside TELEGRAM_ALLOWED_CHAT_IDS"
            );
            scoped.secret_chats.insert(id);
        }
        if let Some(field) = secret_cloud_field(name)
            && (name != "export_secret_chat" || !args[field].is_null())
        {
            let value = &peer_selector(crate::args::required(args, field)?)?;
            let resolved = api.resolve_peer(value).await?;
            if matches!(name, "create_secret_chat" | "export_secret_chat") {
                ensure!(
                    resolved["_"] == "inputPeerUser",
                    "{field} must resolve to a Telegram user"
                );
            }
            let literal = value.as_str().map(key).unwrap_or_else(|| value.to_string());
            let marked = marked_peer(&resolved).or_else(|| api.pinned_identity(&resolved));
            ensure!(
                !self.has_allowlist
                    || scoped
                        .resolved_scope(value, &literal, marked.as_deref(), api)
                        .await
                        .is_some_and(|scope| scope.is_none()),
                "Cloud peer is outside the permitted whole-chat scope in TELEGRAM_ALLOWED_CHAT_IDS"
            );
        }
        Ok(scoped)
    }
    pub(super) async fn resolved_scope(
        &self,
        selector: &Value,
        literal: &str,
        marked: Option<&str>,
        api: &dyn Telegram,
    ) -> Option<Option<BTreeSet<i64>>> {
        let marked = marked?;
        if folders::matches_blocked(&self.blocked, marked)
            || folders::matches_blocked(&self.blocked, literal)
        {
            return None;
        }
        if !self.has_allowlist {
            return Some(None);
        }
        if let Ok(requested) = literal.parse::<i64>() {
            // Some callers supply a bare group ID. Only the resolved marked ID
            // can grant access, and it must refer to the same numeric peer.
            let id = marked.parse::<i64>().ok()?;
            let bare_match = requested > 0
                && (id == -requested
                    || id.checked_add(1_000_000_000_000) == Some(-requested)
                    || marked
                        .strip_prefix("-100")
                        .and_then(|s| s.parse::<i64>().ok())
                        == Some(requested));
            if requested != id && !bare_match {
                return None;
            }
            return self.chats.get(marked).cloned();
        }
        let peer_scope = self.chats.get(marked).cloned();
        if peer_scope == Some(None) {
            return peer_scope;
        }
        if let Some(text) = selector.as_str() {
            let explicit_username = text.trim().starts_with('@');
            let self_selector = matches!(literal, "me" | "self" | "saved" | "saved messages");
            if explicit_username || self_selector {
                return self.scope_for(literal, Some(marked));
            }
            // A bare title or local alias is not proof of ownership of the same username.
            if self.chats.contains_key(literal)
                && let Ok(peer) = api.resolve_peer(&json!(format!("@{literal}"))).await
                && marked_peer(&peer).as_deref() == Some(marked)
            {
                return self.scope_for(literal, Some(marked));
            }
        }
        peer_scope
    }

    fn scope_for(&self, literal: &str, marked: Option<&str>) -> Option<Option<BTreeSet<i64>>> {
        match (
            self.chats.get(literal),
            marked.and_then(|id| self.chats.get(id)),
        ) {
            (None, None) => None,
            (Some(None), _) | (_, Some(None)) => Some(None),
            (Some(Some(left)), Some(Some(right))) => {
                Some(Some(left.union(right).copied().collect()))
            }
            (Some(scope), None) | (None, Some(scope)) => Some(scope.clone()),
        }
    }
    pub(super) fn bind(&mut self, id: Option<String>, scope: &Option<BTreeSet<i64>>) {
        let Some(id) = id else {
            return;
        };
        match self.chats.entry(id) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(scope.clone());
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                match (entry.get_mut(), scope) {
                    (current, None) => *current = None,
                    (Some(current), Some(extra)) => current.extend(extra),
                    (None, Some(_)) => {}
                }
            }
        }
    }
}
