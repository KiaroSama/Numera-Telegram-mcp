//! Per-request trusted MCP context, tool timeout budget, ordinary-choice
//! elicitation seam, client roots query, and safe refusal wording overrides.
use anyhow::{Context, Result, bail};
use rmcp::{
    Peer, RoleServer,
    model::{
        ElicitRequestParams, ElicitationAction, ElicitationSchema, EnumSchema,
        ProgressNotificationParam, ProgressToken, ProtocolVersion,
    },
    service::{ElicitationMode, RequestContext},
};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const DEFAULT_TOOL_TIMEOUT_SECONDS: f64 = 55.0;
pub const DEFAULT_EXPORT_TIMEOUT_SECONDS: f64 = 120.0;
pub const DEFAULT_TRANSFER_TIMEOUT_SECONDS: f64 = 300.0;
pub const DEFAULT_BATCH_TIMEOUT_SECONDS: f64 = 600.0;
const MAX_FINITE_TIMEOUT_SECONDS: f64 = 86_400.0 * 365.0;
const MAX_REFUSAL_TEXT_CHARS: usize = 512;

/// Shared timeout classification used by both the HTTP owner and the stdio bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolTimeoutTier {
    Ordinary,
    Export,
    Transfer,
    Batch,
}

pub fn tool_timeout_tier(name: &str) -> ToolTimeoutTier {
    if name.starts_with("export_") {
        ToolTimeoutTier::Export
    } else if matches!(name, "send_secret_batch" | "send_album") {
        ToolTimeoutTier::Batch
    } else if matches!(
        name,
        "send_file"
            | "send_voice"
            | "send_sticker"
            | "send_disappearing_media"
            | "edit_message_media"
            | "send_secret_media"
            | "send_timed_secret_media"
            | "send_secret_external_document"
            | "forward_secret_media"
            | "copy_into_secret_chat"
            | "save_secret_media"
            | "receive_secret_media"
            | "inspect_secret_media"
            | "transcribe_secret_voice"
            | "download_media"
            | "download_rich_media"
            | "download_user_saved_music"
            | "save_disappearing_media"
            | "upload_file"
    ) {
        ToolTimeoutTier::Transfer
    } else {
        ToolTimeoutTier::Ordinary
    }
}

/// Parse `TELEGRAM_TOOL_TIMEOUT_SECONDS`:
/// - Omitted, empty, malformed, or non-finite => default (55.0s, or 120.0s for exports)
/// - Finite `<= 0.0` => `None` (disables ONLY the ordinary tool call budget)
/// - Finite `> 0.0` => `Some(Duration)`
pub fn parse_tool_timeout(raw: Option<&str>, default_seconds: f64) -> Option<Duration> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some(Duration::from_secs_f64(default_seconds));
    };
    let Ok(seconds) = text.parse::<f64>() else {
        return Some(Duration::from_secs_f64(default_seconds));
    };
    if !seconds.is_finite() {
        return Some(Duration::from_secs_f64(default_seconds));
    }
    if seconds <= 0.0 {
        return None;
    }
    if seconds > MAX_FINITE_TIMEOUT_SECONDS {
        return Some(Duration::from_secs_f64(default_seconds));
    }
    Some(Duration::from_secs_f64(seconds))
}

pub fn tool_budget(name: &str) -> Option<Duration> {
    let default_seconds = match tool_timeout_tier(name) {
        ToolTimeoutTier::Export => DEFAULT_EXPORT_TIMEOUT_SECONDS,
        ToolTimeoutTier::Batch => DEFAULT_BATCH_TIMEOUT_SECONDS,
        ToolTimeoutTier::Transfer => DEFAULT_TRANSFER_TIMEOUT_SECONDS,
        ToolTimeoutTier::Ordinary => DEFAULT_TOOL_TIMEOUT_SECONDS,
    };
    let raw = std::env::var("TELEGRAM_TOOL_TIMEOUT_SECONDS").ok();
    parse_tool_timeout(raw.as_deref(), default_seconds)
}

pub async fn with_optional_deadline<F, T>(
    deadline: Option<tokio::time::Instant>,
    fut: F,
    timeout_message: &'static str,
) -> Result<T>
where
    F: Future<Output = T>,
{
    match deadline {
        Some(limit) => tokio::time::timeout_at(limit, fut)
            .await
            .map_err(|_| anyhow::anyhow!(timeout_message)),
        None => Ok(fut.await),
    }
}

