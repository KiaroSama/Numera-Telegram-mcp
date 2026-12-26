//! Native secret-chat geo/venue/contact senders and ordered sequential batch sends.
use super::{
    SecretRuntime,
    arguments::{integer, required_int, string},
};
use crate::secret::history::{apply_delivery_meta, row_with_kind};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

fn require_coord(args: &Value, key: &str, min: f64, max: f64) -> Result<f64> {
    let val = args
        .get(key)
        .and_then(Value::as_f64)
        .with_context(|| format!("{key} must be a finite number"))?;
    ensure!(
        val.is_finite() && (min..=max).contains(&val),
        "{key} must be between {min} and {max}"
    );
    Ok(val)
}

impl SecretRuntime {
    pub(super) async fn send_location(&self, id: i32, args: &Value) -> Result<Value> {
        let lat = require_coord(args, "lat", -90.0, 90.0)?;
        let long = require_coord(args, "long", -180.0, 180.0)?;
        let reply_to = integer(args, "reply_to_message_id");
        self.status(id)?;
        let sent_id = self.manager.send_geo_point(id, lat, long, reply_to).await?;
        Ok(self.record_structured_sent(
            id,
            sent_id,
            "geo_point",
            "geo",
            json!({"lat": lat, "long": long}),
            reply_to,
        ))
    }

    pub(super) async fn send_venue(&self, id: i32, args: &Value) -> Result<Value> {
        let lat = require_coord(args, "lat", -90.0, 90.0)?;
        let long = require_coord(args, "long", -180.0, 180.0)?;
        let title = string(args, "title")?;
        let address = string(args, "address")?;
        let provider = args["provider"].as_str().unwrap_or_default();
        let venue_id = args["venue_id"].as_str().unwrap_or_default();
        let reply_to = integer(args, "reply_to_message_id");
        self.status(id)?;
        let sent_id = self
            .manager
            .send_venue(id, lat, long, title, address, provider, venue_id, reply_to)
            .await?;
        Ok(self.record_structured_sent(
            id,
            sent_id,
            "venue",
            "venue",
            json!({
                "lat": lat,
                "long": long,
                "title": title,
                "address": address,
                "provider": provider,
                "venue_id": venue_id,
            }),
            reply_to,
        ))
    }

    pub(super) async fn send_contact(&self, id: i32, args: &Value) -> Result<Value> {
        let phone = string(args, "phone_number")?;
        let first_name = string(args, "first_name")?;
        let last_name = args["last_name"].as_str().unwrap_or_default();
        let user_id = i32::try_from(integer(args, "user_id").unwrap_or(0))
            .context("user_id must fit in a 32-bit integer")?;
        let reply_to = integer(args, "reply_to_message_id");
        self.status(id)?;
        let sent_id = self
            .manager
            .send_contact(id, phone, first_name, last_name, user_id, reply_to)
            .await?;
        Ok(self.record_structured_sent(
            id,
            sent_id,
            "contact",
            "contact",
            json!({
                "phone_number": phone,
                "first_name": first_name,
                "last_name": last_name,
                "user_id": user_id,
            }),
            reply_to,
        ))
    }

    fn record_structured_sent(
        &self,
        id: i32,
        random_id: i64,
        kind: &str,
        field: &str,
        payload: Value,
        reply_to: Option<i64>,
    ) -> Value {
        let mut result = json!({
            "chat_id": id,
            "message_id": random_id,
            "message_id_str": random_id.to_string(),
            "type": kind,
            field: payload.clone(),
        });
        if let Some(reply_id) = reply_to {
            result["reply_to_message_id"] = json!(reply_id);
            result["reply_to_message_id_str"] = json!(reply_id.to_string());
        }
        let saved = (|| -> Result<()> {
            if self.manager.status(id)?.ttl == 0 {
                let mut row = row_with_kind(random_id, true, "", 0, Some(kind));
                row["has_encrypted_file"] = json!(false);
                row["can_download"] = json!(false);
                row[field] = payload;
                if let Some(reply_id) = reply_to {
                    row["reply_to_message_id"] = json!(reply_id);
                    row["reply_to_message_id_str"] = json!(reply_id.to_string());
                }
                let seq = self.history.next_outgoing_seq(id)?;
                row["seq_no"] = json!(seq);
                apply_delivery_meta(&mut row, None, None);
                self.history.append_stored(id, row.clone(), None)?;
                self.history.archive_row(&self.state, id, &row)?;
            }
            Ok(())
        })();
        if saved.is_err() {
            result["history_warning"] =
                json!("Telegram confirmed the send, but local history could not be saved");
        }
        result
    }

