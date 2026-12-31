//! Native Telegram transport and mockable domain boundary.
mod login;
use login::log_transport_error;
#[cfg(test)]
use login::retry_auth;
pub use login::{
    login, login_bot_transaction, login_transaction, login_transaction_with_options, parse_text,
};
mod config;
mod files;
pub(crate) mod floodgate;
mod health;
mod peers;
mod secret_isolation;
mod startup;
mod updates;
use crate::{session::PersistentSession, state::State, tl::Schema};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
pub use config::{
    ClientIdentity, PooledSession, account_labels, accounts_snapshot,
    generation as account_generation, health, live_accounts_snapshot, pooled_sessions,
    public_configuration_json, session_auth_key_identity,
};
use grammers_client::{Client, SignInError};
use grammers_mtsender::{ConnectionParams, InvocationError, NoRetries, SenderPoolFatHandle};
use grammers_session::Session;
use grammers_tl_types::{self as tl, Serializable};
pub(crate) use health::{classify_invocation_error, classify_open_error, probe_session_health};
use serde_json::{Value, json};
use std::{
    io::{IsTerminal, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI32, Ordering},
    },
    time::Duration,
};

#[async_trait]
pub trait Telegram: Send + Sync {
    async fn invoke(&self, method: &str, params: Value) -> Result<Value>;
    async fn resolve_peer(&self, input: &Value) -> Result<Value>;
    /// Use the existing invoke seam so account and recipient wrappers retain their policy.
    async fn secret_call(&self, method: &str, params: Value) -> Result<Value> {
        self.invoke(&format!("local.secret.{method}"), params).await
    }
    /// Stable identity previously proved for an exact private peer reference.
    /// Implementations must never derive this authority from caller metadata.
    fn pinned_identity(&self, _peer: &Value) -> Option<String> {
        None
    }
    async fn upload(&self, _path: &Path) -> Result<Value> {
        bail!("Upload is unavailable for this backend")
    }
    async fn download(
        &self,
        _location: Value,
        _destination: &Path,
        _max_bytes: u64,
    ) -> Result<Value> {
        bail!("Download is unavailable for this backend")
    }
    async fn download_memory(&self, location: Value, max_bytes: u64) -> Result<Vec<u8>> {
        if max_bytes == 0 || max_bytes > 512 * 1024 * 1024 {
            bail!("In-memory download byte budget must be within 1 byte and 512 MiB");
        }
        let temporary = tempfile::tempdir()?;
        let path = temporary.path().join("media.bin");
        self.download(location, &path, max_bytes).await?;
        let file = std::fs::File::open(path)?;
        if file.metadata()?.len() > max_bytes {
            bail!("Media exceeded its in-memory byte budget");
        }
        use std::io::Read;
        let mut data = Vec::new();
        file.take(max_bytes + 1).read_to_end(&mut data)?;
        if data.len() as u64 > max_bytes {
            bail!("Media exceeded its in-memory byte budget");
        }
        Ok(data)
    }
    /// Only a backend tied to an acting account can deliver owner prompts in Saved Messages.
    fn supports_saved_messages_approval(&self) -> bool {
        false
    }
    fn clone_handle(&self) -> Option<Arc<dyn Telegram>> {
        None
    }
    /// Explicitly retain an admitted mutation's serialization while its owned
    /// cleanup continues after cancellation. Ordinary background clones do not.
    fn operation_guard(&self) -> Option<Arc<dyn Send + Sync>> {
        None
    }
    fn cache_key(&self) -> Option<String> {
        None
    }
    /// Account+authorization scope that stays stable across transient
    /// transport reconnects while still changing across accounts or
    /// authorization revisions.
    fn token_scope(&self) -> Option<String> {
        self.cache_key()
    }
    fn alias_matches(&self, _query: &str) -> Result<Value> {
        Ok(json!([]))
    }
    /// True once the transport can no longer serve requests and must be replaced.
    fn is_closed(&self) -> bool {
        false
    }
    /// Stop every worker that holds the account so its session lease can be released.
    async fn close_connection(&self) -> Result<()> {
        Ok(())
    }
}

/// Focused RPC sub-interface automatically implemented for every [`Telegram`] backend.
#[async_trait]
pub trait TelegramRpc: Send + Sync {
    async fn invoke(&self, method: &str, params: Value) -> Result<Value>;
    async fn resolve_peer(&self, input: &Value) -> Result<Value>;
    async fn secret_call(&self, method: &str, params: Value) -> Result<Value>;
}

