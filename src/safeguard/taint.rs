use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::OnceLock;
#[cfg(test)]
#[path = "../../tests/unit/taint.rs"]
mod tests;

const PASSAGE: usize = 24;
const MAX_WINDOWS: usize = 300_000;
const MAX_FRAGMENTS: usize = 5_000;

#[derive(Default)]
struct Account {
    fragments: VecDeque<(String, String, Value)>,
    chats: Vec<Value>,
    chat_ids: HashMap<String, u32>,
    windows: HashMap<u128, (u32, usize)>,
    batches: VecDeque<Vec<u128>>,
    total: usize,
}

impl Account {
    fn intern_chat(&mut self, chat: &Value) -> u32 {
        let key = chat.to_string();
        if let Some(&id) = self.chat_ids.get(&key) {
            return id;
        }
        let id = u32::try_from(self.chats.len()).unwrap_or(u32::MAX);
        self.chats.push(chat.clone());
        self.chat_ids.insert(key, id);
        id
    }

    fn clear_chats_if_idle(&mut self) {
        if self.batches.is_empty() && !self.chats.is_empty() {
            self.chats.clear();
            self.chat_ids.clear();
        }
    }
}

#[derive(Default)]
pub(super) struct Memory {
    accounts: HashMap<String, Account>,
}

fn is_invisible_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

fn normalized_chars(text: &str) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    let mut pending_space = false;
    if text.is_ascii() {
        for &b in text.as_bytes() {
            if b.is_ascii_whitespace() {
                if !out.is_empty() {
                    pending_space = true;
                }
                continue;
            }
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(b.to_ascii_lowercase() as char);
        }
        return out;
    }
    for ch in text.chars() {
        if is_invisible_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.extend(ch.to_lowercase());
    }
    out
}

/// Deterministic 128-bit hash of a normalized `PASSAGE`-char window (two independent
/// 64-bit FNV-1a lanes folding one `char` scalar per step) with zero heap allocation per window.
fn hash_window(slice: &[char]) -> u128 {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for &ch in slice {
        let code = u64::from(ch as u32);
        h1 ^= code;
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 ^= code.wrapping_add(0x9e);
        h2 = h2.wrapping_mul(0x0000_0100_0000_01f1).rotate_left(13);
    }
    (u128::from(h1) << 64) | u128::from(h2)
}

fn window_hashes(text: &str) -> impl Iterator<Item = u128> + use<> {
    let chars = normalized_chars(text);
    (0..chars.len().saturating_sub(PASSAGE - 1))
        .map(move |start| hash_window(&chars[start..start + PASSAGE]))
}

impl Account {
    fn note_batch(&mut self, chat: &Value, batch: HashSet<u128>) {
        if batch.is_empty() {
            return;
        }
        let chat_idx = self.intern_chat(chat);
        for &window in &batch {
            let record = self.windows.entry(window).or_insert((chat_idx, 0));
            record.0 = chat_idx;
            record.1 += 1;
        }
        self.total += batch.len();
        self.batches.push_back(batch.into_iter().collect());
        while self.total > MAX_WINDOWS {
            let Some(old) = self.batches.pop_front() else {
                break;
            };
            self.total -= old.len();
            for window in old {
                if let Some(record) = self.windows.get_mut(&window) {
                    record.1 -= 1;
                    if record.1 == 0 {
                        self.windows.remove(&window);
                    }
                }
            }
        }
        self.clear_chats_if_idle();
    }
}

fn fragments(text: &str) -> Vec<(String, String)> {
    // Single-pass byte pre-filter skips regex engines on ordinary messages.
    let (mut has_url_hint, mut has_at, mut ascii_digits) = (false, false, 0u8);
    for &b in text.as_bytes() {
        match b {
            b'.' | b':' => has_url_hint = true,
            b'@' => has_at = true,
            b'0'..=b'9' if ascii_digits < 8 => {
                ascii_digits += 1;
            }
            _ => {}
        }
        if has_url_hint && has_at && ascii_digits >= 8 {
            break;
        }
    }
    if !has_url_hint && !has_at && ascii_digits < 8 {
        return Vec::new();
    }
    static PATTERNS: OnceLock<Vec<(&str, Regex)>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        vec![
            (
                "url",
                Regex::new(r"(?i)(?:https?://|www\.|tg://|(?:telegram|t)\.me/)\S+")
                    .expect("URL pattern"),
            ),
            (
                "username",
                Regex::new(r"@[A-Za-z][A-Za-z0-9_]{3,31}\b").expect("Username pattern"),
            ),
            (
                "phone",
                Regex::new(r"\+?\d[\d\s()\-]{6,}\d").expect("Phone pattern"),
            ),
        ]
    });
    let mut found = Vec::new();
    for (kind, pattern) in patterns {
        if (*kind == "url" && !has_url_hint)
            || (*kind == "username" && !has_at)
            || (*kind == "phone" && ascii_digits < 8)
        {
            continue;
        }
        for item in pattern.find_iter(text) {
            if *kind == "username"
                && item.start() > 0
                && text[..item.start()]
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '@')
            {
                continue;
            }
            let value = if *kind == "phone" {
                item.as_str()
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .collect::<String>()
            } else if *kind == "username" {
                item.as_str().trim_start_matches('@').to_lowercase()
            } else {
                item.as_str()
                    .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}', '>', '\'', '"'])
                    .to_lowercase()
                    .trim_start_matches("https://")
                    .trim_start_matches("http://")
                    .trim_start_matches("www.")
                    .to_owned()
            };
            if *kind == "phone" && value.len() < 8 {
                continue;
            }
            found.push((kind.to_string(), value));
        }
    }
    found
}

