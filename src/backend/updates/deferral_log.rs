//! Rate-limits repeated non-fatal secret-chat ingress deferral warnings per `(account, reason)`.

use numera_grammers_secret_chat::error::Error as SecretError;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub(super) const DEFERRAL_WARN_COOLDOWN: Duration = Duration::from_secs(300);
const MAX_TRACKED_KEYS: usize = 256;

pub(super) fn secret_deferral_reason(cause: &SecretError) -> &'static str {
    match cause {
        SecretError::Paused => "paused",
        SecretError::Capacity => "capacity",
        SecretError::Transport => "transport",
        SecretError::ChatNotReady { .. } => "chat_not_ready",
        SecretError::SendPending { .. } => "send_pending",
        _ => "other",
    }
}

pub(super) struct ReplayDeferralLogGate {
    cooldown: Duration,
    last_warned: HashMap<(String, &'static str), Instant>,
}

impl Default for ReplayDeferralLogGate {
    fn default() -> Self {
        Self::new(DEFERRAL_WARN_COOLDOWN)
    }
}

impl ReplayDeferralLogGate {
    pub(super) fn new(cooldown: Duration) -> Self {
        Self {
            cooldown,
            last_warned: HashMap::new(),
        }
    }

    pub(super) fn should_warn(
        &mut self,
        account: &str,
        reason: &'static str,
        now: Instant,
    ) -> bool {
        if let Some(previous) = self.last_warned.get_mut(&(account.to_owned(), reason)) {
            if now.saturating_duration_since(*previous) < self.cooldown {
                return false;
            }
            *previous = now;
            return true;
        }
        if self.last_warned.len() >= MAX_TRACKED_KEYS {
            self.last_warned
                .retain(|_, ts| now.saturating_duration_since(*ts) < self.cooldown);
            if self.last_warned.len() >= MAX_TRACKED_KEYS {
                self.last_warned.clear();
            }
        }
        self.last_warned.insert((account.to_owned(), reason), now);
        true
    }

    pub(super) fn clear_account(&mut self, account: &str) {
        self.last_warned.retain(|(key, _), _| key != account);
    }
}
