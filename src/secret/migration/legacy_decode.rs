use super::*;

pub(super) fn key_bytes(path: &Path, create: bool) -> Result<Zeroizing<[u8; 32]>> {
    if let Some(bytes) = crate::secret::read_independent_private(path, 32)? {
        let bytes = Zeroizing::new(bytes);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                fs::metadata(path)?.permissions().mode() & 0o077 == 0,
                "Secret-chat store key permissions are not owner-only"
            );
        }
        return Ok(Zeroizing::new(bytes.as_slice().try_into().map_err(
            |_| anyhow::anyhow!("Invalid secret-chat store key length"),
        )?));
    }
    ensure!(create, "Secret-chat store key is missing");
    let key = Zeroizing::new(rand::random::<[u8; 32]>());
    write_atomic(path, &*key, false)?;
    Ok(key)
}

pub(super) fn hash(bytes: &[u8]) -> String {
    crate::lowercase_hex(&Sha256::digest(bytes))
}
pub(super) fn parse(bytes: &[u8], message: &'static str) -> Result<Value> {
    strict_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!(message))
        .context(CustodyUpgradeRefusal::InvalidLegacyMetadata)
}
fn object(value: &Value) -> Result<&Map<String, Value>> {
    value
        .as_object()
        .context("Invalid legacy secret-chat record shape")
}
fn id(text: &str) -> Result<i32> {
    let id = text
        .parse::<i32>()
        .map_err(|_| anyhow::anyhow!("Invalid legacy secret-chat identifier"))?;
    ensure!(
        id != 0 && id.to_string() == text,
        "Invalid legacy secret-chat identifier"
    );
    Ok(id)
}
fn field<T: serde::de::DeserializeOwned>(record: &Value, name: &str) -> Result<Option<T>> {
    if let Some(value) = record.get(name).filter(|value| !value.is_null()) {
        serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|_| anyhow::anyhow!("Invalid legacy secret-chat field: {name}"))
    } else {
        Ok(None)
    }
}
fn required<T: serde::de::DeserializeOwned>(record: &Value, name: &str) -> Result<T> {
    field(record, name)?.with_context(|| format!("Missing legacy secret-chat field: {name}"))
}
fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let (pairs, remainder) = text.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}
fn bytes(value: &Value) -> Result<Option<Vec<u8>>> {
    if value.is_null() {
        return Ok(None);
    }
    if let Some(text) = value.get("__bytes__").and_then(Value::as_str) {
        return Ok(Some(
            decode_hex(text).context("Invalid legacy byte marker")?,
        ));
    }
    let text = value.as_str().context("Invalid legacy byte value")?;
    Ok(Some(
        decode_hex(text)
            .or_else(|| STANDARD.decode(text).ok())
            .context("Invalid legacy byte encoding")?,
    ))
}
fn big(value: &Value) -> Result<Option<Vec<u8>>> {
    match value {
        Value::Number(number) => Ok(Some(
            number
                .to_string()
                .parse::<num_bigint::BigUint>()
                .map_err(|_| anyhow::anyhow!("Invalid legacy DH integer"))?
                .to_bytes_be(),
        )),
        _ => bytes(value),
    }
}
fn exponent(value: &Value) -> Result<Option<SecretExponent>> {
    let Some(bytes) = big(value)? else {
        return Ok(None);
    };
    let bytes = Zeroizing::new(bytes);
    ensure!(
        bytes.len() <= 256 && bytes.iter().any(|byte| *byte != 0),
        "Invalid legacy DH exponent"
    );
    let mut padded = Zeroizing::new([0; 256]);
    padded[256 - bytes.len()..].copy_from_slice(&bytes);
    Ok(Some(SecretExponent::from_bytes(*padded)))
}
fn shared(value: &Value) -> Result<Option<SharedKey>> {
    bytes(value)?
        .map(|key| SharedKey::from_slice(&Zeroizing::new(key)).map_err(Into::into))
        .transpose()
}