impl Memory {
    fn note_text(&mut self, account: &str, chat: &Value, text: &str) {
        if text.is_empty() {
            return;
        }
        let memory = self.accounts.entry(account.to_lowercase()).or_default();
        for (kind, value) in fragments(text) {
            memory
                .fragments
                .retain(|(old_kind, old_value, _)| *old_kind != kind || *old_value != value);
            memory.fragments.push_back((kind, value, chat.clone()));
            while memory.fragments.len() > MAX_FRAGMENTS {
                memory.fragments.pop_front();
            }
        }
        // Visit the entire rendered text while retaining only bounded batches.
        // Outgoing lookup streams these same windows without accumulating them.
        let mut batch = HashSet::new();
        for (index, window) in window_hashes(text).enumerate() {
            batch.insert(window);
            if index % 4_000 == 3_999 {
                memory.note_batch(chat, std::mem::take(&mut batch));
            }
        }
        memory.note_batch(chat, batch);
    }

    pub fn note_value(&mut self, account: &str, chat: &Value, value: &Value) {
        match value {
            Value::String(text) => self.note_text(account, chat, text),
            Value::Array(rows) => {
                for row in rows {
                    self.note_value(account, chat, row);
                }
            }
            Value::Object(map) => {
                if (map.get("out").and_then(Value::as_bool) == Some(true)
                    || map.get("is_outgoing").and_then(Value::as_bool) == Some(true))
                    && map.get("fwd_from").is_none_or(Value::is_null)
                {
                    return;
                }
                for (key, value) in map {
                    if [
                        "message",
                        "text",
                        "title",
                        "description",
                        "name",
                        "full_name",
                        "sender_name",
                        "sender",
                        "first_name",
                        "last_name",
                        "caption",
                        "filename",
                        "file_name",
                        "url",
                        "phone",
                        "about",
                        "bio",
                        "quote",
                        "quote_text",
                        "summary",
                        "link_text",
                        "alt",
                        "body",
                        "author",
                        "message_text",
                    ]
                    .contains(&key.as_str())
                    {
                        self.note_value(account, chat, value);
                    } else if key == "topics" {
                        if let Some(names) = value.as_object() {
                            for name in names.values() {
                                self.note_value(account, chat, name);
                            }
                        }
                    } else if key == "username" {
                        if let Some(name) = value.as_str() {
                            self.note_text(account, chat, &format!("@{name}"));
                        }
                    } else if value.is_array() || value.is_object() {
                        self.note_value(account, chat, value);
                    }
                }
            }
            _ => {}
        }
    }

    pub fn find(&self, account: &str, args: &Value) -> Vec<Value> {
        let Some(memory) = self.accounts.get(&account.to_lowercase()) else {
            return vec![];
        };
        let mut strings = Vec::new();
        collect_strings(args, &mut strings);
        let mut matches = Vec::new();
        let mut seen = HashSet::new();
        for text in strings {
            for (kind, value) in fragments(text) {
                if let Some((_, _, chat)) = memory
                    .fragments
                    .iter()
                    .find(|(k, v, _)| *k == kind && *v == value)
                {
                    let key = format!("{kind}:{value}");
                    if seen.insert(key) {
                        matches.push(json!({"kind":kind,"source_chat":chat}));
                    }
                }
            }
            for window in window_hashes(text) {
                if let Some(&(chat_idx, _)) = memory.windows.get(&window) {
                    let chat = &memory.chats[chat_idx as usize];
                    if seen.insert(format!("passage:{chat}")) {
                        matches.push(json!({"kind":"passage","source_chat":chat}));
                    }
                }
            }
        }
        matches
    }

    pub(super) fn remembered(&self) -> std::collections::BTreeMap<String, usize> {
        self.accounts
            .iter()
            .map(|(account, memory)| (account.clone(), memory.fragments.len()))
            .collect()
    }
}

fn collect_strings<'a>(value: &'a Value, strings: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => strings.push(text),
        Value::Array(rows) => {
            for row in rows {
                collect_strings(row, strings);
            }
        }
        Value::Object(map) => {
            for value in map.values() {
                collect_strings(value, strings);
            }
        }
        _ => {}
    }
}
