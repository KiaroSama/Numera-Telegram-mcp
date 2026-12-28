use super::*;
use crate::state::FileAccess;
use grammers_client::media::Downloadable;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicU64;
use tl::Deserializable;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Semaphore,
    task::JoinSet,
};

const CHUNK_SIZE: usize = 512 * 1024;
const BIG_FILE_THRESHOLD: u64 = 10 * 1024 * 1024;
const FILE_MIGRATE_CODE: i32 = 303;
const DEFAULT_WORKERS: usize = 8;
const MAX_WORKERS: usize = 16;
const MAX_PART_RETRIES: usize = 3;
const MAX_FLOOD_WAIT_SECS: u64 = 30;
const NO_EOF: u64 = u64::MAX;

struct Location {
    raw: tl::enums::InputFileLocation,
    dc: Option<i32>,
}
impl Downloadable for Location {
    fn to_raw_input_location(&self) -> Option<tl::enums::InputFileLocation> {
        Some(self.raw.clone())
    }
    fn dc_id(&self) -> Option<i32> {
        self.dc
    }
}

fn parse_worker_count(raw: Option<&str>) -> usize {
    raw.and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_WORKERS)
        .clamp(1, MAX_WORKERS)
}

fn flood_wait_seconds(error: &InvocationError) -> Option<u64> {
    let InvocationError::Rpc(rpc) = error else {
        return None;
    };
    if rpc.name == "FLOOD_WAIT" {
        return rpc.value.map(u64::from);
    }
    rpc.name
        .strip_prefix("FLOOD_WAIT_")
        .and_then(|v| v.parse::<u64>().ok())
}

fn file_migrate_dc(error: &InvocationError) -> Option<i32> {
    let InvocationError::Rpc(rpc) = error else {
        return None;
    };
    if rpc.code != FILE_MIGRATE_CODE {
        return None;
    }
    if rpc.name == "FILE_MIGRATE" {
        return rpc.value.and_then(|v| i32::try_from(v).ok());
    }
    rpc.name
        .strip_prefix("FILE_MIGRATE_")
        .and_then(|v| v.parse::<i32>().ok())
}

fn is_transient_transfer_error(error: &InvocationError) -> bool {
    match error {
        InvocationError::Io(_) | InvocationError::Transport(_) | InvocationError::Dropped(_) => {
            true
        }
        InvocationError::Rpc(rpc) => {
            rpc.code >= 500
                || matches!(
                    rpc.name.as_str(),
                    "TIMEOUT" | "INTERNAL" | "RPC_CALL_FAIL" | "RPC_MCGET_FAIL"
                )
        }
        _ => false,
    }
}

enum DownloadChunkOutcome {
    Bytes(Vec<u8>),
    CdnRedirect,
}

async fn upload_part_with_retry(
    client: &Client,
    file_id: i64,
    part: i32,
    total_parts: i32,
    big: bool,
    bytes: Vec<u8>,
) -> Result<()> {
    for attempt in 0..=MAX_PART_RETRIES {
        let result = if big {
            client
                .invoke(&tl::functions::upload::SaveBigFilePart {
                    file_id,
                    file_part: part,
                    file_total_parts: total_parts,
                    bytes: bytes.clone(),
                })
                .await
        } else {
            client
                .invoke(&tl::functions::upload::SaveFilePart {
                    file_id,
                    file_part: part,
                    bytes: bytes.clone(),
                })
                .await
        };
        match result {
            Ok(true) => return Ok(()),
            Ok(false) if attempt < MAX_PART_RETRIES => {
                tokio::time::sleep(Duration::from_millis(200 * (attempt as u64 + 1))).await;
            }
            Ok(false) => {
                bail!("Telegram refused an upload part; no message was sent");
            }
            Err(err) if attempt < MAX_PART_RETRIES => {
                if let Some(secs) = flood_wait_seconds(&err) {
                    if secs > MAX_FLOOD_WAIT_SECS {
                        return Err(anyhow::Error::new(err)
                            .context("Upload hit a long FLOOD_WAIT; no message was sent"));
                    }
                    tokio::time::sleep(Duration::from_secs(secs.saturating_add(1))).await;
                    continue;
                }
                if is_transient_transfer_error(&err) {
                    tokio::time::sleep(Duration::from_millis(250 * (attempt as u64 + 1))).await;
                    continue;
                }
                return Err(
                    anyhow::Error::new(err).context("Upload part failed; no message was sent")
                );
            }
            Err(err) => {
                return Err(
                    anyhow::Error::new(err).context("Upload part failed; no message was sent")
                );
            }
        }
    }
    bail!("Telegram refused an upload part; no message was sent")
}

