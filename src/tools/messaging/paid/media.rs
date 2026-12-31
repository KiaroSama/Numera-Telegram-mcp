use super::*;

fn extended_item_summary(index: usize, entry: &Value) -> Value {
    match kind(entry) {
        "messageExtendedMediaPreview" => {
            let is_video = entry.get("video_duration").is_some_and(|v| !v.is_null());
            json!({
                "index": index,
                "state": "locked_preview",
                "media_type": if is_video { "video" } else { "photo_or_media" },
                "width": entry["w"],
                "height": entry["h"],
                "video_duration": entry["video_duration"],
                "has_thumb": entry.get("thumb").is_some_and(|v| !v.is_null()),
                "downloadable": false,
            })
        }
        "messageExtendedMedia" => {
            let inner = &entry["media"];
            let media_type = match kind(inner) {
                "messageMediaPhoto" => "photo",
                "messageMediaDocument" => "document",
                _ => "other",
            };
            json!({
                "index": index,
                "state": "unlocked",
                "media_type": media_type,
                "size": declared_size(inner),
                "mime_type": inner["document"]["mime_type"],
                "downloadable": inner.get("photo").is_some() || inner.get("document").is_some(),
            })
        }
        other => json!({
            "index": index,
            "state": "unknown",
            "constructor": other,
            "downloadable": false,
        }),
    }
}

pub(crate) fn paid_media_summary(media: &Value) -> Option<Value> {
    if kind(media) != "messageMediaPaidMedia" {
        return None;
    }
    let stars_amount = long_i64(&media["stars_amount"]).unwrap_or(0);
    let entries = media["extended_media"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let items: Vec<Value> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| extended_item_summary(i, e))
        .collect();
    let purchased = !items.is_empty() && items.iter().all(|i| i["state"] == "unlocked");
    Some(json!({
        "is_paid_media": true,
        "stars_amount": stars_amount,
        "purchased": purchased,
        "item_count": items.len(),
        "items": items,
    }))
}

pub(crate) fn unwrap_paid_media(media: Value, mid: i64, a: &Value) -> Result<Value> {
    if kind(&media) != "messageMediaPaidMedia" {
        return Ok(media);
    }
    let stars = long_i64(&media["stars_amount"]).unwrap_or(0);
    let entries = media["extended_media"]
        .as_array()
        .context("Paid media contains no items")?;
    ensure!(
        !entries.is_empty() && entries.iter().all(|e| kind(e) == "messageExtendedMedia"),
        "This message contains paid media ({stars} Stars) that has not been purchased yet. Inspect with inspect_paid_media and purchase with buy_paid_media before downloading."
    );
    let idx = if a.get("media_index").is_some_and(|v| !v.is_null()) {
        let index = args::integer(a, "media_index", -1)?;
        ensure!(
            index >= 0 && (index as usize) < entries.len(),
            "media_index {index} is out of range ({} items)",
            entries.len()
        );
        index as usize
    } else {
        ensure!(
            entries.len() == 1,
            "Specify media_index (0..{}) to select one item from this paid media message",
            entries.len()
        );
        0
    };
    Ok(with_media_filename(&entries[idx]["media"], mid, idx))
}

pub(super) async fn inspect_paid_media(api: &dyn Telegram, a: &Value) -> Result<Value> {
    let include_balance = args::boolean(a, "include_balance", false)?;
    let (p, mid, target_label) = resolve_message_target(api, a).await?;
    let message = fetch(api, &p, mid).await?;
    let media = &message["media"];
    let mut out = if let Some(summary) = paid_media_summary(media) {
        let mut obj = summary;
        obj["chat"] = target_label;
        obj["message_id"] = json!(mid);
        obj
    } else {
        json!({
            "chat": target_label,
            "message_id": mid,
            "is_paid_media": false,
            "media_type": kind(media),
        })
    };
    if include_balance {
        out["stars_balance"] = stars_balance(api).await?;
    }
    out["untrusted_content"] = json!(true);
    Ok(out)
}

fn find_extended_in_updates(value: &Value, mid: i64) -> Option<Vec<Value>> {
    let updates = value["updates"].as_array()?;
    for u in updates {
        if kind(u) == "updateMessageExtendedMedia"
            && u["msg_id"].as_i64() == Some(mid)
            && let Some(items) = u["extended_media"].as_array()
        {
            return Some(items.clone());
        }
    }
    None
}

