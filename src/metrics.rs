//! Lock-free numeric runtime counters exposed via `health --json` and `/health`.
//!
//! Strictly contains `AtomicU64` counters — never user text, peer IDs, paths, or credentials.

use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};

static FLOOD_WAITS: AtomicU64 = AtomicU64::new(0);
static FILE_MIGRATIONS: AtomicU64 = AtomicU64::new(0);
static UPDATE_RETRIES: AtomicU64 = AtomicU64::new(0);
static INGRESS_DEFERRALS: AtomicU64 = AtomicU64::new(0);
static APPROVAL_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
static ACTIVE_TRANSFERS: AtomicU64 = AtomicU64::new(0);

pub fn inc_flood_waits() {
    FLOOD_WAITS.fetch_add(1, Ordering::Relaxed);
}

pub fn inc_file_migrations() {
    FILE_MIGRATIONS.fetch_add(1, Ordering::Relaxed);
}

pub fn inc_update_retries() {
    UPDATE_RETRIES.fetch_add(1, Ordering::Relaxed);
}

pub fn inc_ingress_deferrals() {
    INGRESS_DEFERRALS.fetch_add(1, Ordering::Relaxed);
}

pub fn inc_approval_timeouts() {
    APPROVAL_TIMEOUTS.fetch_add(1, Ordering::Relaxed);
}

pub fn transfer_started() {
    ACTIVE_TRANSFERS.fetch_add(1, Ordering::Relaxed);
}

pub fn transfer_finished() {
    let _ = ACTIVE_TRANSFERS.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
        Some(v.saturating_sub(1))
    });
}

/// Returns a point-in-time snapshot of non-sensitive numeric runtime counters.
pub fn snapshot() -> Value {
    json!({
        "flood_waits": FLOOD_WAITS.load(Ordering::Relaxed),
        "file_migrations": FILE_MIGRATIONS.load(Ordering::Relaxed),
        "update_retries": UPDATE_RETRIES.load(Ordering::Relaxed),
        "ingress_deferrals": INGRESS_DEFERRALS.load(Ordering::Relaxed),
        "approval_timeouts": APPROVAL_TIMEOUTS.load(Ordering::Relaxed),
        "active_transfers": ACTIVE_TRANSFERS.load(Ordering::Relaxed),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_contains_only_numeric_counters_and_saturates_transfers() {
        transfer_finished();
        let before = snapshot();
        assert!(before["active_transfers"].is_u64());
        inc_flood_waits();
        inc_file_migrations();
        inc_update_retries();
        inc_ingress_deferrals();
        inc_approval_timeouts();
        transfer_started();
        let after = snapshot();
        assert!(after["flood_waits"].as_u64() >= before["flood_waits"].as_u64());
        assert!(after["active_transfers"].as_u64() >= Some(1));
        transfer_finished();
    }
}
