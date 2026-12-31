//! Private metadata-only size-rotated JSONL audit log for message deletions
//! under `<state_dir>/deletion_audit.jsonl` (Chigwell #375). Never logs message text.
use super::State;
use anyhow::{Context, Result};
use serde_json::json;
use std::io::Write;

const MAX_DELETION_AUDIT_BYTES: u64 = 4 * 1024 * 1024;
const AUDIT_FILE: &str = "deletion_audit.jsonl";
const AUDIT_ROTATED: &str = "deletion_audit.jsonl.1";

impl State {
    /// Append one metadata-only deletion audit entry with private file permissions
    /// and bounded size rotation. Errors are logged at `debug` without leaking text.
    pub fn record_deletion_audit(
        &self,
        account: &str,
        tool: &str,
        chat_id: &str,
        message_ids: &[i64],
        revoke: bool,
        outcome: &str,
    ) {
        let _ =
            self.try_record_deletion_audit(account, tool, chat_id, message_ids, revoke, outcome);
    }

    pub(crate) fn try_record_deletion_audit(
        &self,
        account: &str,
        tool: &str,
        chat_id: &str,
        message_ids: &[i64],
        revoke: bool,
        outcome: &str,
    ) -> Result<()> {
        let _lock = self.state_lock()?;
        let path = self.root().join(AUDIT_FILE);
        let rotated = self.root().join(AUDIT_ROTATED);
        let bounded_ids: Vec<i64> = message_ids.iter().copied().take(200).collect();
        let entry = json!({
            "ts": crate::time::now_utc_rfc3339(),
            "account": account,
            "tool": tool,
            "chat_id": chat_id,
            "count": message_ids.len(),
            "message_ids": bounded_ids,
            "revoke": revoke,
            "outcome": outcome,
        });
        let mut line = serde_json::to_vec(&entry)?;
        line.push(b'\n');
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if !meta.is_file() || crate::fs_private::is_reparse_or_symlink(&meta) {
                anyhow::bail!("Deletion audit path is not a regular file");
            }
            if meta.len().saturating_add(line.len() as u64) > MAX_DELETION_AUDIT_BYTES {
                if let Ok(rot_meta) = std::fs::symlink_metadata(&rotated) {
                    if !rot_meta.is_file() || crate::fs_private::is_reparse_or_symlink(&rot_meta) {
                        anyhow::bail!("Rotated deletion audit path is not a regular file");
                    }
                    std::fs::remove_file(&rotated)
                        .context("Cannot replace rotated deletion audit log")?;
                }
                std::fs::rename(&path, &rotated).context("Cannot rotate deletion audit log")?;
                let _ = super::storage::restrict(&rotated, false);
            }
        }
        let mut file = super::storage::options(true, true)
            .create(true)
            .append(true)
            .open(&path)
            .context("Cannot open deletion audit log")?;
        let file_meta = file.metadata()?;
        anyhow::ensure!(
            file_meta.is_file() && !crate::fs_private::is_reparse_or_symlink(&file_meta),
            "Deletion audit path is not a regular file"
        );
        super::storage::restrict(&path, false)?;
        file.write_all(&line)?;
        file.sync_all()?;
        Ok(())
    }
}