pub(super) fn convert(value: &Value, binding: &AuthorizationBinding) -> Result<State> {
    object(value)?;
    let mut state = State::empty(binding.digest())?;
    state.mode = StoreMode::Ingress;
    let incoming = object(&value["in"])?;
    let outgoing = object(&value["out"])?;
    let chats = object(&value["chats"])?;
    for label in incoming.keys().chain(outgoing.keys()) {
        ensure!(
            chats.contains_key(label),
            "Legacy secret-chat queue has no matching chat"
        );
    }
    for (key, row) in chats {
        let chat_id = id(key)?;
        let mut chat = convert_chat(row)?;
        ensure!(
            chat.id == chat_id,
            "Legacy secret-chat identifier does not match its record"
        );
        let own = if chat.is_outbound {
            chat.admin_id
        } else {
            chat.participant_id
        };
        ensure!(
            own.is_none_or(|id| id == binding.user_id()),
            "Legacy secret-chat record belongs to another user"
        );
        if let Some(queue) = incoming.get(key) {
            for item in queue.as_array().context("Invalid legacy incoming queue")? {
                let (seq, envelope) = incoming_row(item)?;
                ensure!(
                    chat.gaps.insert(seq, envelope).is_none(),
                    "Duplicate legacy incoming sequence"
                );
            }
        }
        // The Python records do not authenticate which key opened a buffered gap.
        if !chat.gaps.is_empty()
            && (chat.previous_key.is_some()
                || matches!(chat.exchange, Some(Exchange::Accepted { .. })))
        {
            return Err(CustodyUpgradeRefusal::GapProvenanceMissing.into());
        }
        if let Some(queue) = outgoing.get(key) {
            for item in queue.as_array().context("Invalid legacy outgoing queue")? {
                let row = Outgoing {
                    seq_no: required(item, "seq_no")?,
                    random_id: required(item, "random_id")?,
                    frame: bytes(&item["frame"])?.context("Missing legacy outgoing frame")?,
                    body: bytes(&item["body"])?.context("Missing legacy outgoing body")?,
                    failures: field(item, "failures")?.unwrap_or_default(),
                    service: required::<String>(item, "method")? == "service",
                    file: bytes(&item["file"])?,
                    pending: required(item, "pending")?,
                    obligation_generation: 0,
                };
                ensure!(
                    chat.outbox.insert(row.seq_no, row).is_none(),
                    "Duplicate legacy outgoing sequence"
                );
            }
        }
        if let Some(pending) = row.get("pending_deliveries").filter(|v| !v.is_null()) {
            for item in pending
                .as_array()
                .context("Invalid legacy delivery queue")?
            {
                let (seq, envelope) = incoming_row(item)?;
                let wrapper = numera_grammers_secret_chat::framing::unwrap(&envelope.body)
                    .context("Invalid legacy pending delivery")?;
                let service = matches!(
                    wrapper.message,
                    numera_grammers_secret_chat::enums::DecryptedMessage::Service(_)
                        | numera_grammers_secret_chat::enums::DecryptedMessage::ServiceLegacyaa48327d(_)
                );
                let old = if service {
                    chat.service_deliveries
                        .insert(
                            seq,
                            ServiceDelivery {
                                envelope,
                                applied: field(item, "applied")?,
                            },
                        )
                        .is_some()
                } else {
                    chat.deliveries.insert(seq, envelope).is_some()
                };
                ensure!(!old, "Duplicate legacy pending delivery");
            }
        }
        state.chats.insert(chat_id, chat);
    }
    state.settings = object(&value["settings"])?.clone().into_iter().collect();
    // The read-only backup retains original timestamps, reasons, and legacy-only fields.
    Ok(state)
}

fn incoming_row(row: &Value) -> Result<(i32, Envelope)> {
    Ok((
        required(row, "seq_no")?,
        Envelope {
            body: bytes(&row["body"])?.context("Missing legacy incoming body")?,
            file: bytes(&row["file"])?,
            date: field(row, "date")?.unwrap_or_default(),
        },
    ))
}