/// Focused file-transfer sub-interface automatically implemented for every [`Telegram`] backend.
#[async_trait]
pub trait TelegramTransfer: Send + Sync {
    async fn upload(&self, path: &Path) -> Result<Value>;
    async fn download(&self, location: Value, destination: &Path, max_bytes: u64) -> Result<Value>;
    async fn download_memory(&self, location: Value, max_bytes: u64) -> Result<Vec<u8>>;
}

/// Focused identity/policy metadata sub-interface automatically implemented for every [`Telegram`] backend.
pub trait TelegramIdentity: Send + Sync {
    fn pinned_identity(&self, peer: &Value) -> Option<String>;
    fn supports_saved_messages_approval(&self) -> bool;
    fn alias_matches(&self, query: &str) -> Result<Value>;
    fn cache_key(&self) -> Option<String>;
    fn token_scope(&self) -> Option<String>;
}

/// Focused lifecycle sub-interface automatically implemented for every [`Telegram`] backend.
#[async_trait]
pub trait TelegramLifecycle: Send + Sync {
    fn clone_handle(&self) -> Option<Arc<dyn Telegram>>;
    fn operation_guard(&self) -> Option<Arc<dyn Send + Sync>>;
    fn is_closed(&self) -> bool;
    async fn close_connection(&self) -> Result<()>;
}

#[async_trait]
impl<T: Telegram + ?Sized> TelegramRpc for T {
    async fn invoke(&self, method: &str, params: Value) -> Result<Value> {
        Telegram::invoke(self, method, params).await
    }
    async fn resolve_peer(&self, input: &Value) -> Result<Value> {
        Telegram::resolve_peer(self, input).await
    }
    async fn secret_call(&self, method: &str, params: Value) -> Result<Value> {
        Telegram::secret_call(self, method, params).await
    }
}

#[async_trait]
impl<T: Telegram + ?Sized> TelegramTransfer for T {
    async fn upload(&self, path: &Path) -> Result<Value> {
        Telegram::upload(self, path).await
    }
    async fn download(&self, location: Value, destination: &Path, max_bytes: u64) -> Result<Value> {
        Telegram::download(self, location, destination, max_bytes).await
    }
    async fn download_memory(&self, location: Value, max_bytes: u64) -> Result<Vec<u8>> {
        Telegram::download_memory(self, location, max_bytes).await
    }
}

impl<T: Telegram + ?Sized> TelegramIdentity for T {
    fn pinned_identity(&self, peer: &Value) -> Option<String> {
        Telegram::pinned_identity(self, peer)
    }
    fn supports_saved_messages_approval(&self) -> bool {
        Telegram::supports_saved_messages_approval(self)
    }
    fn alias_matches(&self, query: &str) -> Result<Value> {
        Telegram::alias_matches(self, query)
    }
    fn cache_key(&self) -> Option<String> {
        Telegram::cache_key(self)
    }
    fn token_scope(&self) -> Option<String> {
        Telegram::token_scope(self)
    }
}

