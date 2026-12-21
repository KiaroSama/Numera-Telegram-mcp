//! Startup repair for pre-existing durable ingress checkpoints holding stale
//! channels or zero-cursor non-empty entries that trigger `PERSISTENT_TIMESTAMP_EMPTY`.
use anyhow::{Context, Result};
use grammers_session::{types::UpdatesState, updates::MessageBoxes};
use numera_grammers_secret_chat::{
    ingress::EncryptedIngressStorage,
    storage::{SecretRecord, Storage},
};
use serde_json::Value;

const LEDGER_RECORD: &str = "ingress/journal-v1";

pub(super) fn repair_ingress_checkpoint(
    store: &mut EncryptedIngressStorage,
    include_channels: bool,
) -> Result<()> {
    let Some(mut state) = store.load()? else {
        return Ok(());
    };
    let Some(raw_ledger) = state.private_records.get(LEDGER_RECORD) else {
        return Ok(());
    };
    let mut ledger: Value = serde_json::from_slice(raw_ledger.as_bytes())
        .context("Cannot decode secret-chat ingress ledger")?;
    if ledger["paused"].as_bool().unwrap_or(true)
        || !ledger["batches"].as_array().is_some_and(Vec::is_empty)
        || !ledger
            .get("inputs")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    {
        return Ok(());
    }
    let Some(checkpoint_value) = ledger.get("checkpoint").filter(|value| !value.is_null()) else {
        return Ok(());
    };
    let checkpoint: SecretRecord = serde_json::from_value(checkpoint_value.clone())
        .context("Cannot decode secret-chat ingress checkpoint record")?;
    let machine = MessageBoxes::from_durable_checkpoint(checkpoint.as_bytes())
        .context("Cannot decode secret-chat ingress checkpoint")?;
    let current = machine.session_state();
    let reset_pristine = current.pts == 0
        && current.qts == 0
        && (!machine.is_empty() || current.date != 0 || current.seq != 0);
    let strip_channels = !include_channels && !current.channels.is_empty();
    if !reset_pristine && !strip_channels {
        return Ok(());
    }
    let next = if reset_pristine {
        UpdatesState::default()
    } else {
        super::secret_baseline_state(current, include_channels)
    };
    let rebuilt = MessageBoxes::load(next)
        .durable_checkpoint()
        .context("Cannot encode repaired secret-chat ingress checkpoint")?;
    ledger["checkpoint"] = serde_json::to_value(SecretRecord::new(rebuilt))
        .context("Cannot serialize repaired secret-chat ingress checkpoint")?;
    let encoded =
        serde_json::to_vec(&ledger).context("Cannot encode repaired secret-chat ingress ledger")?;
    state
        .private_records
        .insert(LEDGER_RECORD.into(), SecretRecord::new(encoded));
    store
        .commit(&state)
        .context("Cannot commit repaired secret-chat ingress checkpoint")?;
    tracing::info!(
        operation = "secret_checkpoint_repaired",
        "Repaired persisted secret-chat ingress checkpoint"
    );
    Ok(())
}