    /// Execute 1..=50 secret-chat send items strictly sequentially under the runtime
    /// mutations lock so arrival order is preserved on Official Telegram clients.
    pub(super) async fn send_batch(&self, id: i32, args: &Value) -> Result<Value> {
        let items = args["items"]
            .as_array()
            .context("items must be a non-empty array")?;
        ensure!(
            !items.is_empty() && items.len() <= 50,
            "items must contain between 1 and 50 entries"
        );
        let stop_on_error = args["stop_on_error"].as_bool().unwrap_or(true);
        let group_media = args["group_media"].as_bool().unwrap_or(false);
        let shared_group = integer(args, "grouped_id").or_else(|| {
            group_media.then(|| {
                let bytes: [u8; 8] = rand::random();
                i64::from_le_bytes(bytes).abs().max(1)
            })
        });
        let mut results = Vec::with_capacity(items.len());
        let mut sent = 0usize;
        let mut failed = 0usize;
        for (index, item) in items.iter().enumerate() {
            let mut item_args = item.clone();
            let Some(obj) = item_args.as_object_mut() else {
                bail!("Batch item {index} must be an object");
            };
            obj.insert("chat_id".into(), json!(id));
            let kind = obj
                .get("action")
                .or_else(|| obj.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("message")
                .to_owned();
            if kind == "media"
                && let Some(group) = shared_group
                && !obj.contains_key("grouped_id")
            {
                obj.insert("grouped_id".into(), json!(group));
            }
            let outcome = match kind.as_str() {
                "message" | "text" => self.send(id, "send_secret_message", &item_args).await,
                "media" => self.send(id, "send_secret_media", &item_args).await,
                "external_document" | "sticker" => {
                    self.send_external_document(id, &item_args).await
                }
                "location" | "geo_point" => self.send_location(id, &item_args).await,
                "venue" => self.send_venue(id, &item_args).await,
                "contact" => self.send_contact(id, &item_args).await,
                other => Err(anyhow::anyhow!("Unsupported batch item action: {other}")),
            };
            match outcome {
                Ok(value) => {
                    sent += 1;
                    results.push(json!({"index": index, "ok": true, "result": value}));
                }
                Err(error) => {
                    failed += 1;
                    results.push(json!({"index": index, "ok": false, "error": error.to_string()}));
                    if stop_on_error {
                        break;
                    }
                }
            }
        }
        let _ = required_int(&json!({"chat_id": id}), "chat_id");
        Ok(json!({
            "chat_id": id,
            "total": items.len(),
            "sent": sent,
            "failed": failed,
            "grouped_id": shared_group,
            "results": results,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_geo_coordinate_bounds() {
        assert_eq!(
            require_coord(&json!({"lat": 35.6892}), "lat", -90.0, 90.0).ok(),
            Some(35.6892)
        );
        assert!(require_coord(&json!({"lat": 91.0}), "lat", -90.0, 90.0).is_err());
        assert!(require_coord(&json!({"long": -181.0}), "long", -180.0, 180.0).is_err());
        assert!(require_coord(&json!({"lat": "bad"}), "lat", -90.0, 90.0).is_err());
    }
}