/// Optional safe presentation overrides loaded from `TELEGRAM_REFUSALS` and
/// `TELEGRAM_REFUSAL_CODES`. Applied strictly AFTER a denial/error decision has
/// already been made; never turns failure into success, never injects HTML, and
/// never exposes raw error details.
#[derive(Debug, Clone, Default)]
pub struct RefusalOverrides {
    by_name: BTreeMap<String, String>,
    by_code: BTreeMap<u16, String>,
}

fn is_recognized_error_key(key: &str) -> bool {
    (2..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && key.bytes().any(|b| b.is_ascii_uppercase())
}

fn rate_limit_message(error: &anyhow::Error) -> Option<String> {
    let seconds = crate::backend::floodgate::retry_after_seconds(error)?;
    if crate::backend::floodgate::is_deferred(error) {
        return Some(error.root_cause().to_string());
    }
    if seconds == 0 {
        return Some("FloodWaitError (FLOOD_WAIT). Do NOT retry immediately.".into());
    }
    Some(format!(
        "FloodWaitError (FLOOD_WAIT_{seconds}): Telegram requires waiting {seconds} seconds. Do NOT retry immediately."
    ))
}

pub(crate) fn transcription_error(error: anyhow::Error) -> anyhow::Error {
    let detail = rate_limit_message(&error).or_else(|| {
        if let Some(grammers_mtsender::InvocationError::Rpc(rpc)) =
            error.downcast_ref::<grammers_mtsender::InvocationError>()
            && is_recognized_error_key(&rpc.name)
        {
            return Some(format!("Telegram returned {}", rpc.name));
        }
        error.chain().find_map(|cause| {
            let text = cause.to_string();
            let name = if let Some(rest) = text.strip_prefix("Telegram RPC ") {
                let (code, name) = rest.split_once(' ')?;
                code.parse::<u16>().ok()?;
                name.split_ascii_whitespace().next()?
            } else if matches!(
                text.as_str(),
                "TRANSCRIPTION_FAILED" | "PREMIUM_ACCOUNT_REQUIRED"
            ) {
                text.as_str()
            } else {
                return None;
            };
            is_recognized_error_key(name).then(|| format!("Telegram returned {name}"))
        })
    });
    error.context(detail.unwrap_or_else(|| "Telegram transcription failed".into()))
}

fn sanitize_refusal_message(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_REFUSAL_TEXT_CHARS {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c == '<' || c == '>')
    {
        return None;
    }
    Some(trimmed.to_owned())
}

impl RefusalOverrides {
    pub fn from_environment() -> Self {
        let names = std::env::var("TELEGRAM_REFUSALS").ok();
        let codes = std::env::var("TELEGRAM_REFUSAL_CODES").ok();
        Self::parse(names.as_deref(), codes.as_deref())
    }

    pub fn parse(raw_names: Option<&str>, raw_codes: Option<&str>) -> Self {
        let mut overrides = Self::default();
        if let Some(raw) = raw_names.map(str::trim).filter(|s| !s.is_empty()) {
            match serde_json::from_str::<Value>(raw) {
                Ok(Value::Object(map)) => {
                    for (key, val) in map {
                        let Some(text) = val.as_str().and_then(sanitize_refusal_message) else {
                            tracing::warn!(
                                "TELEGRAM_REFUSALS: entry value failed plain-text safety bounds"
                            );
                            continue;
                        };
                        if !is_recognized_error_key(&key) {
                            tracing::warn!("TELEGRAM_REFUSALS: unrecognized error key ignored");
                            continue;
                        }
                        overrides.by_name.insert(key, text);
                    }
                }
                _ => tracing::warn!("TELEGRAM_REFUSALS: must be a UTF-8 JSON object"),
            }
        }
        if let Some(raw) = raw_codes.map(str::trim).filter(|s| !s.is_empty()) {
            match serde_json::from_str::<Value>(raw) {
                Ok(Value::Object(map)) => {
                    for (key, val) in map {
                        let Some(text) = val.as_str().and_then(sanitize_refusal_message) else {
                            tracing::warn!(
                                "TELEGRAM_REFUSAL_CODES: entry value failed plain-text safety bounds"
                            );
                            continue;
                        };
                        let parsed = if key.bytes().all(|b| b.is_ascii_digit()) {
                            key.parse::<u16>()
                                .ok()
                                .filter(|code| (100..=599).contains(code))
                        } else {
                            None
                        };
                        match parsed {
                            Some(code) => {
                                overrides.by_code.insert(code, text);
                            }
                            None => tracing::warn!(
                                "TELEGRAM_REFUSAL_CODES: key must be a decimal Telegram status code in 100..=599"
                            ),
                        }
                    }
                }
                _ => tracing::warn!("TELEGRAM_REFUSAL_CODES: must be a UTF-8 JSON object"),
            }
        }
        overrides
    }

    pub fn render(&self, error_name: Option<&str>, code: Option<u16>, fallback: &str) -> String {
        if let Some(name) = error_name
            && let Some(custom) = self.by_name.get(name)
        {
            return custom.clone();
        }
        if let Some(code) = code
            && let Some(custom) = self.by_code.get(&code)
        {
            return custom.clone();
        }
        fallback.to_owned()
    }

    pub(super) fn render_error(&self, error: &anyhow::Error) -> String {
        let original = error.to_string();
        let rendered = self.render_error_text(&original);
        if let Some(wait) = rate_limit_message(error) {
            if rendered == original {
                return wait;
            }
            return format!("{rendered} {wait}");
        }
        if rendered != original && original.starts_with("Telegram returned ") {
            return format!("{rendered} {original}");
        }
        rendered
    }

    pub fn render_error_text(&self, error_text: &str) -> String {
        if self.by_name.is_empty() && self.by_code.is_empty() {
            return error_text.to_owned();
        }
        let mut names: Vec<&String> = self.by_name.keys().collect();
        names.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        let detected_name = names
            .into_iter()
            .find(|key| contains_error_token(error_text, key.as_str()))
            .map(String::as_str);
        let detected_code = self
            .by_code
            .keys()
            .find(|code| contains_error_token(error_text, &code.to_string()))
            .copied();
        self.render(detected_name, detected_code, error_text)
    }
}

fn contains_error_token(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let is_token_char = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let idx = start + pos;
        let left_ok = idx == 0 || !is_token_char(h[idx - 1]);
        let right = idx + n.len();
        let right_ok = right == h.len()
            || !is_token_char(h[right])
            || (h[right] == b'_'
                && right + 1 < h.len()
                && h[right + 1].is_ascii_digit()
                && needle.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'));
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(500);

/// Throttled (`<= 2/s`) MCP `notifications/progress` emitter.
/// Carries only numeric progress/total and a static stage label — never user text, IDs, or paths.
#[derive(Clone)]
pub struct ProgressReporter {
    peer: Peer<RoleServer>,
    token: ProgressToken,
    last_sent: Arc<Mutex<Option<Instant>>>,
}

impl ProgressReporter {
    pub fn new(peer: Peer<RoleServer>, token: ProgressToken) -> Self {
        Self {
            peer,
            token,
            last_sent: Arc::new(Mutex::new(None)),
        }
    }

    /// Returns `true` if the throttle window allows sending a notification now.
    fn claim_slot(&self, now: Instant, force: bool) -> bool {
        let Ok(mut last) = self.last_sent.lock() else {
            return false;
        };
        if !force
            && let Some(prev) = *last
            && now.duration_since(prev) < PROGRESS_MIN_INTERVAL
        {
            return false;
        }
        *last = Some(now);
        true
    }

    pub async fn emit(&self, progress: f64, total: Option<f64>, stage: &'static str, force: bool) {
        if !progress.is_finite() || total.is_some_and(|t| !t.is_finite() || t <= 0.0) {
            return;
        }
        if !self.claim_slot(Instant::now(), force) {
            return;
        }
        let mut param =
            ProgressNotificationParam::new(self.token.clone(), progress).with_message(stage);
        if let Some(t) = total {
            param = param.with_total(t);
        }
        let _ = self.peer.notify_progress(param).await;
    }
}

tokio::task_local! {
    static CURRENT_PROGRESS: Option<ProgressReporter>;
}

/// Runs `future` with an optional task-local `ProgressReporter` bound.
pub async fn with_progress_reporter<F: Future>(
    reporter: Option<ProgressReporter>,
    future: F,
) -> F::Output {
    CURRENT_PROGRESS.scope(reporter, future).await
}

/// Emits a throttled, non-sensitive numeric progress update when the caller supplied a token.
pub async fn report_progress(progress: f64, total: Option<f64>, stage: &'static str, force: bool) {
    let reporter = CURRENT_PROGRESS.try_with(Clone::clone).ok().flatten();
    if let Some(reporter) = reporter {
        reporter.emit(progress, total, stage, force).await;
    }
}

/// Trusted per-request MCP context. Never accepts caller-supplied approval tokens
/// or treats an ordinary-choice elicitation response as human mutation approval.
pub struct TrustedRequestContext {
    pub request_id: String,
    pub protocol_version: Option<String>,
    pub supports_form_elicitation: bool,
    pub supports_roots: bool,
    progress_token: Option<ProgressToken>,
    peer: Option<Peer<RoleServer>>,
    trusted_dialog: bool,
}

impl TrustedRequestContext {
    pub fn local() -> Self {
        Self {
            request_id: format!("local-{:016x}", rand::random::<u64>()),
            protocol_version: None,
            supports_form_elicitation: false,
            supports_roots: false,
            progress_token: None,
            peer: None,
            trusted_dialog: false,
        }
    }

    pub fn from_mcp(context: &RequestContext<RoleServer>) -> Self {
        let peer_info = context.peer.peer_info();
        let protocol_version = context
            .protocol_version()
            .map(|version| version.to_string());
        let supports_form_elicitation = context
            .peer
            .supported_elicitation_modes()
            .contains(&ElicitationMode::Form);
        let supports_roots = peer_info.is_some_and(|info| info.capabilities.roots.is_some());
        let progress_token = context.meta.get_progress_token();
        Self {
            request_id: Self::local().request_id,
            protocol_version,
            supports_form_elicitation,
            supports_roots,
            progress_token,
            peer: Some(context.peer.clone()),
            trusted_dialog: context
                .extensions
                .get::<axum::http::request::Parts>()
                .is_none(),
        }
    }

    pub fn progress_reporter(&self) -> Option<ProgressReporter> {
        let peer = self.peer.as_ref()?.clone();
        let token = self.progress_token.as_ref()?.clone();
        Some(ProgressReporter::new(peer, token))
    }

    pub(super) fn dialog_owner(&self) -> Option<i64> {
        if !self.trusted_dialog || self.peer.is_none() {
            return None;
        }
        // The local owner opts in to a client that presents approval forms to a human.
        std::env::var("TELEGRAM_APPROVAL_TRUSTED_DIALOG_OWNER_ID")
            .ok()?
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)
    }

    pub(super) fn peer(&self) -> Option<&Peer<RoleServer>> {
        self.peer.as_ref()
    }

    /// True only when the client supports form elicitation AND negotiated a
    /// protocol version strictly older than `2026-07-28`.
    pub fn supports_ordinary_elicitation(&self) -> bool {
        let Some(version) = self.protocol_version.as_deref() else {
            return false;
        };
        self.supports_form_elicitation && version < ProtocolVersion::V_2026_07_28.as_str()
    }

    /// Query client-advertised MCP roots for this request.
    /// Returns `None` when unsupported or unavailable, distinct from `Some(vec![])`.
    // rmcp 3.17.1: SEP-2577 deprecated Roots without a replacement method.
    #[allow(deprecated)]
    pub async fn fetch_client_roots(&self) -> Option<Vec<PathBuf>> {
        if !self.supports_roots {
            return None;
        }
        let peer = self.peer.as_ref()?;
        let response = tokio::time::timeout(Duration::from_secs(3), peer.list_roots())
            .await
            .ok()?
            .ok()?;
        let mut paths = Vec::new();
        for root in response.roots {
            if let Ok(url) = url::Url::parse(&root.uri)
                && url.scheme() == "file"
                && let Ok(path) = url.to_file_path()
            {
                paths.push(path);
            }
        }
        Some(paths)
    }

    /// Ordinary-choice MCP elicitation seam for `export_secret_chat` called BEFORE
    /// schema defaults are applied. Never grants human mutation approval and never
    /// silently exports on cancellation or unsupported clients.
    pub async fn elicit_missing_export_choices(
        &self,
        raw_args: &mut Value,
    ) -> Result<Option<Value>> {
        let missing = crate::tools::secret::autosave::missing_export_choices(raw_args);
        if missing.is_empty() {
            return Ok(None);
        }
        if !self.supports_ordinary_elicitation() {
            return Ok(None);
        }
        let Some(peer) = self.peer.as_ref() else {
            return Ok(None);
        };
        let schema = build_export_choice_schema(&missing)?;
        let params = ElicitRequestParams::FormElicitationParams {
            meta: None,
            message: "Choose the export options for this Secret Chat export.".to_owned(),
            requested_schema: schema,
        };
        let outcome = match peer
            .create_elicitation_with_timeout(params, Some(Duration::from_secs(120)))
            .await
        {
            Ok(result) => result,
            Err(rmcp::ServiceError::McpError(err))
                if err.code == rmcp::model::ErrorCode::METHOD_NOT_FOUND
                    || err.code == rmcp::model::ErrorCode::INVALID_PARAMS =>
            {
                return Ok(None);
            }
            Err(_) => {
                return Ok(Some(json!({
                    "status": "cancelled",
                    "performed": false,
                    "reason": "elicitation_timed_out_or_cancelled",
                    "required": missing,
                })));
            }
        };
        match outcome.action {
            ElicitationAction::Accept => {
                if let Some(content) = outcome.content.and_then(|v| v.as_object().cloned()) {
                    let target = raw_args
                        .as_object_mut()
                        .context("Tool arguments must be an object")?;
                    merge_elicited_choices(target, &missing, &content);
                }
                Ok(None)
            }
            ElicitationAction::Cancel | ElicitationAction::Decline | _ => Ok(Some(json!({
                "status": "cancelled",
                "performed": false,
                "required": missing,
            }))),
        }
    }
}

pub fn merge_elicited_choices(
    target: &mut Map<String, Value>,
    missing: &[&str],
    elicited: &Map<String, Value>,
) {
    for &field in missing {
        if let Some(value) = elicited.get(field)
            && !value.is_null()
        {
            target.insert(field.to_owned(), value.clone());
        }
    }
}

pub fn build_export_choice_schema(missing: &[&str]) -> Result<ElicitationSchema> {
    let mut builder = ElicitationSchema::builder().title("Secret Chat export options");
    for &field in missing {
        builder = match field {
            "format" => builder.required_enum_schema(
                "format",
                EnumSchema::builder(vec![
                    "html".to_owned(),
                    "json".to_owned(),
                    "html_and_json".to_owned(),
                ])
                .title("Export format")
                .build(),
            ),
            "photos" | "videos" | "voice_messages" | "video_messages" | "stickers" | "gifs"
            | "files" => builder.optional_bool(field, false),
            "size_limit_mb" => builder.optional_number("size_limit_mb", 1.0, 4000.0),
            "date_from" | "date_to" | "destination" => builder.optional_string(field),
            _ => builder,
        };
    }
    builder
        .build()
        .map_err(|reason| anyhow::anyhow!("Invalid elicitation schema: {reason}"))
}

/// Tool-specific preflight checks that must run BEFORE Ghost Mode or Telegram peer I/O.
pub fn preflight_validate_tool(name: &str, args: &Value) -> Result<()> {
    if matches!(name, "get_ghost_mode" | "set_ghost_mode")
        && args.get("chat_id").is_some_and(|chat| !chat.is_null())
        && args
            .get("account")
            .and_then(Value::as_str)
            .is_none_or(|account| account.trim().is_empty())
    {
        bail!("A Ghost Mode chat setting requires an explicit account");
    }
    if name == "send_typing" {
        crate::tools::messaging::helpers::validate_typing(args)?;
    }
    if name == "accept_secret_chat" {
        let raw = args
            .get("chat_id")
            .context("accept_secret_chat requires chat_id")?;
        if super::recipient::wire_secret_chat_id(raw).is_none() {
            bail!("chat_id must identify a non-zero signed 32-bit secret chat");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assigns_tiered_default_budgets_for_batch_and_transfer_tools() {
        assert_eq!(
            tool_budget("send_secret_batch"),
            Some(Duration::from_secs(600))
        );
        assert_eq!(tool_budget("send_album"), Some(Duration::from_secs(600)));
        assert_eq!(tool_budget("send_file"), Some(Duration::from_secs(300)));
        assert_eq!(tool_budget("send_sticker"), Some(Duration::from_secs(300)));
        assert_eq!(
            tool_budget("send_disappearing_media"),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            tool_budget("forward_secret_media"),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            tool_budget("copy_into_secret_chat"),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            tool_budget("download_rich_media"),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            tool_budget("send_secret_media"),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            tool_budget("save_secret_media"),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            tool_budget("receive_secret_media"),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            tool_budget("download_media"),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            tool_budget("export_chat_history"),
            Some(Duration::from_secs(120))
        );
        assert_eq!(tool_budget("get_me"), Some(Duration::from_secs(55)));
    }

    #[test]
    fn error_token_matching_respects_boundaries() {
        assert!(contains_error_token(
            "RPC 400 PEER_ID_INVALID",
            "PEER_ID_INVALID"
        ));
        assert!(!contains_error_token(
            "RPC 400 PEER_ID_INVALID_FOO",
            "PEER_ID_INVALID"
        ));
        assert!(contains_error_token("RPC 420 FLOOD_WAIT_30", "420"));
        assert!(!contains_error_token("RPC 4200 OTHER", "420"));
    }

    #[test]
    fn progress_throttle_enforces_interval_and_force_bypass() {
        let last_sent = Arc::new(Mutex::new(None));
        let now = Instant::now();
        let can_send = |t: Instant, force: bool| {
            let mut last = last_sent.lock().unwrap();
            if !force
                && let Some(prev) = *last
                && t.duration_since(prev) < PROGRESS_MIN_INTERVAL
            {
                return false;
            }
            *last = Some(t);
            true
        };
        assert!(can_send(now, false));
        assert!(!can_send(now + Duration::from_millis(100), false));
        assert!(can_send(now + Duration::from_millis(100), true));
        assert!(can_send(now + Duration::from_millis(650), false));
    }

    #[test]
    fn refusal_overrides_and_transcription_errors_sanitize_and_match() {
        let parsed = RefusalOverrides::parse(
            Some(r#"{"FLOOD_WAIT":"Wait","bad":"x","HTML_BAD":"<b>no</b>","BIG":""}"#),
            Some(r#"{"403":"Denied","99":"out","abc":"no","429":"<b>no</b>"}"#),
        );
        assert_eq!(parsed.render(Some("FLOOD_WAIT"), None, "fb"), "Wait");
        assert_eq!(parsed.render(None, Some(403), "fb"), "Denied");
        assert_eq!(parsed.render(Some("OTHER"), Some(500), "fb"), "fb");
        assert_eq!(
            parsed.render_error_text("Telegram RPC 403 FORBIDDEN"),
            "Denied"
        );
        assert!(
            parsed
                .render_error(&anyhow::anyhow!("Telegram RPC 420 FLOOD_WAIT_12"))
                .contains("Wait")
        );
        assert!(
            parsed
                .render_error(&anyhow::anyhow!("Telegram returned FLOOD_WAIT"))
                .contains("Wait")
        );
        let invalid = RefusalOverrides::parse(Some("not-json"), Some("[1,2]"));
        assert_eq!(invalid.render(Some("FLOOD_WAIT"), Some(403), "fb"), "fb");
        let wait0 = anyhow::Error::new(grammers_mtsender::InvocationError::Rpc(
            grammers_mtsender::RpcError {
                code: 420,
                name: "FLOOD_WAIT".into(),
                value: Some(0),
                caused_by: None,
            },
        ));
        assert!(
            transcription_error(wait0)
                .to_string()
                .contains("FLOOD_WAIT")
        );
        let rpc = anyhow::Error::new(grammers_mtsender::InvocationError::Rpc(
            grammers_mtsender::RpcError {
                code: 400,
                name: "MESSAGE_ID_INVALID".into(),
                value: None,
                caused_by: None,
            },
        ));
        assert_eq!(
            transcription_error(rpc).to_string(),
            "Telegram returned MESSAGE_ID_INVALID"
        );
        assert_eq!(
            transcription_error(anyhow::anyhow!("opaque")).to_string(),
            "Telegram transcription failed"
        );
        assert!(
            build_export_choice_schema(&["format", "photos", "size_limit_mb", "date_from"]).is_ok()
        );
    }
}