async fn download_part_with_retry(
    client: &Client,
    dc: i32,
    location: &tl::enums::InputFileLocation,
    offset: i64,
) -> std::result::Result<DownloadChunkOutcome, InvocationError> {
    let request = tl::functions::upload::GetFile {
        precise: false,
        cdn_supported: false,
        location: location.clone(),
        offset,
        limit: CHUNK_SIZE as i32,
    };
    for attempt in 0..=MAX_PART_RETRIES {
        match client.invoke_in_dc(dc, &request).await {
            Ok(tl::enums::upload::File::File(file)) => {
                return Ok(DownloadChunkOutcome::Bytes(file.bytes));
            }
            Ok(tl::enums::upload::File::CdnRedirect(_)) => {
                return Ok(DownloadChunkOutcome::CdnRedirect);
            }
            Err(err) if attempt < MAX_PART_RETRIES => {
                if let Some(secs) = flood_wait_seconds(&err) {
                    if secs > MAX_FLOOD_WAIT_SECS {
                        return Err(err);
                    }
                    tokio::time::sleep(Duration::from_secs(secs.saturating_add(1))).await;
                    continue;
                }
                if is_transient_transfer_error(&err) {
                    tokio::time::sleep(Duration::from_millis(250 * (attempt as u64 + 1))).await;
                    continue;
                }
                return Err(err);
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!("retry loop always returns on final attempt")
}

/// Ordered in-memory chunk buffer guaranteeing strict `0..N` flush order and byte caps.
struct OrderedSink {
    next_part: u64,
    total_bytes: u64,
    max_bytes: u64,
    buffered: BTreeMap<u64, Vec<u8>>,
    eof_part: u64,
}

impl OrderedSink {
    fn new(max_bytes: u64) -> Self {
        Self {
            next_part: 0,
            total_bytes: 0,
            max_bytes,
            buffered: BTreeMap::new(),
            eof_part: NO_EOF,
        }
    }

    fn insert(&mut self, part: u64, bytes: Vec<u8>) -> Result<Vec<Vec<u8>>> {
        if bytes.len() < CHUNK_SIZE && part < self.eof_part {
            self.eof_part = part;
        }
        if part > self.eof_part {
            return Ok(Vec::new());
        }
        self.buffered.insert(part, bytes);
        let mut ready = Vec::new();
        while let Some(chunk) = self.buffered.remove(&self.next_part) {
            if self.next_part > self.eof_part {
                break;
            }
            self.total_bytes = self
                .total_bytes
                .checked_add(chunk.len() as u64)
                .context("Download size overflow")?;
            if self.total_bytes > self.max_bytes {
                bail!("Media exceeded download byte budget; partial file was discarded");
            }
            ready.push(chunk);
            self.next_part += 1;
            if self.next_part > self.eof_part {
                self.buffered.clear();
                break;
            }
        }
        Ok(ready)
    }

    fn is_complete(&self) -> bool {
        self.eof_part != NO_EOF && self.next_part > self.eof_part
    }
}

enum ChunkTarget<'a> {
    Memory(&'a mut Vec<u8>),
    File(&'a mut tokio::fs::File),
}

impl ChunkTarget<'_> {
    async fn write_chunk(&mut self, chunk: &[u8]) -> Result<()> {
        match self {
            Self::Memory(buf) => {
                buf.extend_from_slice(chunk);
                Ok(())
            }
            Self::File(file) => {
                file.write_all(chunk).await?;
                Ok(())
            }
        }
    }
}

impl Native {
    async fn download_chunks_ordered(
        &self,
        raw: tl::enums::InputFileLocation,
        initial_dc: Option<i32>,
        max_bytes: u64,
        target: &mut ChunkTarget<'_>,
    ) -> Result<Option<u64>> {
        let mut dc = match initial_dc {
            Some(dc) => dc,
            None => self.0.session.home_dc_id()?,
        };
        self.authorize_dc(dc).await?;

        // Fetch part 0 first to resolve FILE_MIGRATE_X and fast-path small files in 1 RTT.
        let first = match download_part_with_retry(&self.0.client, dc, &raw, 0).await {
            Ok(outcome) => outcome,
            Err(err) => {
                if let Some(target_dc) = file_migrate_dc(&err) {
                    self.authorize_dc(target_dc).await?;
                    dc = target_dc;
                    download_part_with_retry(&self.0.client, dc, &raw, 0)
                        .await
                        .context("Media download failed after DC migration")?
                } else {
                    return Err(anyhow::Error::new(err).context(
                        "Media download failed; refresh the source message if its file reference expired",
                    ));
                }
            }
        };
        let chunk0 = match first {
            DownloadChunkOutcome::CdnRedirect => return Ok(None),
            DownloadChunkOutcome::Bytes(bytes) => bytes,
        };
        let mut sink = OrderedSink::new(max_bytes);
        for ready in sink.insert(0, chunk0)? {
            target.write_chunk(&ready).await?;
        }
        if sink.is_complete() {
            return Ok(Some(sink.total_bytes));
        }

        let workers =
            parse_worker_count(std::env::var("TELEGRAM_DOWNLOAD_WORKERS").ok().as_deref());
        let next_dispatch = Arc::new(AtomicU64::new(1));
        let eof_part = Arc::new(AtomicU64::new(NO_EOF));
        let mut set: JoinSet<Result<(u64, DownloadChunkOutcome)>> = JoinSet::new();
        let spawn_next = |set: &mut JoinSet<Result<(u64, DownloadChunkOutcome)>>,
                          client: Client,
                          raw: tl::enums::InputFileLocation,
                          dc: i32,
                          next_dispatch: Arc<AtomicU64>,
                          eof_part: Arc<AtomicU64>| {
            let part = next_dispatch.fetch_add(1, Ordering::AcqRel);
            if part > eof_part.load(Ordering::Acquire) {
                return false;
            }
            let max_offset = part.saturating_mul(CHUNK_SIZE as u64);
            if max_offset >= max_bytes.saturating_add(CHUNK_SIZE as u64) {
                return false;
            }
            set.spawn(async move {
                let offset = i64::try_from(max_offset).context("Download offset overflow")?;
                let outcome = download_part_with_retry(&client, dc, &raw, offset)
                    .await
                    .context(
                        "Media download failed; refresh the source message if its file reference expired",
                    )?;
                Ok((part, outcome))
            });
            true
        };

        for _ in 0..workers {
            if !spawn_next(
                &mut set,
                self.0.client.clone(),
                raw.clone(),
                dc,
                Arc::clone(&next_dispatch),
                Arc::clone(&eof_part),
            ) {
                break;
            }
        }

        while let Some(joined) = set.join_next().await {
            let (part, outcome) = match joined {
                Ok(Ok(pair)) => pair,
                Ok(Err(err)) => {
                    set.abort_all();
                    return Err(err);
                }
                Err(err) => {
                    set.abort_all();
                    return Err(anyhow::Error::new(err).context("Download worker failed"));
                }
            };
            let bytes = match outcome {
                DownloadChunkOutcome::CdnRedirect => {
                    set.abort_all();
                    return Ok(None);
                }
                DownloadChunkOutcome::Bytes(b) => b,
            };
            if bytes.len() < CHUNK_SIZE {
                eof_part.fetch_min(part, Ordering::AcqRel);
            }
            let ready = match sink.insert(part, bytes) {
                Ok(list) => list,
                Err(err) => {
                    set.abort_all();
                    return Err(err);
                }
            };
            for chunk in ready {
                if let Err(err) = target.write_chunk(&chunk).await {
                    set.abort_all();
                    return Err(err);
                }
            }
            if sink.is_complete() {
                set.abort_all();
                break;
            }
            if eof_part.load(Ordering::Acquire) == NO_EOF {
                spawn_next(
                    &mut set,
                    self.0.client.clone(),
                    raw.clone(),
                    dc,
                    Arc::clone(&next_dispatch),
                    Arc::clone(&eof_part),
                );
            }
        }
        Ok(Some(sink.total_bytes))
    }

    pub(super) async fn download_in_memory(
        &self,
        mut location: Value,
        max_bytes: u64,
    ) -> Result<Vec<u8>> {
        if max_bytes == 0 || max_bytes > 512 * 1024 * 1024 {
            bail!("In-memory download byte budget must be within 1 byte and 512 MiB");
        }
        let dc = location
            .as_object_mut()
            .and_then(|object| object.remove("_dc_id"))
            .and_then(|value| value.as_i64())
            .map(i32::try_from)
            .transpose()?;
        let raw =
            tl::enums::InputFileLocation::from_bytes(&Schema::global().encode_object(&location)?)?;
        let mut bytes = Vec::new();
        if self
            .download_chunks_ordered(
                raw.clone(),
                dc,
                max_bytes,
                &mut ChunkTarget::Memory(&mut bytes),
            )
            .await?
            .is_some()
        {
            return Ok(bytes);
        }
        // Fallback for CDN-redirected downloads.
        bytes.clear();
        let mut download = self.0.client.iter_download(&Location { raw, dc });
        while let Some(chunk) = download
            .next()
            .await
            .context("Could not download media into memory")?
        {
            if (bytes.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
                bail!("Media exceeded its in-memory byte budget");
            }
            bytes.extend(chunk);
        }
        Ok(bytes)
    }

    pub(super) async fn upload_file(&self, path: &Path) -> Result<Value> {
        let path = self.0.state.resolve_file(path, FileAccess::Read)?;
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let file = options.open(&path).context("Cannot open upload source")?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > 4 * 1024 * 1024 * 1024 {
            bail!("Upload source must be a nonempty regular file up to 4 GiB");
        }
        let size = meta.len();
        let big = size > BIG_FILE_THRESHOLD;
        let parts = size.div_ceil(CHUNK_SIZE as u64);
        let total_parts = i32::try_from(parts).context("Upload part count overflow")?;
        let file_id = rand::random::<i64>();
        let workers = parse_worker_count(std::env::var("TELEGRAM_UPLOAD_WORKERS").ok().as_deref())
            .min(parts.max(1) as usize);
        let semaphore = Arc::new(Semaphore::new(workers));
        let mut source = tokio::fs::File::from_std(file);
        let mut digest = (!big).then(md5::Context::new);
        let mut total = 0u64;
        let mut set: JoinSet<Result<()>> = JoinSet::new();

        for part in 0..parts {
            let permit = Arc::clone(&semaphore)
                .acquire_owned()
                .await
                .context("Upload worker limiter closed")?;
            let want = ((size - total) as usize).min(CHUNK_SIZE);
            let mut buffer = vec![0u8; want];
            source.read_exact(&mut buffer).await?;
            total += buffer.len() as u64;
            if let Some(ctx) = digest.as_mut() {
                ctx.consume(&buffer);
            }
            let client = self.0.client.clone();
            let part_i32 = i32::try_from(part).context("Upload part index overflow")?;
            set.spawn(async move {
                let _permit = permit;
                upload_part_with_retry(&client, file_id, part_i32, total_parts, big, buffer).await
            });
            while let Some(finished) = set.try_join_next() {
                match finished {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        set.abort_all();
                        return Err(err);
                    }
                    Err(err) => {
                        set.abort_all();
                        return Err(anyhow::Error::new(err).context("Upload worker failed"));
                    }
                }
            }
        }
        let mut tail = [0u8; 1];
        if source.read(&mut tail).await? != 0 {
            set.abort_all();
            bail!("Upload source changed size while being read; no message was sent");
        }
        while let Some(finished) = set.join_next().await {
            match finished {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    set.abort_all();
                    return Err(err);
                }
                Err(err) => {
                    set.abort_all();
                    return Err(anyhow::Error::new(err).context("Upload worker failed"));
                }
            }
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("Upload filename must be valid UTF-8")?;
        let id_str = file_id.to_string();
        Ok(if big {
            json!({"_":"inputFileBig","id":id_str,"parts":parts,"name":name})
        } else {
            let md5_hex = digest
                .map(|d| format!("{:x}", d.finalize()))
                .unwrap_or_default();
            json!({"_":"inputFile","id":id_str,"parts":parts,"name":name,"md5_checksum":md5_hex})
        })
    }

    pub(super) async fn download_file(
        &self,
        mut location: Value,
        destination: &Path,
        max_bytes: u64,
    ) -> Result<Value> {
        if max_bytes == 0 || max_bytes > 4 * 1024 * 1024 * 1024 {
            bail!("Download byte budget must be within 1 byte and 4 GiB");
        }
        let path = self.0.state.resolve_download_file(destination)?;
        if path.exists() {
            bail!("Download destination already exists; it was not overwritten");
        }
        let dc = location
            .as_object_mut()
            .and_then(|o| o.remove("_dc_id"))
            .and_then(|v| v.as_i64())
            .map(i32::try_from)
            .transpose()?;
        let bytes = Schema::global().encode_object(&location)?;
        let raw =
            tl::enums::InputFileLocation::from_bytes(&bytes).context("Invalid media location")?;
        let parent = path
            .parent()
            .context("Download destination has no parent")?;
        std::fs::create_dir_all(parent)?;
        // A private temporary file is published without replacement only after a
        // complete successful download. Cancellation drops the temporary file.
        let temp = tempfile::NamedTempFile::new_in(parent)?;
        let mut output = tokio::fs::File::from_std(temp.reopen()?);
        let total = self
            .download_chunks_ordered(
                raw.clone(),
                dc,
                max_bytes,
                &mut ChunkTarget::File(&mut output),
            )
            .await?;
        let total = if let Some(total) = total {
            total
        } else {
            // Fallback for CDN-redirected downloads.
            let location = Location { raw, dc };
            let mut download = self.0.client.iter_download(&location);
            let mut total = 0u64;
            while let Some(chunk) = download.next().await.context(
                "Media download failed; refresh the source message if its file reference expired",
            )? {
                total = total
                    .checked_add(chunk.len() as u64)
                    .context("Download size overflow")?;
                if total > max_bytes {
                    bail!("Media exceeded download byte budget; partial file was discarded");
                }
                output.write_all(&chunk).await?;
            }
            total
        };
        output.flush().await?;
        output.sync_all().await?;
        drop(output);
        temp.persist_noclobber(&path).map_err(|_| {
            anyhow::anyhow!("Could not publish download without replacing an existing file")
        })?;
        Ok(json!({"path":path,"bytes":total}))
    }
}

#[cfg(test)]
mod tests {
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
}