fn convert_chat(row: &Value) -> Result<Chat> {
    let state = match required::<String>(row, "state")?.as_str() {
        "requested" => ChatState::Requested,
        "pending" => ChatState::Requested,
        "waiting" => ChatState::Waiting,
        "ready" => ChatState::Ready,
        "rekeying" => ChatState::Rekeying,
        "suspended" => ChatState::Suspended,
        "closed" => ChatState::Closed,
        _ => bail!("Unknown legacy secret-chat state"),
    };
    let mut chat = Chat::new(
        required(row, "id")?,
        required(row, "access_hash")?,
        required(row, "peer_user_id")?,
        required(row, "is_outbound")?,
        state,
    );
    if chat.state == ChatState::Requested && chat.is_outbound {
        chat.state = ChatState::Waiting;
    }
    chat.admin_id = field(row, "admin_id")?;
    chat.participant_id = field(row, "participant_id")?;
    chat.created_at = timestamp(row, "created_at")?;
    chat.rekeyed_at = timestamp(row, "rekeyed_at")?;
    chat.messages_since_rekey = field(row, "messages_since_rekey")?.unwrap_or_default();
    chat.closed_reason =
        field::<String>(row, "closed_reason")?.map(|reason| match reason.as_str() {
            "the peer discarded the chat" | "peer_discarded" => CloseReason::PeerDiscarded,
            "closed by this application" | "application" => CloseReason::Application,
            "already closed" | "already_closed" => CloseReason::AlreadyClosed,
            _ => CloseReason::Protocol,
        });
    chat.key = shared(&row["key"])?;
    if let Some(fingerprint) = field(row, "key_fingerprint")? {
        ensure!(
            chat.key.as_ref().map(SharedKey::fingerprint) == Some(fingerprint),
            "Legacy secret-chat key fingerprint does not match"
        );
    }
    chat.previous_key = shared(&row["previous_key"])?;
    chat.initial_key_hash = bytes(&row["initial_key_hash"])?;
    let handshake = &row["handshake"];
    let dh_g = field(row, "dh_g")?.or(field(handshake, "g")?);
    let dh_prime = big(&row["dh_prime"])?.or(big(&handshake["p"])?);
    chat.dh = match (dh_g, dh_prime) {
        (Some(g), Some(prime)) => Some(DhRecord { g, prime }),
        (None, None) => None,
        _ => bail!("Incomplete legacy secret-chat DH parameters"),
    };
    chat.handshake_secret = exponent(&handshake["secret"])?;
    chat.peer_public = big(&handshake["g_a"])?;
    let exchange_id = field(row, "exchange_id")?;
    let role: Option<String> = field(row, "rekey_role")?;
    let exchange_secret = exponent(&row["exchange_secret"])?;
    let pending_key = shared(&row["pending_key"])?;
    chat.exchange = match (role.as_deref(), exchange_id, exchange_secret, pending_key) {
        (None | Some("committed"), _, None, None) => None,
        (None | Some("requested"), Some(id), Some(secret), None) => {
            Some(Exchange::Requested { id, secret })
        }
        (None | Some("accepted"), Some(id), _, Some(key)) => Some(Exchange::Accepted { id, key }),
        _ => bail!("Invalid legacy secret-chat rekey state"),
    };
    chat.in_seq_no = required(row, "in_seq_no")?;
    chat.out_seq_no = required(row, "out_seq_no")?;
    chat.peer_in_seq_no = field(row, "peer_in_seq_no")?.unwrap_or_default();
    chat.capability_layer = field(row, "layer")?.unwrap_or(46);
    chat.wrapper_layer = field(row, "wrapper_layer")?.unwrap_or_default();
    chat.ttl = field(row, "ttl")?.unwrap_or_default();
    chat.gap_end = field(row, "gap_end")?;
    chat.resend_due = field(row, "resend_due")?;
    chat.new_key_confirmed = field(row, "new_key_confirmed")?.unwrap_or_default();
    Ok(chat)
}

fn timestamp(row: &Value, field_name: &str) -> Result<u64> {
    let time = field::<f64>(row, field_name)?.unwrap_or_default();
    ensure!(
        (0.0..(u64::MAX as f64)).contains(&time),
        "Invalid legacy secret-chat timestamp"
    );
    Ok(time as u64)
}
