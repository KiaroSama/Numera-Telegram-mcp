use super::history::{message_date, message_id};
use serde_json::Value;
use std::collections::HashSet;

pub(super) fn eligible(row: &Value) -> bool {
    row.is_object()
        && row.get("can_be_saved").is_none_or(|v| v == true)
        && row
            .get("self_destructs_after_seconds")
            .is_none_or(|v| v.as_u64() == Some(0))
        && row.get("expired").is_none_or(|v| v == false)
        && row.get("expires_at").is_none_or(Value::is_null)
}

fn row_seq_no(row: &Value) -> Option<i64> {
    row.get("seq_no").and_then(Value::as_i64)
}

fn sort_direction_by_seq_no(rows: &mut [Value], outgoing: bool) {
    let mut keys: Vec<(usize, i64)> = Vec::new();
    let mut is_sorted = true;
    let mut prev_seq = i64::MIN;
    for (idx, row) in rows.iter().enumerate() {
        if row["is_outgoing"].as_bool() == Some(outgoing)
            && let Some(seq) = row_seq_no(row)
        {
            if seq < prev_seq {
                is_sorted = false;
            }
            prev_seq = seq;
            keys.push((idx, seq));
        }
    }
    if keys.len() < 2 || is_sorted {
        return;
    }
    let mut moved: Vec<(i64, Value)> = keys
        .iter()
        .map(|&(idx, seq)| (seq, std::mem::take(&mut rows[idx])))
        .collect();
    moved.sort_by_key(|(seq, _)| *seq);
    for ((idx, _), (_, item)) in keys.into_iter().zip(moved) {
        rows[idx] = item;
    }
}

pub(super) fn retain_history(rows: &mut Vec<Value>) {
    // Existing native rows precede imported receipts and keep their persisted contents.
    let mut seen = HashSet::new();
    rows.retain(|row| eligible(row) && message_id(row).is_none_or(|id| seen.insert(id)));
    rows.sort_by_cached_key(|row| (message_date(row), row_seq_no(row).unwrap_or(i64::MAX)));
    sort_direction_by_seq_no(rows, false);
    sort_direction_by_seq_no(rows, true);
    rows.drain(..rows.len().saturating_sub(500));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn retains_history_in_strict_ascending_seq_no_order_per_direction() {
        let mut rows = vec![
            json!({"message_id": 103, "is_outgoing": false, "seq_no": 6, "date": "2026-12-27T00:00:01Z", "text": "third"}),
            json!({"message_id": 101, "is_outgoing": false, "seq_no": 2, "date": "2026-12-27T00:00:03Z", "text": "first"}),
            json!({"message_id": 202, "is_outgoing": true, "seq_no": 5, "date": "2026-12-27T00:00:02Z", "text": "out2"}),
            json!({"message_id": 102, "is_outgoing": false, "seq_no": 4, "date": "2026-12-27T00:00:02Z", "text": "second"}),
            json!({"message_id": 201, "is_outgoing": true, "seq_no": 3, "date": "2026-12-27T00:00:02Z", "text": "out1"}),
        ];
        retain_history(&mut rows);
        let inc_seqs: Vec<_> = rows
            .iter()
            .filter(|r| r["is_outgoing"] == false)
            .map(|r| r["seq_no"].as_i64().unwrap())
            .collect();
        let out_seqs: Vec<_> = rows
            .iter()
            .filter(|r| r["is_outgoing"] == true)
            .map(|r| r["seq_no"].as_i64().unwrap())
            .collect();
        assert_eq!(inc_seqs, vec![2, 4, 6]);
        assert_eq!(out_seqs, vec![3, 5]);
    }
}
