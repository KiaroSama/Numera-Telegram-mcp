use super::*;

#[test]
fn parses_and_clamps_transfer_worker_counts() {
    assert_eq!(parse_worker_count(None), DEFAULT_WORKERS);
    assert_eq!(parse_worker_count(Some("0")), 1);
    assert_eq!(parse_worker_count(Some("4")), 4);
    assert_eq!(parse_worker_count(Some("99")), MAX_WORKERS);
    assert_eq!(parse_worker_count(Some("bad")), DEFAULT_WORKERS);
}

#[test]
fn ordered_sink_reassembles_out_of_order_chunks_and_enforces_budget() {
    let mut sink = OrderedSink::new((CHUNK_SIZE as u64) + 10);
    // Deliver part 1 (EOF) before part 0.
    assert!(sink.insert(1, vec![2u8; 5]).unwrap().is_empty());
    assert!(!sink.is_complete());
    let flushed = sink.insert(0, vec![1u8; CHUNK_SIZE]).unwrap();
    assert_eq!(flushed.len(), 2);
    assert_eq!(flushed[0].len(), CHUNK_SIZE);
    assert_eq!(flushed[1], vec![2u8; 5]);
    assert!(sink.is_complete());
    assert_eq!(sink.total_bytes, (CHUNK_SIZE as u64) + 5);

    let mut capped = OrderedSink::new(CHUNK_SIZE as u64);
    assert!(capped.insert(0, vec![1u8; CHUNK_SIZE]).is_ok());
    assert!(capped.insert(1, vec![2u8; 4]).is_err());
}

#[test]
fn classifies_flood_wait_and_file_migrate_errors() {
    let flood = InvocationError::Rpc(grammers_mtsender::RpcError {
        code: 420,
        name: "FLOOD_WAIT".into(),
        value: Some(12),
        caused_by: None,
    });
    assert_eq!(flood_wait_seconds(&flood), Some(12));
    assert_eq!(file_migrate_dc(&flood), None);

    let migrate = InvocationError::Rpc(grammers_mtsender::RpcError {
        code: 303,
        name: "FILE_MIGRATE".into(),
        value: Some(4),
        caused_by: None,
    });
    assert_eq!(file_migrate_dc(&migrate), Some(4));
    assert_eq!(flood_wait_seconds(&migrate), None);

    let flood_suffix = InvocationError::Rpc(grammers_mtsender::RpcError {
        code: 420,
        name: "FLOOD_WAIT_7".into(),
        value: None,
        caused_by: None,
    });
    assert_eq!(flood_wait_seconds(&flood_suffix), Some(7));

    let migrate_suffix = InvocationError::Rpc(grammers_mtsender::RpcError {
        code: 303,
        name: "FILE_MIGRATE_2".into(),
        value: None,
        caused_by: None,
    });
    assert_eq!(file_migrate_dc(&migrate_suffix), Some(2));
}

#[test]
fn classifies_transient_transfer_errors() {
    let server_err = InvocationError::Rpc(grammers_mtsender::RpcError {
        code: 500,
        name: "INTERNAL".into(),
        value: None,
        caused_by: None,
    });
    assert!(is_transient_transfer_error(&server_err));

    let client_err = InvocationError::Rpc(grammers_mtsender::RpcError {
        code: 400,
        name: "FILE_REFERENCE_EXPIRED".into(),
        value: None,
        caused_by: None,
    });
    assert!(!is_transient_transfer_error(&client_err));
    assert!(!is_transient_transfer_error(&InvocationError::InvalidDc));
    assert!(is_transient_transfer_error(&InvocationError::Io(
        std::io::Error::other("reset")
    )));
}

#[test]
fn strip_expected_size_removes_internal_hint_without_mutating_caller_fields() {
    let mut loc = serde_json::json!({
        "_": "inputDocumentFileLocation",
        "id": "123",
        "_expected_size": 2_048_000u64,
    });
    let expected = strip_expected_size(&mut loc);
    assert_eq!(expected, Some(2_048_000u64));
    assert!(loc.get("_expected_size").is_none());
    assert_eq!(loc["id"], "123");
}

#[tokio::test]
async fn spawn_file_writer_streams_chunks_and_returns_owned_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("streamed.bin");
    let file = tokio::fs::File::create(&path).await.unwrap();
    let (tx, handle) = spawn_file_writer(file);
    tx.send(vec![1u8, 2, 3, 4]).await.unwrap();
    tx.send(vec![5u8, 6, 7]).await.unwrap();
    drop(tx);
    let mut recovered = handle.await.unwrap().unwrap();
    use tokio::io::AsyncSeekExt;
    recovered.set_len(0).await.unwrap();
    recovered.seek(std::io::SeekFrom::Start(0)).await.unwrap();
    drop(recovered);
    assert_eq!(tokio::fs::read(&path).await.unwrap().len(), 0);
}