#[async_trait]
impl<T: Telegram + ?Sized> TelegramLifecycle for T {
    fn clone_handle(&self) -> Option<Arc<dyn Telegram>> {
        Telegram::clone_handle(self)
    }
    fn operation_guard(&self) -> Option<Arc<dyn Send + Sync>> {
        Telegram::operation_guard(self)
    }
    fn is_closed(&self) -> bool {
        Telegram::is_closed(self)
    }
    async fn close_connection(&self) -> Result<()> {
        Telegram::close_connection(self).await
    }
}
struct RawRequest(Vec<u8>);
struct RawResponse(Vec<u8>);
impl tl::Serializable for RawRequest {
    fn serialize(&self, sink: &mut impl FnMut(&[u8])) {
        sink(&self.0)
    }
}
impl tl::RemoteCall for RawRequest {
    type Return = RawResponse;
}
impl tl::Deserializable for RawResponse {
    fn deserialize(cursor: &mut tl::Cursor<'_>) -> tl::deserialize::Result<Self> {
        let mut bytes = Vec::new();
        cursor.read_to_end(&mut bytes)?;
        Ok(Self(bytes))
    }
}
struct Inner {
    client: Client,
    floodgate: floodgate::Floodgate,
    usernames: peers::UsernameCache,
    handle: SenderPoolFatHandle,
    session: Arc<PersistentSession>,
    state: Arc<State>,
    label: String,
    stats_dc: AtomicI32,
    tasks: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
    source: Option<(String, String)>,
    nonce: u128,
    authorized_dcs: tokio::sync::Mutex<std::collections::HashSet<i32>>,
    authorized_dc_mask: std::sync::atomic::AtomicU64,
    route: crate::proxy::Route,
    secret: secret_isolation::SecretSlot,
    closed: Arc<AtomicBool>,
}
impl Drop for Inner {
    fn drop(&mut self) {
        self.handle.quit();
        if let Ok(tasks) = self.tasks.lock() {
            for task in tasks.iter() {
                task.abort();
            }
        }
    }
}
#[derive(Clone)]
pub struct Native(Arc<Inner>);
impl Native {
    pub async fn open(label: &str) -> Result<Self> {
        let state = State::global()?;
        crate::account_manager::recover_rename(&state)?;
        crate::account_manager::recover_logins(&state)?;
        let snapshot = crate::account_manager::current_config()?;
        Self::open_snapshot(state, label, label, &snapshot, false).await
    }
    async fn open_snapshot(
        state: Arc<State>,
        label: &str,
        policy_label: &str,
        snapshot: &crate::account_manager::ConfigSnapshot,
        staged: bool,
    ) -> Result<Self> {
        crate::session::validate_label(label)?;
        crate::session::validate_label(policy_label)?;
        let api_id = config::api_id(snapshot)?;
        let identity = config::ClientIdentity::from_snapshot(snapshot)?;
        let (session, source, leased_label) =
            startup::open_leased_session(&state, label, snapshot, staged).await?;
        let route = crate::proxy::route_for_session(
            Arc::clone(&state),
            snapshot,
            policy_label,
            &leased_label,
        )
        .await?;
        if !staged {
            startup::ensure_self_peer(&session, api_id, &route, &identity).await?;
            startup::ensure_updates_state(&state, label, &session, api_id, &route, &identity)
                .await?;
        }
        let build_connection = || {
            let mut connection = ConnectionParams {
                app_version: format!("Numera-Telegram-mcp/{}", env!("CARGO_PKG_VERSION")),
                retry_policy: Box::new(NoRetries),
                ..Default::default()
            };
            identity.apply_to(&mut connection);
            route.configure(&mut connection);
            connection
        };
        session.check_health()?;
        let secret_enabled = !staged && config::secret_chat_enabled(snapshot);
        let catch_up = !staged && config::catch_up_on_connect(snapshot);
        let (prepared, isolated_refusal) = secret_isolation::prepare_isolated(
            &state,
            label,
            &leased_label,
            snapshot,
            &session,
            secret_enabled,
            catch_up,
        )
        .await;
        let source =
            source.map(|(key, value)| (key, crate::account_manager::config_digest(&value)));
        session.bind_source(
            source
                .as_ref()
                .map(|(key, digest)| format!("{key}:{digest}")),
        )?;
        // A pool's public revision covers every configured candidate, while each
        // persistent slot remains bound only to its selected authorization source.
        let source = config::source_from(snapshot, label)
            .map(|(key, value)| (key, crate::account_manager::config_digest(&value)));
        let secret_isolation::ConnectedPool {
            handle,
            updates,
            client,
            task,
            secret,
            closed,
        } = secret_isolation::connect_pool(secret_isolation::PoolConnectInput {
            state: &state,
            label,
            session: &session,
            api_id,
            build_connection,
            prepared,
            isolated_refusal,
        })
        .await;
        let native = Self(Arc::new(Inner {
            client: client.clone(),
            floodgate: floodgate::Floodgate::default(),
            usernames: peers::UsernameCache::default(),
            handle,
            session,
            state: Arc::clone(&state),
            label: label.into(),
            source,
            nonce: rand::random(),
            route,
            authorized_dcs: tokio::sync::Mutex::new(std::collections::HashSet::new()),
            authorized_dc_mask: std::sync::atomic::AtomicU64::new(0),
            stats_dc: AtomicI32::new(0),
            tasks: std::sync::Mutex::new(vec![task]),
            secret,
            closed,
        }));
        let watched = Arc::clone(&native.0.session);
        let stop = native.0.handle.thin.clone();
        let health_task = tokio::spawn(async move {
            watched.wait_for_write_uncertainty().await;
            stop.quit();
        });
        let update_task = tokio::spawn(updates::run_with_secret(
            client,
            native.0.handle.clone(),
            updates,
            state,
            Arc::clone(&native.0.session),
            label.to_owned(),
            updates::UpdateOptions {
                secret: native.0.secret.clone(),
                catch_up,
            },
        ));
        native
            .0
            .tasks
            .lock()
            .map_err(|_| anyhow::anyhow!("Session task lock unavailable"))?
            .extend([health_task, update_task]);
        Ok(native)
    }
    pub fn generation(&self) -> Option<String> {
        self.0
            .source
            .as_ref()
            .map(|(key, digest)| format!("{key}:{digest}"))
    }
    pub fn secret_runtime(&self) -> Result<Arc<crate::secret::SecretRuntime>> {
        self.0
            .secret
            .active_runtime()
            .ok_or_else(|| self.0.secret.refusal_error())
    }
    pub async fn shutdown(self) -> Result<()> {
        self.stop_workers()
            .await
            .context("The staged authorization was not published")
    }
    /// Stop the secret manager, the sender pool and every owned task; the
    /// session lease is released once the last `Native` clone is dropped.
    async fn stop_workers(&self) -> Result<()> {
        self.0.closed.store(true, Ordering::SeqCst);
        let secret = match self.0.secret.active_runtime() {
            Some(secret) => secret.stop().await,
            None => Ok(()),
        };
        self.0.handle.quit();
        let tasks = {
            std::mem::take(
                &mut *self
                    .0
                    .tasks
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Session task lock unavailable"))?,
            )
        };
        for task in &tasks {
            task.abort();
        }
        let mut remaining = Vec::new();
        let mut first_timeout = None;
        for mut task in tasks {
            if let Err(err) = tokio::time::timeout(Duration::from_secs(5), &mut task).await {
                if first_timeout.is_none() {
                    first_timeout = Some(err);
                }
                remaining.push(task);
            }
        }
        if !remaining.is_empty() {
            if let Ok(mut slot) = self.0.tasks.lock() {
                slot.extend(remaining);
            }
            return Err(first_timeout.expect("timeout present"))
                .context("A session worker did not stop");
        }
        secret
    }
    async fn authorize_dc(&self, dc: i32) -> Result<()> {
        if dc == self.0.session.home_dc_id()? {
            return Ok(());
        }
        let bit = (0..64).contains(&dc).then(|| 1u64 << dc);
        if let Some(bit) = bit
            && self.0.authorized_dc_mask.load(Ordering::Acquire) & bit != 0
        {
            return Ok(());
        }
        let mut authorized = self.0.authorized_dcs.lock().await;
        if authorized.contains(&dc) {
            return Ok(());
        }
        let tl::enums::auth::ExportedAuthorization::Authorization(export) = self
            .0
            .client
            .invoke(&tl::functions::auth::ExportAuthorization { dc_id: dc })
            .await
            .context("Could not authorize the requested Telegram datacenter")?;
        self.0
            .client
            .invoke_in_dc(
                dc,
                &tl::functions::auth::ImportAuthorization {
                    id: export.id,
                    bytes: export.bytes,
                },
            )
            .await
            .context("Could not authorize the requested Telegram datacenter")?;
        authorized.insert(dc);
        if let Some(bit) = bit {
            self.0.authorized_dc_mask.fetch_or(bit, Ordering::Release);
        }
        Ok(())
    }
    async fn restore_ghost(&self) {
        if self.0.session.check_health().is_err() {
            return;
        }
        if self.0.state.ghost_mode(Some(&self.0.label), None)["effective"].as_bool() == Some(true) {
            let outcome = tokio::time::timeout(
                Duration::from_secs(3),
                self.0
                    .client
                    .invoke(&tl::functions::account::UpdateStatus { offline: true }),
            )
            .await;
            if !matches!(outcome, Ok(Ok(_))) {
                tracing::warn!("Could not restore offline presence after account activity");
            }
        }
    }
    async fn invoke_raw(&self, method: &str, params: Value) -> Result<Value> {
        self.0.session.check_health()?;
        let request = RawRequest(Schema::global().encode_call(method, &params)?);
        let dc = if method.starts_with("stats.") {
            self.0.stats_dc.load(Ordering::Relaxed)
        } else {
            0
        };
        let permit = self.0.floodgate.admit(method)?;
        let result = if dc > 0 {
            self.authorize_dc(dc).await?;
            self.0.client.invoke_in_dc(dc, &request).await
        } else {
            self.0.client.invoke(&request).await
        };
        let result = match result {
            Err(InvocationError::Rpc(error))
                if matches!(
                    error.name.as_str(),
                    "STATS_MIGRATE" | "USER_MIGRATE" | "NETWORK_MIGRATE"
                ) =>
            {
                let dc = i32::try_from(
                    error
                        .value
                        .context("Migration did not specify a datacenter")?,
                )?;
                if !(1..=5).contains(&dc) {
                    bail!("Telegram requested an unknown datacenter");
                }
                if method.starts_with("stats.") {
                    self.0.stats_dc.store(dc, Ordering::Relaxed);
                }
                self.authorize_dc(dc).await?;
                self.0.client.invoke_in_dc(dc, &request).await
            }
            result => result,
        };
        permit.finish(&result);
        let bytes = result.map_err(|error| match error {
            InvocationError::Rpc(rpc) => floodgate::rpc_error(rpc),
            error => {
                // Static event per variant: raw error text may carry endpoints or payload detail.
                log_transport_error(&error);
                anyhow::anyhow!(
                    "Telegram transport failed; operation outcome may be unknown and was not retried"
                )
            }
        })?;
        let result = Schema::global().decode_response(method, &params, &bytes.0)?;
        peers::cache_rpc_outcome(self.0.session.as_ref(), result).await
    }
}
#[async_trait]
impl Telegram for Native {
    fn supports_saved_messages_approval(&self) -> bool {
        true
    }
    fn is_closed(&self) -> bool {
        self.0.closed.load(Ordering::SeqCst)
    }
    async fn close_connection(&self) -> Result<()> {
        self.stop_workers().await?;
        self.0.session.check_health().context(
            "Account recovery refused after uncertain session persistence; inspect the saved state before explicit repair",
        )
    }
    async fn invoke(&self, method: &str, params: Value) -> Result<Value> {
        let mut touched_network = false;
        let result = match method {
            "local.accounts" => accounts_snapshot(),
            "local.session_health" => {
                self.0.session.check_health()?;
                let requested = params["config_key"]
                    .as_str()
                    .zip(params["config_digest"].as_str());
                let current = self
                    .0
                    .source
                    .as_ref()
                    .map(|(key, digest)| (key.as_str(), digest.as_str()));
                if requested != current {
                    return Ok(
                        json!({"status":"unknown","account":self.0.label,"reason":"Requested configuration is not owned by this live session"}),
                    );
                }
                let (status, authorized, user_id) =
                    health::check_client_authorization(&self.0.client).await;
                Ok(json!({
                    "account":self.0.label, "status":status, "authorized":authorized, "user_id":user_id,
                    "connected":true, "config_key":current.map(|s|s.0), "config_digest":current.map(|s|s.1)
                }))
            }
            "local.connection_route" => Ok(self.0.route.metadata()),
            _ if let Some(secret) = method.strip_prefix("local.secret.") => {
                self.0.session.check_health()?;
                if let Some(status) = self.0.secret.status_response(&self.0.label, secret) {
                    Ok(status)
                } else {
                    touched_network = true;
                    self.secret_runtime()?.call(self, secret, params).await
                }
            }
            _ => {
                touched_network = true;
                self.invoke_raw(method, params).await
            }
        };
        if touched_network && result.is_ok() && method != "account.updateStatus" {
            self.restore_ghost().await;
        }
        result
    }
    async fn resolve_peer(&self, input: &Value) -> Result<Value> {
        self.0.session.check_health()?;
        let result = self.resolve(input).await;
        if matches!(result, Ok((_, true))) {
            self.restore_ghost().await;
        }
        result.map(|(peer, _)| peer)
    }
    async fn upload(&self, path: &Path) -> Result<Value> {
        self.0.session.check_health()?;
        let result = self.upload_file(path).await;
        self.restore_ghost().await;
        result
    }
    async fn download(&self, location: Value, destination: &Path, max_bytes: u64) -> Result<Value> {
        self.0.session.check_health()?;
        let result = self.download_file(location, destination, max_bytes).await;
        self.restore_ghost().await;
        result
    }
    async fn download_memory(&self, location: Value, max_bytes: u64) -> Result<Vec<u8>> {
        self.0.session.check_health()?;
        let result = self.download_in_memory(location, max_bytes).await;
        self.restore_ghost().await;
        result
    }
    fn clone_handle(&self) -> Option<Arc<dyn Telegram>> {
        Some(Arc::new(self.clone()))
    }
    fn cache_key(&self) -> Option<String> {
        Some(format!("{}:{:032x}", self.0.label, self.0.nonce))
    }
    fn token_scope(&self) -> Option<String> {
        let source = self
            .0
            .source
            .as_ref()
            .map(|(key, digest)| format!("{key}:{digest}"))
            .unwrap_or_default();
        Some(format!("{}:{source}", self.0.label))
    }
    fn alias_matches(&self, query: &str) -> Result<Value> {
        self.0.state.alias_matches(&self.0.label, query)
    }
}
#[cfg(test)]
#[path = "../tests/unit/backend_login.rs"]
mod login_tests;
