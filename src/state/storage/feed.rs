use super::*;

/// Recover only the uncommitted, bounded tail left by an interrupted append.
/// Newline-terminated records are never rewritten, even if corrupt. A complete
/// final JSON object is preserved by adding its missing separator.
pub(super) fn rotated_feed_path(path: &Path) -> std::path::PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".1");
    std::path::PathBuf::from(os)
}

pub(super) fn repair_feed_tail(path: &Path) -> Result<u64> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || crate::fs_private::is_reparse_or_symlink(&metadata) {
        bail!("Event feed is not a regular file");
    }
    let mut file = options(true, true).open(path)?;
    let length = file.metadata()?.len();
    let start = length.saturating_sub(65_537);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    Read::by_ref(&mut file)
        .take(65_538)
        .read_to_end(&mut tail)?;
    if file.metadata()?.len() != length || tail.len() as u64 != length - start {
        bail!("Event feed changed during recovery; existing bytes were preserved");
    }
    if tail.is_empty() || tail.last() == Some(&b'\n') {
        return Ok(length);
    }
    let after_separator = match tail.iter().rposition(|byte| *byte == b'\n') {
        Some(index) => index + 1,
        None if start == 0 => 0,
        None => bail!("Event feed tail exceeds its byte budget; existing bytes were preserved"),
    };
    let fragment = &tail[after_separator..];
    if fragment.len() > 65_536 {
        bail!("Event feed tail exceeds its byte budget; existing bytes were preserved");
    }
    if serde_json::from_slice::<Value>(fragment).is_ok_and(|value| value.is_object()) {
        append_transaction(&mut file, |file| {
            file.write_all(b"\n")?;
            file.sync_data()
        })?;
        Ok(length + 1)
    } else {
        let committed_length = start + after_separator as u64;
        file.set_len(committed_length)?;
        file.sync_data()?;
        Ok(committed_length)
    }
}

pub(super) fn feed_expired(path: &Path, max_age: u64) -> Result<bool> {
    let file = options(true, false).open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        bail!("Event feed is not a regular file");
    }
    let mut first = String::new();
    BufReader::new(file).take(65_537).read_line(&mut first)?;
    if first.trim_end_matches('\n').len() > 65_536 {
        bail!("Event feed record exceeds its byte budget");
    }
    if first.trim().is_empty() {
        return Ok(metadata.modified()?.elapsed().unwrap_or_default().as_secs() > max_age);
    }
    let record: Value = serde_json::from_str(&first)
        .context("Event feed first record is invalid; existing bytes were preserved")?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    Ok(record["ts"]
        .as_f64()
        .filter(|value| value.is_finite())
        .map(|timestamp| now - timestamp > max_age as f64)
        .unwrap_or(metadata.modified()?.elapsed().unwrap_or_default().as_secs() > max_age))
}
