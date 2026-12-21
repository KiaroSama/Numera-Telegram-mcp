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

const LEDGER_RECORD: &str = "ingress/journal-v1";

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

#[cfg(test)]
pub(super) fn assert_checkpoint_repair_cases() {
    use super::{MAX_BYTES, session_binding};
    use numera_grammers_secret_chat::{custody::IngressLimits, ingress::DurableIngress};

    let seed_store = |state_data: UpdatesState, paused: bool, inputs: Vec<Value>| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("custody.v1.enc");
        let binding = session_binding(42, 2, &[7u8; 256]).unwrap();
        let mut store =
            EncryptedIngressStorage::open(&path, [9u8; 32], binding, MAX_BYTES).unwrap();
        let mut state = store.load().unwrap().unwrap();
        let qts = state_data.qts;
        let raw = MessageBoxes::load(state_data).durable_checkpoint().unwrap();
        let ledger = serde_json::json!({
            "version": 1,
            "checkpoint": SecretRecord::new(raw),
            "receipt_frontier": qts,
            "next_id": inputs.len() as u64 + 1,
            "batches": [],
            "inputs": inputs,
            "paused": paused,
        });
        state.private_records.insert(
            LEDGER_RECORD.into(),
            SecretRecord::new(serde_json::to_vec(&ledger).unwrap()),
        );
        store.commit(&state).unwrap();
        (dir, store)
    };
    let load_ledger = |store: &EncryptedIngressStorage| -> Value {
        let state = store.load().unwrap().unwrap();
        serde_json::from_slice(state.private_records[LEDGER_RECORD].as_bytes()).unwrap()
    };
    let load_checkpoint = |store: &EncryptedIngressStorage| -> MessageBoxes {
        let ledger = load_ledger(store);
        let record: SecretRecord = serde_json::from_value(ledger["checkpoint"].clone()).unwrap();
        MessageBoxes::from_durable_checkpoint(record.as_bytes()).unwrap()
    };
    let make_limits = || {
        let mut limits = IngressLimits::new(4096, MAX_BYTES, 30.0 * 86400.0).unwrap();
        limits.batch_bytes = 4 * 1024 * 1024;
        limits
    };
    let staged_input = |id: u64, live: &UpdatesLike| -> Value {
        let raw = durable::encode_live(live).unwrap();
        serde_json::json!({
            "id": id,
            "envelope": SecretRecord::new(raw),
            "created_ms": 1_700_000_000_000u64,
        })
    };

    // Case 1: pts=0, qts=0, date=0 with stale channel -> reset to pristine empty.
    let zero_with_channel = UpdatesState {
        pts: 0,
        qts: 0,
        date: 0,
        seq: 0,
        channels: vec![grammers_session::types::ChannelState { id: 99, pts: 5 }],
    };
    let (_d1, mut s1) = seed_store(zero_with_channel.clone(), false, vec![]);
    repair_ingress_checkpoint(&mut s1, false, 0).unwrap();
    let m1 = load_checkpoint(&s1);
    assert!(m1.is_empty());
    let st1 = m1.session_state();
    assert_eq!((st1.pts, st1.qts, st1.date, st1.seq), (0, 0, 0, 0));
    assert!(st1.channels.is_empty());
    let _i1 = DurableIngress::new(s1, make_limits()).unwrap();

    // Case 2: pts=50, qts=3, date=100, seq=2 with stale channel -> strip channels, keep counters.
    let live_with_channel = UpdatesState {
        pts: 50,
        qts: 3,
        date: 100,
        seq: 2,
        channels: vec![grammers_session::types::ChannelState { id: 99, pts: 5 }],
    };
    let (_d2, mut s2) = seed_store(live_with_channel.clone(), false, vec![]);
    repair_ingress_checkpoint(&mut s2, false, 0).unwrap();
    let st2 = load_checkpoint(&s2).session_state();
    assert_eq!((st2.pts, st2.qts, st2.date, st2.seq), (50, 3, 100, 2));
    assert!(st2.channels.is_empty());
    let _i2 = DurableIngress::new(s2, make_limits()).unwrap();

    // Case 3: include_channels=true -> preserve channels.
    let (_d3, mut s3) = seed_store(live_with_channel, false, vec![]);
    repair_ingress_checkpoint(&mut s3, true, 0).unwrap();
    let st3 = load_checkpoint(&s3).session_state();
    assert_eq!(st3.channels.len(), 1);
    assert_eq!((st3.pts, st3.qts, st3.date, st3.seq), (50, 3, 100, 2));

    // Case 4: paused=true -> leave checkpoint untouched.
    let (_d4, mut s4) = seed_store(zero_with_channel.clone(), true, vec![]);
    repair_ingress_checkpoint(&mut s4, false, 0).unwrap();
    let m4 = load_checkpoint(&s4);
    assert!(!m4.is_empty());
    assert_eq!(m4.session_state().channels.len(), 1);

    // Case 5: pts=0, qts=0, date=0 with cloud-only stuck inputs and an existing
    // secret chat -> clear inputs, reset checkpoint, and keep state.chats intact.
    let cloud_updates = UpdatesLike::Updates(tl::enums::Updates::Updates(tl::types::Updates {
        updates: vec![tl::enums::Update::NewMessage(tl::types::UpdateNewMessage {
            message: tl::enums::Message::Empty(tl::types::MessageEmpty {
                id: 1,
                peer_id: None,
            }),
            pts: 1,
            pts_count: 1,
        })],
        users: vec![],
        chats: vec![],
        date: 1_700_000_000,
        seq: 0,
    }));
    let (_d5, mut s5) = seed_store(
        zero_with_channel.clone(),
        false,
        vec![
            staged_input(1, &UpdatesLike::ConnectionClosed),
            staged_input(2, &cloud_updates),
        ],
    );
    let mut state5 = s5.load().unwrap().unwrap();
    state5.chats.insert(
        777,
        numera_grammers_secret_chat::chat::Chat::for_role(777, 123, 456, true),
    );
    s5.commit(&state5).unwrap();
    repair_ingress_checkpoint(&mut s5, false, 0).unwrap();
    let after5 = s5.load().unwrap().unwrap();
    assert_eq!(after5.chats.len(), 1);
    assert!(after5.chats.contains_key(&777));
    let l5 = load_ledger(&s5);
    assert!(l5["inputs"].as_array().unwrap().is_empty());
    assert!(load_checkpoint(&s5).is_empty());
    let _i5 = DurableIngress::new(s5, make_limits()).unwrap();

    // Case 6: pts=0, qts=0, date=0 with secret update in inputs -> fail closed, untouched.
    let secret_update = UpdatesLike::Updates(tl::enums::Updates::Updates(tl::types::Updates {
        updates: vec![tl::enums::Update::Encryption(tl::types::UpdateEncryption {
            chat: tl::enums::EncryptedChat::Empty(tl::types::EncryptedChatEmpty { id: 7 }),
            date: 1_700_000_000,
        })],
        users: vec![],
        chats: vec![],
        date: 1_700_000_000,
        seq: 0,
    }));
    let (_d6, mut s6) = seed_store(
        zero_with_channel,
        false,
        vec![staged_input(1, &secret_update)],
    );
    repair_ingress_checkpoint(&mut s6, false, 0).unwrap();
    let l6 = load_ledger(&s6);
    assert_eq!(l6["inputs"].as_array().unwrap().len(), 1);
    assert!(!load_checkpoint(&s6).is_empty());

    // Case 7: missing primary pts (pts=0) with live secondary qts > 0, existing
    // secret chat, pending encrypted batch, and staged cloud input -> repair pts
    // and strip channels while keeping chats, batches, inputs, and qts frontier intact.
    let live_qts_no_pts = UpdatesState {
        pts: 0,
        qts: 427_181_692,
        date: 1_797_853_342,
        seq: 0,
        channels: vec![grammers_session::types::ChannelState { id: 99, pts: 5 }],
    };
    let enc_output = (
        vec![(
            tl::enums::Update::NewEncryptedMessage(tl::types::UpdateNewEncryptedMessage {
                message: tl::enums::EncryptedMessage::Service(tl::types::EncryptedMessageService {
                    random_id: 99,
                    chat_id: 1_691_748_547,
                    date: 1_797_853_342,
                    bytes: vec![1, 2, 3],
                }),
                qts: 427_181_692,
            }),
            grammers_session::updates::State {
                date: 1_797_853_342,
                seq: 0,
                message_box: Some(grammers_session::updates::MessageBox::Secondary {
                    qts: 427_181_692,
                }),
            },
        )],
        vec![],
        vec![],
    );
    let make_case7_store = |fallback_pts: i32| {
        let (_dir, mut store) = seed_store(
            live_qts_no_pts.clone(),
            false,
            vec![staged_input(2, &cloud_updates)],
        );
        let mut st = store.load().unwrap().unwrap();
        st.chats.insert(
            1_691_748_547,
            numera_grammers_secret_chat::chat::Chat::for_role(1_691_748_547, 123, 456, true),
        );
        let mut ledger: Value =
            serde_json::from_slice(st.private_records[LEDGER_RECORD].as_bytes()).unwrap();
        let cp_raw = ledger["checkpoint"].clone();
        ledger["receipt_frontier"] = serde_json::json!(427_181_692);
        ledger["next_id"] = serde_json::json!(3);
        ledger["batches"] = serde_json::json!([{
            "id": 1u64,
            "identity": "0".repeat(64),
            "kind": "live",
            "envelope": SecretRecord::new(vec![1]),
            "request": SecretRecord::new(vec![]),
            "before": cp_raw.clone(),
            "after": cp_raw,
            "output": SecretRecord::new(durable::encode_output(&enc_output).unwrap()),
            "cursor": 0usize,
            "applied": [],
            "created_ms": 1_700_000_000_000u64,
        }]);
        st.private_records.insert(
            LEDGER_RECORD.into(),
            SecretRecord::new(serde_json::to_vec(&ledger).unwrap()),
        );
        store.commit(&st).unwrap();
        repair_ingress_checkpoint(&mut store, false, fallback_pts).unwrap();
        (_dir, store)
    };

    let (_d7a, s7a) = make_case7_store(0);
    let after7a = s7a.load().unwrap().unwrap();
    assert_eq!(after7a.chats.len(), 1);
    assert!(after7a.chats.contains_key(&1_691_748_547));
    let l7a = load_ledger(&s7a);
    assert_eq!(l7a["batches"].as_array().unwrap().len(), 1);
    assert_eq!(l7a["inputs"].as_array().unwrap().len(), 1);
    assert_eq!(l7a["receipt_frontier"].as_i64(), Some(427_181_692));
    let st7a = load_checkpoint(&s7a).session_state();
    assert_eq!(
        (st7a.pts, st7a.qts, st7a.date, st7a.seq),
        (1, 427_181_692, 1_797_853_342, 0)
    );
    assert!(st7a.channels.is_empty());
    let i7a = DurableIngress::new(s7a, make_limits()).unwrap();
    let gd7a = MessageBoxes::from_durable_checkpoint(&i7a.checkpoint().unwrap())
        .unwrap()
        .get_difference()
        .expect("repaired checkpoint should request account difference");
    assert_eq!(
        (gd7a.pts, gd7a.qts, gd7a.date),
        (1, 427_181_692, 1_797_853_342)
    );

    let (_d7b, s7b) = make_case7_store(42);
    let st7b = load_checkpoint(&s7b).session_state();
    assert_eq!(st7b.pts, 42);
    assert_eq!(st7b.qts, 427_181_692);
    assert!(st7b.channels.is_empty());
}
