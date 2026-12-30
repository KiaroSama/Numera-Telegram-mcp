mod legacy_decode;
use legacy_decode::{convert, hash, key_bytes, parse};
mod binding_upgrade;
pub(super) mod locks;
mod receipts;
use locks::{check_store_paths, migration_lock, validate_lock_path};
mod snapshot;
mod status;
pub(super) mod strict_json;
use receipts::validate_backup;
pub use snapshot::restore_pre_upgrade_v2_snapshot;
pub(crate) use status::custody_startup_error;
pub use status::{CustodyUpgrade, CustodyUpgradeRefusal};

use super::{MAX_BYTES, metadata, plain_file, private_directory, read_private, write_atomic};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use numera_grammers_secret_chat::{
    binding::AuthorizationBinding,
    binding_migration::LegacyAuthorizationBinding,
    chat::{Chat, ChatState, DhRecord, Envelope, Exchange, Outgoing, ServiceDelivery},
    crypto::SharedKey,
    custody::{CustodyLimits, CustodyStorage},
    dh::SecretExponent,
    error::CloseReason,
    ingress::EncryptedIngressStorage,
    storage::{MemoryStorage, SecretRecord, State, Storage, StoreMode},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};
use zeroize::Zeroizing;

const SOURCES: [&str; 5] = [
    "",
    "-history.json",
    "-media.json",
    ".owner.json",
    "-consumer.json",
];

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    version: u32,
    authorization: String,
    backup: String,
    sha256: BTreeMap<String, String>,
}

pub(crate) fn custody_dir(root: &Path) -> Result<PathBuf> {
    ensure!(
        !root.components().any(|c| matches!(c, Component::ParentDir)),
        "Secret-chat state root contains traversal"
    );
    let root = std::path::absolute(root)?;
    for ancestor in root.ancestors() {
        ensure!(
            metadata(ancestor)?.is_some_and(|m| m.is_dir()),
            "Secret-chat state root is not a regular directory"
        );
    }
    let path = root.canonicalize()?.join("secret-chats");
    if let Some(m) = metadata(&path)? {
        ensure!(
            m.is_dir(),
            "Cannot verify deferred secret-chat custody; its directory is not regular"
        );
    }
    Ok(path)
}

pub(crate) fn legacy_owner(directory: &Path, label: &str) -> Result<Option<i64>> {
    let path = directory.join(format!("{label}.owner.json"));
    let Some(bytes) = read_private(&path, 16 * 1024)? else {
        return Ok(None);
    };
    let record = parse(&bytes, "Legacy secret-chat owner record is invalid")?;
    Ok(Some(
        record["user_id"]
            .as_i64()
            .filter(|id| *id > 0)
            .context("Legacy secret-chat owner identity is invalid")?,
    ))
}

pub(crate) fn has_legacy(directory: &Path, label: &str) -> Result<bool> {
    let mut found = false;
    for suffix in SOURCES {
        found |= plain_file(&directory.join(format!("{label}{suffix}")))?;
    }
    Ok(found)
}

/// Import legacy data for a caller-verified authorization, retaining the original files.
pub fn migrate_legacy(
    root: &Path,
    label: &str,
    binding: &AuthorizationBinding,
) -> Result<Option<EncryptedIngressStorage>> {
    open_store_with_legacy(root, label, binding, None, false)
}

pub(crate) fn migrate_legacy_with_v1(
    root: &Path,
    label: &str,
    binding: &AuthorizationBinding,
    legacy_binding: Option<&LegacyAuthorizationBinding>,
) -> Result<Option<EncryptedIngressStorage>> {
    open_store_with_legacy(root, label, binding, legacy_binding, false)
}

#[cfg(test)]
pub(crate) fn open_store(
    root: &Path,
    label: &str,
    binding: &AuthorizationBinding,
    create: bool,
) -> Result<Option<EncryptedIngressStorage>> {
    open_store_with_legacy(root, label, binding, None, create)
}

pub fn open_store_with_legacy(
    root: &Path,
    label: &str,
    binding: &AuthorizationBinding,
    legacy_binding: Option<&LegacyAuthorizationBinding>,
    create: bool,
) -> Result<Option<EncryptedIngressStorage>> {
    Ok(
        open_store_with_status(root, label, binding, legacy_binding, create)?
            .map(|(store, _)| store),
    )
}

