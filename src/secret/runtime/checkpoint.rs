//! Startup repair for pre-existing durable ingress checkpoints holding stale
//! channels, zero-cursor non-empty entries, or stuck cloud-only staged inputs
//! that trigger `PERSISTENT_TIMESTAMP_EMPTY`.
use anyhow::{Context, Result};
use grammers_session::{
    types::UpdatesState,
    updates::{MessageBoxes, UpdatesLike, durable},
};
use grammers_tl_types as tl;
use numera_grammers_secret_chat::{
    ingress::{EncryptedIngressStorage, IngressBatch},
    storage::{SecretRecord, Storage},
};
use serde_json::Value;

pub(super) const LEDGER_RECORD: &str = "ingress/journal-v1";

fn is_secret_update(update: &tl::enums::Update) -> bool {
    matches!(
        update,
        tl::enums::Update::Encryption(_)
            | tl::enums::Update::NewEncryptedMessage(_)
            | tl::enums::Update::EncryptedChatTyping(_)
            | tl::enums::Update::EncryptedMessagesRead(_)
    )
}

fn updates_has_secret(updates: &tl::enums::Updates) -> bool {
    match updates {
        tl::enums::Updates::UpdateShort(short) => is_secret_update(&short.update),
        tl::enums::Updates::Combined(combined) => combined.updates.iter().any(is_secret_update),
        tl::enums::Updates::Updates(batch) => batch.updates.iter().any(is_secret_update),
        _ => false,
    }
}

fn updates_like_has_secret(value: &UpdatesLike) -> bool {
    match value {
        UpdatesLike::Updates(updates) => updates_has_secret(updates),
        UpdatesLike::Captured(captured) => updates_like_has_secret(&captured.update),
        UpdatesLike::ShortSentMessage { .. }
        | UpdatesLike::AffectedMessages(_)
        | UpdatesLike::AffectedChannelMessages { .. }
        | UpdatesLike::InvitedUsers(_)
        | UpdatesLike::ChatInviteJoinResult(_)
        | UpdatesLike::ConnectionClosed
        | UpdatesLike::MalformedUpdates => false,
    }
}

fn inputs_has_secret(inputs: &[Value]) -> bool {
    inputs.iter().any(|item| {
        let Some(envelope) = item.get("envelope") else {
            return true;
        };
        let Ok(record) = serde_json::from_value::<SecretRecord>(envelope.clone()) else {
            return true;
        };
        let Ok(live) = durable::decode_live(record.as_bytes()) else {
            return true;
        };
        updates_like_has_secret(&live)
    })
}

fn batches_has_secret(batches: &[Value]) -> bool {
    batches.iter().any(|item| {
        let Ok(batch) = serde_json::from_value::<IngressBatch>(item.clone()) else {
            return true;
        };
        let Ok((updates, _, _)) = batch.updates() else {
            return true;
        };
        updates.iter().any(|(update, _)| is_secret_update(update))
    })
}

pub(super) fn repair_ingress_checkpoint(
    store: &mut EncryptedIngressStorage,
    include_channels: bool,
    fallback_pts: i32,
) -> Result<()> {
    let Some(mut state) = store.load()? else {
        return Ok(());
    };
    let Some(raw_ledger) = state.private_records.get(LEDGER_RECORD) else {
        return Ok(());
    };
    let mut ledger: Value = serde_json::from_slice(raw_ledger.as_bytes())
        .context("Cannot decode secret-chat ingress ledger")?;
    if ledger["paused"].as_bool().unwrap_or(true) {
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
    let batches_slice = ledger.get("batches").and_then(Value::as_array);
    let inputs_slice = ledger.get("inputs").and_then(Value::as_array);
    let batches_empty = batches_slice.is_some_and(Vec::is_empty);
    let inputs_empty = inputs_slice.is_none_or(Vec::is_empty);
    let zero_cursor = current.pts == 0 && current.qts == 0;
    let missing_primary_pts = current.pts == 0 && current.qts > 0;
    let needs_zero_reset = zero_cursor
        && (!machine.is_empty()
            || current.date != 0
            || current.seq != 0
            || !batches_empty
            || !inputs_empty);

    let next = if needs_zero_reset {
        if !batches_empty || !inputs_empty {
            if batches_slice.is_none_or(|rows| batches_has_secret(rows))
                || inputs_slice.is_some_and(|rows| inputs_has_secret(rows))
            {
                return Ok(());
            }
            ledger["batches"] = serde_json::json!([]);
            ledger["inputs"] = serde_json::json!([]);
        }
        UpdatesState::default()
    } else if missing_primary_pts {
        let mut repaired = super::secret_baseline_state(current, include_channels);
        repaired.pts = fallback_pts.max(1);
        repaired.date = repaired.date.max(1);
        repaired
    } else {
        if !batches_empty || !inputs_empty || include_channels || current.channels.is_empty() {
            return Ok(());
        }
        super::secret_baseline_state(current, false)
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
