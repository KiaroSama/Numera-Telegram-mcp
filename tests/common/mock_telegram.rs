//! Reusable configurable `Telegram` mock builder for new and refactored tests.

use anyhow::{Result, bail};
use numera_telegram_mcp::backend::Telegram;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
struct State {
    calls: Vec<(String, Value)>,
    responses: HashMap<String, Value>,
    peers: HashMap<String, Value>,
    secret_responses: HashMap<String, Value>,
    uploads: HashMap<String, Value>,
    downloads: Vec<u8>,
}

/// Fluent mock implementing [`Telegram`] without bespoke per-test boilerplate.
#[derive(Clone, Default)]
pub struct MockTelegram {
    state: Arc<Mutex<State>>,
    closed: Arc<AtomicBool>,
    saved_messages_approval: bool,
}

#[allow(dead_code)]
impl MockTelegram {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_response(self, method: &str, response: Value) -> Self {
        self.state
            .lock()
            .expect("mock lock")
            .responses
            .insert(method.to_owned(), response);
        self
    }

    pub fn with_peer(self, selector: &str, peer: Value) -> Self {
        self.state
            .lock()
            .expect("mock lock")
            .peers
            .insert(selector.to_owned(), peer);
        self
    }

    pub fn with_secret_response(self, method: &str, response: Value) -> Self {
        self.state
            .lock()
            .expect("mock lock")
            .secret_responses
            .insert(method.to_owned(), response);
        self
    }

    pub fn with_upload_result(self, filename: &str, input_file: Value) -> Self {
        self.state
            .lock()
            .expect("mock lock")
            .uploads
            .insert(filename.to_owned(), input_file);
        self
    }

    pub fn with_download_bytes(self, bytes: Vec<u8>) -> Self {
        self.state.lock().expect("mock lock").downloads = bytes;
        self
    }

    pub fn with_saved_messages_approval(mut self, enabled: bool) -> Self {
        self.saved_messages_approval = enabled;
        self
    }

    pub fn calls(&self) -> Vec<(String, Value)> {
        self.state.lock().expect("mock lock").calls.clone()
    }

    pub fn set_closed(&self, closed: bool) {
        self.closed.store(closed, Ordering::Release);
    }
}

#[async_trait::async_trait]
impl Telegram for MockTelegram {
    async fn invoke(&self, method: &str, params: Value) -> Result<Value> {
        let mut guard = self.state.lock().expect("mock lock");
        guard.calls.push((method.to_owned(), params));
        if let Some(resp) = guard.responses.get(method) {
            return Ok(resp.clone());
        }
        Ok(json!({}))
    }

    async fn resolve_peer(&self, input: &Value) -> Result<Value> {
        let guard = self.state.lock().expect("mock lock");
        let key = input
            .as_str()
            .map(str::to_owned)
            .or_else(|| input.as_i64().map(|n| n.to_string()))
            .unwrap_or_else(|| input.to_string());
        if let Some(peer) = guard.peers.get(&key) {
            return Ok(peer.clone());
        }
        bail!("MockTelegram has no peer configured for {key}")
    }

    async fn secret_call(&self, method: &str, params: Value) -> Result<Value> {
        let mut guard = self.state.lock().expect("mock lock");
        guard.calls.push((format!("local.secret.{method}"), params));
        if let Some(resp) = guard.secret_responses.get(method) {
            return Ok(resp.clone());
        }
        Ok(json!({}))
    }

    async fn upload(&self, path: &Path) -> Result<Value> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let guard = self.state.lock().expect("mock lock");
        if let Some(val) = guard.uploads.get(&name) {
            return Ok(val.clone());
        }
        Ok(json!({"_": "inputFile", "id": "1", "parts": 1, "name": name, "md5_checksum": ""}))
    }

    async fn download(
        &self,
        _location: Value,
        destination: &Path,
        max_bytes: u64,
    ) -> Result<Value> {
        let bytes = self.state.lock().expect("mock lock").downloads.clone();
        if bytes.len() as u64 > max_bytes {
            bail!("Download exceeds max_bytes");
        }
        std::fs::write(destination, &bytes)?;
        Ok(json!({"bytes": bytes.len()}))
    }

    fn supports_saved_messages_approval(&self) -> bool {
        self.saved_messages_approval
    }

    fn clone_handle(&self) -> Option<Arc<dyn Telegram>> {
        Some(Arc::new(self.clone()))
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    async fn close_connection(&self) -> Result<()> {
        self.closed.store(true, Ordering::Release);
        Ok(())
    }
}