fn invoice_stars_total(form: &Value) -> Result<i64> {
    ensure!(
        kind(form) == "payments.paymentFormStars",
        "Payment form is not a Telegram Stars form"
    );
    if let Some(currency) = form["invoice"]["currency"].as_str() {
        ensure!(
            currency == "XTR",
            "Expected XTR currency on Stars payment form, got {currency}"
        );
    }
    let prices = form["invoice"]["prices"]
        .as_array()
        .context("Stars payment form invoice is missing prices")?;
    let mut total: i64 = 0;
    for item in prices {
        let amt = long_i64(&item["amount"]).context("Invalid Stars price amount in invoice")?;
        ensure!(amt >= 0, "Negative Stars price amount in invoice");
        total = total
            .checked_add(amt)
            .context("Stars invoice total overflowed")?;
    }
    Ok(total)
}

fn with_media_filename(media: &Value, mid: i64, index: usize) -> Value {
    if media.get("photo").is_some() {
        return media.clone();
    }
    let Some(doc) = media.get("document") else {
        return media.clone();
    };
    let has_name = doc["attributes"]
        .as_array()
        .is_some_and(|list| list.iter().any(|a| a["file_name"].as_str().is_some()));
    if has_name {
        return media.clone();
    }
    let ext =
        crate::media_prep::mime_to_extension(doc["mime_type"].as_str().unwrap_or(""), false, false);
    let mut wrapped = media.clone();
    let mut attrs = doc["attributes"].as_array().cloned().unwrap_or_default();
    attrs.push(json!({
        "_": "documentAttributeFilename",
        "file_name": format!("paid-media-{mid}-{index}.{ext}")
    }));
    wrapped["document"]["attributes"] = json!(attrs);
    wrapped
}

async fn download_unlocked_items(
    api: &dyn Telegram,
    state: &State,
    mid: i64,
    entries: &[Value],
    a: &Value,
) -> Result<Vec<Value>> {
    let cap = args::integer(a, "max_bytes", 50 * 1024 * 1024)?;
    ensure!(
        cap > 0 && cap <= 512 * 1024 * 1024,
        "max_bytes must be between 1 and 512 MiB"
    );
    let selected: Vec<usize> = if a.get("media_index").is_some_and(|v| !v.is_null()) {
        let idx = args::integer(a, "media_index", -1)?;
        ensure!(
            idx >= 0 && (idx as usize) < entries.len(),
            "media_index {idx} is out of range ({} items)",
            entries.len()
        );
        vec![idx as usize]
    } else {
        (0..entries.len()).collect()
    };
    let raw_path = a
        .get("file_path")
        .filter(|v| !v.is_null())
        .and_then(Value::as_str);
    if selected.len() > 1
        && let Some(path) = raw_path.filter(|s| !s.is_empty())
    {
        let resolved =
            state.resolve_file(std::path::Path::new(path), crate::state::FileAccess::Write)?;
        ensure!(
            resolved.is_dir(),
            "Pass a directory for file_path or select media_index when downloading multiple paid media items"
        );
    }
    let mut downloads = Vec::with_capacity(selected.len());
    for idx in selected {
        let entry = &entries[idx];
        ensure!(
            kind(entry) == "messageExtendedMedia",
            "Paid media item {idx} is not unlocked yet"
        );
        let inner = with_media_filename(&entry["media"], mid, idx);
        if let Some(size) = declared_size(&inner) {
            ensure!(
                size <= cap as u64,
                "Paid media item {idx} exceeds max_bytes"
            );
        }
        let path = destination_in(state, raw_path, &inner, mid)?;
        let dl = api
            .download(download_location(&inner)?, &path, cap as u64)
            .await?;
        downloads.push(json!({"index": idx, "path": path, "download": dl}));
    }
    Ok(downloads)
}