pub(super) fn open_store_with_status(
    root: &Path,
    label: &str,
    binding: &AuthorizationBinding,
    legacy_binding: Option<&LegacyAuthorizationBinding>,
    create: bool,
) -> Result<Option<(EncryptedIngressStorage, CustodyUpgrade)>> {
    crate::session::validate_label(label)?;
    binding.validate()?;
    let directory = custody_dir(root)?;
    if metadata(&directory)?.is_none() {
        if !create {
            return Ok(None);
        }
        private_directory(&directory)?;
    }
    let lock = directory.join(format!("{label}.migrate.lock"));
    let encrypted = directory.join(format!("{label}.v1.enc"));
    let key = directory.join(format!("{label}.store.key"));
    let receipt = directory.join(format!("{label}.migration.json"));
    validate_lock_path(&lock).context(CustodyUpgradeRefusal::InvalidMigrationLock)?;
    for file in [&encrypted, &key, &receipt] {
        plain_file(file)?;
    }
    if !create
        && !plain_file(&encrypted)?
        && !plain_file(&receipt)?
        && !has_legacy(&directory, label)?
    {
        return Ok(None);
    }
    let _guard = migration_lock(&lock)?;
    let legacy = has_legacy(&directory, label)?;
    snapshot::validate_sidecars(&directory, label)?;
    if let Some(owner) = legacy_owner(&directory, label)? {
        ensure!(
            owner == binding.user_id(),
            "Legacy secret-chat custody belongs to another Telegram user"
        );
    }
    let saved_receipt = read_private(&receipt, 16 * 1024)?
        .map(|bytes| {
            strict_json::from_slice::<Receipt>(&bytes)
                .context(CustodyUpgradeRefusal::InvalidLegacyMetadata)
        })
        .transpose()?;
    if let Some(saved) = &saved_receipt {
        let matches_v2 = saved.authorization == binding.digest();
        let matches_v1 = legacy_binding.is_some_and(|old| saved.authorization == old.fingerprint());
        ensure!(
            saved.version == 1 && (matches_v2 || matches_v1),
            "Secret-chat migration receipt does not match the authorization"
        );
    }
    if plain_file(&encrypted)? {
        ensure!(
            !legacy || saved_receipt.is_some(),
            "Existing encrypted secret-chat store has no migration receipt for the legacy data"
        );

        // Validate every known prerequisite before rebinding the custody file.
        if let Some(saved) = &saved_receipt {
            receipts::preflight_upgrade(&directory, label, saved)?;
        }
        let bytes = key_bytes(&key, false)?;
        check_store_paths(&encrypted)?;
        if let Some(old) = legacy_binding {
            binding_upgrade::upgrade(&directory, label, &encrypted, *bytes, old, binding)
                .context("Cannot upgrade legacy encrypted secret-chat custody binding to v2")?;
        }
        let (store, upgrade) =
            binding_upgrade::open_existing(&directory, label, &encrypted, &bytes, binding)?;
        if let Some(saved) = saved_receipt {
            receipts::apply_upgrade(&directory, label, &receipt, &saved, &binding.digest())?;
        }
        crate::state::storage::sync_directory(&directory)?;
        return Ok(Some((store, upgrade)));
    }
    if !legacy {
        ensure!(
            saved_receipt.is_none(),
            "Migrated secret-chat store is missing"
        );
        if !create {
            return Ok(None);
        }
        let bytes = key_bytes(&key, true)?;
        snapshot::mark(&directory, binding, &bytes, snapshot::Kind::Fresh)?;
        return Ok(Some((
            EncryptedIngressStorage::open(encrypted, *bytes, binding.clone(), MAX_BYTES)?,
            CustodyUpgrade::Fresh,
        )));
    }

    let mut files = BTreeMap::new();
    for suffix in SOURCES {
        if let Some(bytes) = read_private(&directory.join(format!("{label}{suffix}")), MAX_BYTES)? {
            files.insert(suffix, Zeroizing::new(bytes));
        }
    }
    let source = files
        .get("")
        .context("Legacy secret-chat sidecars exist without their key store")?;
    let mut state = convert(
        &parse(source, "Legacy secret-chat store contains invalid JSON")?,
        binding,
    )?;
    // The strong journal requires a schema marker when converting a nonempty state.
    state.private_records.insert(
        "ingress/journal-v1".into(),
        SecretRecord::new(serde_json::to_vec(
            &json!({"version":1,"checkpoint":null,"next_id":1,"batches":[],"paused":false}),
        )?),
    );
    let outputs = receipts::sidecars(&files, &state.settings)?;
    for (suffix, bytes) in &outputs {
        if let Some(existing) =
            read_private(&directory.join(format!("{label}{suffix}")), MAX_BYTES)?
        {
            ensure!(
                saved_receipt.is_some() && existing == **bytes,
                "Secret-chat migration would overwrite an existing sidecar"
            );
        }
    }
    state
        .validate()
        .context("Migrated secret-chat state is invalid")?;
    // Generate custody controls before publishing the encrypted state.
    state = {
        let authorization = binding.digest();
        let mut empty = State::empty(authorization.clone())?;
        empty.mode = StoreMode::Ingress;
        let mut memory = MemoryStorage::default();
        memory.commit(&empty)?;
        let limits = CustodyLimits::new(4096, MAX_BYTES, 30.0 * 86400.0)?;
        let mut custody = CustodyStorage::new(memory, authorization, limits)?;
        custody
            .commit(&state)
            .context("Cannot initialize migrated secret-chat custody")?;
        custody
            .load()?
            .context("Migrated custody state is missing")?
    };
    let base = directory.join("legacy-backups");
    private_directory(&base)?;
    let mut saved_receipt = match saved_receipt {
        Some(saved) => {
            let original = validate_backup(&base, &saved)?;
            ensure!(
                SOURCES.into_iter().all(|suffix| {
                    saved.sha256.get(&format!("{original}{suffix}"))
                        == files.get(suffix).map(|bytes| hash(bytes)).as_ref()
                }),
                "Legacy secret-chat files changed since backup"
            );
            saved
        }
        None => {
            let backup = format!(
                "{label}-{}",
                crate::time::format_utc_compact(jiff::Timestamp::now())
            );
            let destination = base.join(&backup);
            fs::create_dir(&destination)
                .context("Cannot create a new secret-chat migration backup")?;
            crate::state::storage::restrict(&destination, true)?;
            for (suffix, bytes) in &files {
                let path = destination.join(format!("{label}{suffix}"));
                receipts::backup_file(&path, bytes)?;
            }
            crate::state::storage::sync_directory(&destination)?;
            crate::state::storage::sync_directory(&base)?;
            let saved = Receipt {
                version: 1,
                authorization: binding.digest(),
                backup,
                sha256: files
                    .iter()
                    .map(|(suffix, bytes)| (format!("{label}{suffix}"), hash(bytes)))
                    .collect(),
            };
            validate_backup(&base, &saved)?;
            write_atomic(&receipt, &serde_json::to_vec(&saved)?, false)?;
            saved
        }
    };
    let bytes = key_bytes(&key, true)?;
    let stage = tempfile::tempdir_in(&directory)?;
    let staged_store = stage.path().join("state.enc");
    let mut store =
        EncryptedIngressStorage::open(&staged_store, *bytes, binding.clone(), MAX_BYTES)?;
    store
        .commit(&state)
        .context("Cannot commit migrated secret-chat state")?;
    drop(store);
    crate::state::storage::restrict(&staged_store, false)?;
    for (suffix, bytes) in &outputs {
        let output = directory.join(format!("{label}{suffix}"));
        if !plain_file(&output)? {
            write_atomic(&output, bytes, false)?;
        }
    }
    if saved_receipt.authorization != binding.digest() {
        saved_receipt.authorization = binding.digest();
        write_atomic(&receipt, &serde_json::to_vec(&saved_receipt)?, true)?;
    }
    snapshot::mark(&directory, binding, &bytes, snapshot::Kind::SourceMigration)?;
    // Publish the complete store last; the receipt permits an interrupted migration to resume.
    tempfile::TempPath::try_from_path(staged_store)?
        .persist_noclobber(&encrypted)
        .map_err(|error| error.error)
        .context("Cannot publish migrated secret-chat state")?;
    crate::state::storage::sync_directory(&directory)?;
    ensure!(
        saved_receipt.authorization == binding.digest(),
        "Secret-chat migration authorization changed"
    );
    drop(stage);
    Ok(Some((
        EncryptedIngressStorage::open(encrypted, *bytes, binding.clone(), MAX_BYTES)?,
        CustodyUpgrade::Ready { snapshot: false },
    )))
}
