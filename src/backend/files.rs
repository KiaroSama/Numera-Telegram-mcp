use super::*;
use crate::state::FileAccess;
use grammers_client::media::Downloadable;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicU64;
use tl::Deserializable;
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufWriter},
    sync::{Semaphore, mpsc},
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
    let big_req = big.then(|| tl::functions::upload::SaveBigFilePart {
        file_id,
        file_part: part,
        file_total_parts: total_parts,
        bytes: Vec::new(),
    });
    let small_req = (!big).then(|| tl::functions::upload::SaveFilePart {
        file_id,
        file_part: part,
        bytes: Vec::new(),
    });
    let (mut big_req, mut small_req) = (big_req, small_req);
    if let Some(req) = &mut big_req {
        req.bytes = bytes;
    } else if let Some(req) = &mut small_req {
        req.bytes = bytes;
    }
    for attempt in 0..=MAX_PART_RETRIES {
        let result = if let Some(req) = &big_req {
            client.invoke(req).await
        } else {
            client
                .invoke(small_req.as_ref().expect("small request"))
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
                    crate::metrics::inc_flood_waits();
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
                    crate::metrics::inc_flood_waits();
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
    Channel(&'a mpsc::Sender<Vec<u8>>),
}

impl ChunkTarget<'_> {
    async fn write_chunk(&mut self, chunk: Vec<u8>) -> Result<()> {
        match self {
            Self::Memory(buf) => {
                buf.extend_from_slice(&chunk);
                Ok(())
            }
            Self::Channel(tx) => tx
                .send(chunk)
                .await
                .map_err(|_| anyhow::anyhow!("Download file writer stopped unexpectedly")),
        }
    }
}

fn spawn_file_writer(
    file: tokio::fs::File,
) -> (
    mpsc::Sender<Vec<u8>>,
    tokio::task::JoinHandle<Result<tokio::fs::File>>,
) {
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(4);
    let handle = tokio::spawn(async move {
        let mut writer = BufWriter::with_capacity(2 * 1024 * 1024, file);
        while let Some(chunk) = rx.recv().await {
            writer.write_all(&chunk).await?;
        }
        writer.flush().await?;
        Ok(writer.into_inner())
    });
    (tx, handle)
}

fn strip_expected_size(location: &mut Value) -> Option<u64> {
    location
        .as_object_mut()
        .and_then(|o| o.remove("_expected_size"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
        .filter(|size| *size > 0)
}

struct ActiveTransferGuard;

impl ActiveTransferGuard {
    fn start() -> Self {
        crate::metrics::transfer_started();
        Self
    }
}

impl Drop for ActiveTransferGuard {
    fn drop(&mut self) {
        crate::metrics::transfer_finished();
    }
}

impl Native {
    async fn download_chunks_ordered(
        &self,
        raw: Arc<tl::enums::InputFileLocation>,
        initial_dc: Option<i32>,
        max_bytes: u64,
        expected_size: Option<u64>,
        target: &mut ChunkTarget<'_>,
    ) -> Result<Option<u64>> {
        let mut dc = match initial_dc {
            Some(dc) => dc,
            None => self.0.session.home_dc_id()?,
        };
        self.authorize_dc(dc).await?;

        // Fetch part 0 first to resolve FILE_MIGRATE_X and fast-path small files in 1 RTT.
        let first = match download_part_with_retry(&self.0.client, dc, raw.as_ref(), 0).await {
            Ok(outcome) => outcome,
            Err(err) => {
                if let Some(target_dc) = file_migrate_dc(&err) {
                    crate::metrics::inc_file_migrations();
                    self.authorize_dc(target_dc).await?;
                    dc = target_dc;
                    download_part_with_retry(&self.0.client, dc, raw.as_ref(), 0)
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
        if let Some(expected) = expected_size.filter(|s| *s <= max_bytes) {
            sink.eof_part = (expected - 1) / CHUNK_SIZE as u64;
        }
        for ready in sink.insert(0, chunk0)? {
            target.write_chunk(ready).await?;
        }
        if sink.is_complete() {
            return Ok(Some(sink.total_bytes));
        }

        let workers =
            parse_worker_count(std::env::var("TELEGRAM_DOWNLOAD_WORKERS").ok().as_deref());
        let window = (workers as u64 * 2).max(16);
        let next_dispatch = Arc::new(AtomicU64::new(1));
        let eof_part = Arc::new(AtomicU64::new(sink.eof_part));
        let mut deferred_errors: BTreeMap<u64, anyhow::Error> = BTreeMap::new();
        let mut set: JoinSet<(u64, Result<DownloadChunkOutcome>)> = JoinSet::new();
        let spawn_next = |set: &mut JoinSet<(u64, Result<DownloadChunkOutcome>)>,
                          client: Client,
                          raw: Arc<tl::enums::InputFileLocation>,
                          dc: i32,
                          next_dispatch: Arc<AtomicU64>,
                          eof_part: Arc<AtomicU64>,
                          sink_next: u64| {
            let candidate = next_dispatch.load(Ordering::Acquire);
            if candidate > eof_part.load(Ordering::Acquire)
                || candidate >= sink_next.saturating_add(window)
            {
                return false;
            }
            let part = next_dispatch.fetch_add(1, Ordering::AcqRel);
            if part > eof_part.load(Ordering::Acquire) {
                return false;
            }
            let max_offset = part.saturating_mul(CHUNK_SIZE as u64);
            if max_offset >= max_bytes.saturating_add(CHUNK_SIZE as u64)
                || expected_size.is_some_and(|s| s <= max_bytes && max_offset >= s)
            {
                return false;
            }
            set.spawn(async move {
                let outcome = match i64::try_from(max_offset) {
                    Ok(offset) => download_part_with_retry(&client, dc, raw.as_ref(), offset)
                        .await
                        .context(
                            "Media download failed; refresh the source message if its file reference expired",
                        ),
                    Err(_) => Err(anyhow::anyhow!("Download offset overflow")),
                };
                (part, outcome)
            });
            true
        };

        for _ in 0..workers {
            if !spawn_next(
                &mut set,
                self.0.client.clone(),
                Arc::clone(&raw),
                dc,
                Arc::clone(&next_dispatch),
                Arc::clone(&eof_part),
                sink.next_part,
            ) {
                break;
            }
        }

        while let Some(joined) = set.join_next().await {
            let (part, result) = match joined {
                Ok(pair) => pair,
                Err(err) => {
                    set.abort_all();
                    return Err(anyhow::Error::new(err).context("Download worker failed"));
                }
            };
            let outcome = match result {
                Ok(outcome) => outcome,
                Err(err) => {
                    let current_eof = eof_part.load(Ordering::Acquire);
                    if part > current_eof {
                        continue;
                    }
                    if part == sink.next_part {
                        set.abort_all();
                        return Err(err);
                    }
                    deferred_errors.insert(part, err);
                    continue;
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
            let current_eof = eof_part.load(Ordering::Acquire);
            if current_eof != NO_EOF {
                deferred_errors.retain(|p, _| *p <= current_eof);
            }
            if let Some(err) = deferred_errors.remove(&sink.next_part)
                && sink.next_part <= current_eof
            {
                set.abort_all();
                return Err(err);
            }
            // Refill worker pool BEFORE sending/writing ready chunks so RPCs stay saturated.
            while set.len() < workers && sink.eof_part >= next_dispatch.load(Ordering::Acquire) {
                if !spawn_next(
                    &mut set,
                    self.0.client.clone(),
                    Arc::clone(&raw),
                    dc,
                    Arc::clone(&next_dispatch),
                    Arc::clone(&eof_part),
                    sink.next_part,
                ) {
                    break;
                }
            }
            for chunk in ready {
                if let Err(err) = target.write_chunk(chunk).await {
                    set.abort_all();
                    return Err(err);
                }
            }
            if expected_size.is_some_and(|s| s > 1024 * 1024) || sink.total_bytes > 1024 * 1024 {
                let total = expected_size.map(|s| s as f64);
                crate::server::request_context::report_progress(
                    sink.total_bytes as f64,
                    total,
                    "downloading",
                    false,
                )
                .await;
            }
            if sink.is_complete() {
                set.abort_all();
                break;
            }
        }
        if let Some((_, err)) = deferred_errors
            .into_iter()
            .find(|(p, _)| *p <= eof_part.load(Ordering::Acquire))
        {
            return Err(err);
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
        let _active_transfer = ActiveTransferGuard::start();
        let expected_size = strip_expected_size(&mut location);
        let dc = location
            .as_object_mut()
            .and_then(|object| object.remove("_dc_id"))
            .and_then(|value| value.as_i64())
            .map(i32::try_from)
            .transpose()?;
        let raw = Arc::new(tl::enums::InputFileLocation::from_bytes(
            &Schema::global().encode_object(&location)?,
        )?);
        let capacity = expected_size.map_or(0, |s| s.min(max_bytes) as usize);
        let mut bytes = Vec::with_capacity(capacity);
        if self
            .download_chunks_ordered(
                Arc::clone(&raw),
                dc,
                max_bytes,
                expected_size,
                &mut ChunkTarget::Memory(&mut bytes),
            )
            .await?
            .is_some()
        {
            return Ok(bytes);
        }
        // Fallback for CDN-redirected downloads.
        bytes.clear();
        let mut download = self.0.client.iter_download(&Location {
            raw: (*raw).clone(),
            dc,
        });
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
        let _active_transfer = ActiveTransferGuard::start();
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
            if size > 1024 * 1024 {
                crate::server::request_context::report_progress(
                    total as f64,
                    Some(size as f64),
                    "uploading",
                    false,
                )
                .await;
            }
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
        let _active_transfer = ActiveTransferGuard::start();
        let path = self.0.state.resolve_download_file(destination)?;
        if path.exists() {
            bail!("Download destination already exists; it was not overwritten");
        }
        let expected_size = strip_expected_size(&mut location);
        let dc = location
            .as_object_mut()
            .and_then(|o| o.remove("_dc_id"))
            .and_then(|v| v.as_i64())
            .map(i32::try_from)
            .transpose()?;
        let bytes = Schema::global().encode_object(&location)?;
        let raw = Arc::new(
            tl::enums::InputFileLocation::from_bytes(&bytes).context("Invalid media location")?,
        );
        let parent = path
            .parent()
            .context("Download destination has no parent")?;
        std::fs::create_dir_all(parent)?;
        // Anchor the verified parent directory before staging so symlink swaps
        // during long downloads cannot escape the authorized root.
        let upload = crate::transfer::files::Upload::new(&self.0.state, &path)?;
        let file = tokio::fs::File::from_std(upload.writer()?);
        let (tx, writer_task) = spawn_file_writer(file);
        let download_result = self
            .download_chunks_ordered(
                Arc::clone(&raw),
                dc,
                max_bytes,
                expected_size,
                &mut ChunkTarget::Channel(&tx),
            )
            .await;
        drop(tx);
        let mut output = writer_task
            .await
            .context("Download file writer task failed")??;
        let total = download_result?;
        let total = if let Some(total) = total {
            total
        } else {
            // Rewind and truncate partial pre-redirect chunks before CDN fallback.
            output.set_len(0).await?;
            output.seek(std::io::SeekFrom::Start(0)).await?;
            let location = Location {
                raw: (*raw).clone(),
                dc,
            };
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
        upload.publish(&self.0.state).map_err(|_| {
            anyhow::anyhow!("Could not publish download without replacing an existing file")
        })?;
        Ok(json!({"path":path,"bytes":total}))
    }
}

#[cfg(test)]
#[path = "../../tests/unit/backend_files.rs"]
mod tests;