pub async fn buy_with_state(api: &dyn Telegram, state: &State, a: &Value) -> Result<Value> {
    let download = args::boolean(a, "download", false)?;
    let max_stars = a
        .get("max_stars")
        .filter(|v| !v.is_null())
        .map(|v| {
            let n = v
                .as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                .context("max_stars must be an integer")?;
            ensure!(n > 0, "max_stars must be positive");
            Ok(n)
        })
        .transpose()?;
    let (p, mid, target_label) = resolve_message_target(api, a).await?;
    let message = fetch(api, &p, mid).await?;
    let media = &message["media"];
    ensure!(
        kind(media) == "messageMediaPaidMedia",
        "Target message does not contain Stars paid media"
    );
    let stars_amount = long_i64(&media["stars_amount"])
        .filter(|n| *n > 0)
        .context("Paid media message has an invalid stars_amount")?;
    let existing = media["extended_media"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let already_purchased =
        !existing.is_empty() && existing.iter().all(|e| kind(e) == "messageExtendedMedia");
    if already_purchased {
        let items: Vec<Value> = existing
            .iter()
            .enumerate()
            .map(|(i, e)| extended_item_summary(i, e))
            .collect();
        let mut out = json!({
            "chat": target_label,
            "message_id": mid,
            "already_purchased": true,
            "purchased": true,
            "stars_amount": stars_amount,
            "stars_charged": 0,
            "items": items,
            "untrusted_content": true,
        });
        if download {
            let files = download_unlocked_items(api, state, mid, &existing, a).await?;
            if let Some(first_path) = files.first().and_then(|f| f.get("path")).cloned() {
                out["path"] = first_path;
            }
            out["downloaded"] = json!(files);
        }
        return Ok(out);
    }
    if let Some(cap) = max_stars {
        ensure!(
            stars_amount <= cap,
            "Paid media costs {stars_amount} Stars, exceeding max_stars ({cap})"
        );
    }
    let invoice = json!({"_": "inputInvoiceMessage", "peer": p, "msg_id": mid});
    let form = api
        .invoke("payments.getPaymentForm", json!({"invoice": invoice}))
        .await?;
    let invoice_stars = invoice_stars_total(&form)?;
    if let Some(cap) = max_stars {
        ensure!(
            invoice_stars <= cap,
            "Stars invoice total ({invoice_stars}) exceeds max_stars ({cap})"
        );
    }
    ensure!(
        invoice_stars == stars_amount,
        "Stars invoice total ({invoice_stars}) did not match message price ({stars_amount})"
    );
    let form_id = long_i64(&form["form_id"]).context("Stars payment form is missing form_id")?;
    let payment = api
        .invoke(
            "payments.sendStarsForm",
            json!({"form_id": form_id.to_string(), "invoice": invoice}),
        )
        .await?;
    match kind(&payment) {
        "payments.paymentVerificationNeeded" => {
            bail!(
                "Telegram requires additional payment verification before completing this Stars purchase; no retry was issued: {}",
                payment["url"].as_str().unwrap_or("")
            );
        }
        "payments.paymentResult" => {}
        other => bail!(
            "Unexpected Stars payment response ({other}); inspect the message or stars balance before retrying"
        ),
    }
    let mut unlocked = find_extended_in_updates(&payment["updates"], mid).unwrap_or_default();
    if unlocked.is_empty()
        && let Ok(ext) = api
            .invoke("messages.getExtendedMedia", json!({"peer": p, "id": [mid]}))
            .await
        && let Some(items) = find_extended_in_updates(&ext, mid)
    {
        unlocked = items;
    }
    if unlocked.is_empty()
        && let Ok(refetched) = fetch(api, &p, mid).await
        && let Some(items) = refetched["media"]["extended_media"].as_array()
    {
        unlocked = items.clone();
    }
    let items: Vec<Value> = unlocked
        .iter()
        .enumerate()
        .map(|(i, e)| extended_item_summary(i, e))
        .collect();
    let mut out = json!({
        "chat": target_label,
        "message_id": mid,
        "already_purchased": false,
        "purchased": true,
        "stars_amount": stars_amount,
        "stars_charged": invoice_stars,
        "items": items,
        "untrusted_content": true,
    });
    if download {
        if unlocked.is_empty() || !unlocked.iter().all(|e| kind(e) == "messageExtendedMedia") {
            out["download_error"] = json!(
                "Stars payment succeeded, but unlocked media could not be retrieved yet; re-run inspect_paid_media or download_media"
            );
        } else {
            match download_unlocked_items(api, state, mid, &unlocked, a).await {
                Ok(files) => {
                    if let Some(first_path) = files.first().and_then(|f| f.get("path")).cloned() {
                        out["path"] = first_path;
                    }
                    out["downloaded"] = json!(files);
                }
                Err(error) => {
                    out["download_error"] = json!(error.to_string());
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_and_unwraps_paid_media_items_and_invoices() {
        let preview = json!({
            "_": "messageExtendedMediaPreview",
            "w": 640,
            "h": 480,
            "video_duration": 12,
            "thumb": {"_": "photoStrippedSize"}
        });
        let unlocked_photo = json!({
            "_": "messageExtendedMedia",
            "media": {"_": "messageMediaPhoto", "photo": {"_": "photo", "id": "1"}}
        });
        let unlocked_doc = json!({
            "_": "messageExtendedMedia",
            "media": {
                "_": "messageMediaDocument",
                "document": {
                    "_": "document",
                    "id": "2",
                    "mime_type": "video/mp4",
                    "size": 100,
                    "attributes": []
                }
            }
        });
        assert_eq!(
            extended_item_summary(0, &preview)["state"],
            "locked_preview"
        );
        assert_eq!(extended_item_summary(0, &preview)["media_type"], "video");
        assert_eq!(
            extended_item_summary(1, &unlocked_photo)["media_type"],
            "photo"
        );
        assert_eq!(
            extended_item_summary(2, &json!({"_": "other"}))["state"],
            "unknown"
        );

        assert!(paid_media_summary(&json!({"_": "messageMediaPhoto"})).is_none());
        let paid_locked = json!({
            "_": "messageMediaPaidMedia",
            "stars_amount": "25",
            "extended_media": [preview]
        });
        let summary = paid_media_summary(&paid_locked).unwrap();
        assert_eq!(summary["purchased"], false);
        assert_eq!(summary["stars_amount"], 25);
        assert!(unwrap_paid_media(paid_locked, 10, &json!({})).is_err());

        let paid_multi = json!({
            "_": "messageMediaPaidMedia",
            "stars_amount": 50,
            "extended_media": [unlocked_photo, unlocked_doc]
        });
        assert!(unwrap_paid_media(paid_multi.clone(), 10, &json!({})).is_err());
        assert!(unwrap_paid_media(paid_multi.clone(), 10, &json!({"media_index": 5})).is_err());
        let picked = unwrap_paid_media(paid_multi, 10, &json!({"media_index": 1})).unwrap();
        assert_eq!(
            picked["document"]["attributes"][0]["file_name"],
            "paid-media-10-1.mp4"
        );
        let passthrough = json!({"_": "messageMediaPhoto"});
        assert_eq!(
            unwrap_paid_media(passthrough.clone(), 1, &json!({})).unwrap(),
            passthrough
        );

        let updates = json!({
            "updates": [
                {"_": "updateMessageExtendedMedia", "msg_id": 77, "extended_media": [unlocked_doc]}
            ]
        });
        assert_eq!(find_extended_in_updates(&updates, 77).unwrap().len(), 1);
        assert!(find_extended_in_updates(&updates, 78).is_none());

        let form = json!({
            "_": "payments.paymentFormStars",
            "invoice": {"currency": "XTR", "prices": [{"amount": "15"}, {"amount": 10}]}
        });
        assert_eq!(invoice_stars_total(&form).unwrap(), 25);
        assert!(invoice_stars_total(&json!({"_": "other"})).is_err());
        assert!(
            invoice_stars_total(&json!({
                "_": "payments.paymentFormStars",
                "invoice": {"currency": "USD", "prices": []}
            }))
            .is_err()
        );
        assert!(
            invoice_stars_total(&json!({
                "_": "payments.paymentFormStars",
                "invoice": {"currency": "XTR", "prices": [{"amount": -1}]}
            }))
            .is_err()
        );
    }

    #[tokio::test]
    async fn inspects_and_buys_paid_media_including_already_purchased_and_errors() {
        use std::sync::Mutex;

        struct PaidMockApi {
            message: Value,
            payment_result: Mutex<Value>,
            extended_updates: Value,
        }

        #[async_trait::async_trait]
        impl Telegram for PaidMockApi {
            async fn resolve_peer(&self, _: &Value) -> Result<Value> {
                Ok(json!({"_": "inputPeerUser", "user_id": "42", "access_hash": "99"}))
            }

            async fn invoke(&self, method: &str, _: Value) -> Result<Value> {
                match method {
                    "messages.getMessages" => Ok(json!({"messages": [self.message.clone()]})),
                    "payments.getPaymentForm" => Ok(json!({
                        "_": "payments.paymentFormStars",
                        "form_id": "123456",
                        "invoice": {
                            "currency": "XTR",
                            "prices": [{"amount": 25}]
                        }
                    })),
                    "payments.sendStarsForm" => Ok(self.payment_result.lock().unwrap().clone()),
                    "messages.getExtendedMedia" => Ok(self.extended_updates.clone()),
                    other => bail!("unexpected method: {other}"),
                }
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let state = State::at(dir.path().join("state"), vec![dir.path().to_owned()]).unwrap();
        let unlocked = json!({
            "_": "messageExtendedMedia",
            "media": {"_": "messageMediaPhoto", "photo": {"_": "photo", "id": "1"}}
        });
        let locked = json!({
            "_": "messageExtendedMediaPreview",
            "w": 320,
            "h": 240
        });
        let non_paid_api = PaidMockApi {
            message: json!({"_": "message", "id": 10, "peer_id": {"_": "peerUser", "user_id": "42"}, "media": {"_": "messageMediaPhoto"}}),
            payment_result: Mutex::new(json!({})),
            extended_updates: json!({"updates": []}),
        };
        let info_non_paid =
            inspect_paid_media(&non_paid_api, &json!({"chat_id": 42, "message_id": 10}))
                .await
                .unwrap();
        assert_eq!(info_non_paid["is_paid_media"], false);

        let locked_api = PaidMockApi {
            message: json!({
                "_": "message",
                "id": 11,
                "peer_id": {"_": "peerUser", "user_id": "42"},
                "media": {
                    "_": "messageMediaPaidMedia",
                    "stars_amount": 25,
                    "extended_media": [locked]
                }
            }),
            payment_result: Mutex::new(json!({
                "_": "payments.paymentResult",
                "updates": {
                    "updates": [
                        {"_": "updateMessageExtendedMedia", "msg_id": 11, "extended_media": [unlocked.clone()]}
                    ]
                }
            })),
            extended_updates: json!({"updates": []}),
        };
        let info_paid = inspect_paid_media(&locked_api, &json!({"chat_id": 42, "message_id": 11}))
            .await
            .unwrap();
        assert_eq!(info_paid["is_paid_media"], true);
        assert_eq!(info_paid["purchased"], false);
        assert!(
            buy_with_state(
                &locked_api,
                &state,
                &json!({"chat_id": 42, "message_id": 11, "max_stars": 10})
            )
            .await
            .is_err()
        );
        let bought = buy_with_state(
            &locked_api,
            &state,
            &json!({"chat_id": 42, "message_id": 11, "max_stars": 30}),
        )
        .await
        .unwrap();
        assert_eq!(bought["purchased"], true);
        assert_eq!(bought["already_purchased"], false);
        assert_eq!(bought["stars_charged"], 25);
        assert_eq!(bought["items"].as_array().unwrap().len(), 1);

        let fallback_api = PaidMockApi {
            message: json!({
                "_": "message",
                "id": 12,
                "peer_id": {"_": "peerUser", "user_id": "42"},
                "media": {
                    "_": "messageMediaPaidMedia",
                    "stars_amount": 25,
                    "extended_media": [json!({"_": "messageExtendedMediaPreview", "w": 1, "h": 1})]
                }
            }),
            payment_result: Mutex::new(json!({
                "_": "payments.paymentResult",
                "updates": {"updates": []}
            })),
            extended_updates: json!({
                "updates": [
                    {"_": "updateMessageExtendedMedia", "msg_id": 12, "extended_media": [unlocked.clone()]}
                ]
            }),
        };
        let bought_fallback = buy_with_state(
            &fallback_api,
            &state,
            &json!({"chat_id": 42, "message_id": 12}),
        )
        .await
        .unwrap();
        assert_eq!(bought_fallback["items"].as_array().unwrap().len(), 1);

        *fallback_api.payment_result.lock().unwrap() = json!({
            "_": "payments.paymentVerificationNeeded",
            "url": "https://example.org/verify"
        });
        assert!(
            buy_with_state(
                &fallback_api,
                &state,
                &json!({"chat_id": 42, "message_id": 12})
            )
            .await
            .is_err()
        );

        let already_api = PaidMockApi {
            message: json!({
                "_": "message",
                "id": 13,
                "peer_id": {"_": "peerUser", "user_id": "42"},
                "media": {
                    "_": "messageMediaPaidMedia",
                    "stars_amount": 25,
                    "extended_media": [unlocked]
                }
            }),
            payment_result: Mutex::new(json!({})),
            extended_updates: json!({"updates": []}),
        };
        let already = buy_with_state(
            &already_api,
            &state,
            &json!({"chat_id": 42, "message_id": 13}),
        )
        .await
        .unwrap();
        assert_eq!(already["already_purchased"], true);
        assert_eq!(already["stars_charged"], 0);
    }
}
