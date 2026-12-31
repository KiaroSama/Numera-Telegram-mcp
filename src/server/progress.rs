//! Throttled (`<= 2/s`) MCP `notifications/progress` emitter carrying only
//! numeric progress/total and static stage labels.
use rmcp::{
    Peer, RoleServer,
    model::{ProgressNotificationParam, ProgressToken},
};
use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub(super) const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(500);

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

    /// Non-blocking synchronous bridge for transfer progress observers that run inside
    /// worker threads or `JoinSet` tasks. Emits only when the throttle window allows it.
    pub fn emit_nonblocking(
        &self,
        handle: &tokio::runtime::Handle,
        progress: f64,
        total: Option<f64>,
        stage: &'static str,
        force: bool,
    ) {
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
        let peer = self.peer.clone();
        handle.spawn(async move {
            let _ = peer.notify_progress(param).await;
        });
    }
}

tokio::task_local! {
    static CURRENT_PROGRESS: Option<ProgressReporter>;
}

/// Returns the active task-local `ProgressReporter`, if the caller supplied a progress token.
pub fn current_progress_reporter() -> Option<ProgressReporter> {
    CURRENT_PROGRESS.try_with(Clone::clone).ok().flatten()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn progress_task_local_and_noop_report() {
        assert!(current_progress_reporter().is_none());
        let out = with_progress_reporter(None, async {
            assert!(current_progress_reporter().is_none());
            report_progress(1.0, Some(2.0), "uploading", false).await;
            7
        })
        .await;
        assert_eq!(out, 7);
    }
}
