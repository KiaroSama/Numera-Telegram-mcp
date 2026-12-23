//! Durable grammers Session implementation. Every key/update write is persisted
//! before acknowledging success; an exclusive lease prevents two sender pools
//! from reusing the same MTProto authorization key concurrently.
mod custody;
mod import;
mod transaction;
pub mod wire;
use crate::state::State;
use anyhow::{Context, Result, bail, ensure};
pub use custody::{check_deferred_custody, check_deferred_custody_with_config};
use fs2::FileExt;
use grammers_session::{BoxFuture, Session, SessionData, types::*};
pub(crate) use import::read_legacy_sqlite_readonly;
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};
pub(crate) use transaction::acquire_auth_leases;

struct DcOptionsIter<'a>(&'a std::collections::HashMap<i32, DcOption>);
impl serde::Serialize for DcOptionsIter<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        wire::dc_options::serialize_iter(self.0.values(), serializer)
    }
}
struct PeerInfosIter<'a>(&'a std::collections::HashMap<PeerId, PeerInfo>);
impl serde::Serialize for PeerInfosIter<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        wire::peer_infos::serialize_iter(self.0.values(), serializer)
    }
}
#[derive(Serialize)]
struct SnapshotRef<'a> {
    home_dc: i32,
    dc_options: DcOptionsIter<'a>,
    peer_infos: PeerInfosIter<'a>,
    #[serde(with = "wire::updates_state")]
    updates_state: &'a UpdatesState,
    authorization_source: &'a Option<String>,
    authorization_origin: &'a str,
}
fn find_self_peer_id(peers: &std::collections::HashMap<PeerId, PeerInfo>) -> Option<PeerId> {
    peers.values().find_map(|peer| {
        matches!(
            peer,
            PeerInfo::User {
                is_self: Some(true),
                ..
            }
        )
        .then(|| peer.id())
    })
}
#[derive(Serialize, Deserialize)]
struct Snapshot {
    home_dc: i32,
    #[serde(with = "wire::dc_options")]
    dc_options: Vec<DcOption>,
    #[serde(with = "wire::peer_infos")]
    peer_infos: Vec<PeerInfo>,
    #[serde(with = "wire::updates_state")]
    updates_state: UpdatesState,
    #[serde(default)]
    authorization_source: Option<String>,
    #[serde(default = "legacy_origin")]
    authorization_origin: String,
}
fn legacy_origin() -> String {
    "legacy".into()
}
#[derive(Debug)]
pub struct SessionError;
impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Private session storage failed; inspect the saved snapshot before retrying"
        )
    }
}
impl std::error::Error for SessionError {}
pub struct PersistentSession {
    data: Mutex<SessionData>,
    self_peer_id: Mutex<Option<PeerId>>,
    state: Arc<State>,
    name: String,
    _lease: File,
    auth_leases: Mutex<std::collections::HashMap<String, File>>,
    binding: Mutex<Option<String>>,
    origin: Mutex<String>,
    write_uncertain: AtomicBool,
    persisted: AtomicBool,
    health_changed: tokio::sync::Notify,
}
pub fn validate_label(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        bail!("Account label must contain 1-64 ASCII letters, digits, underscores or hyphens");
    }
    Ok(())
}
fn open_lease_file(path: &std::path::Path, create: bool) -> Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(create)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000);
    }
    if path
        .symlink_metadata()
        .is_ok_and(|m| !m.is_file() || m.file_type().is_symlink())
    {
        bail!("Invalid session lease file");
    }
    let file = options
        .open(path)
        .context("Cannot open private lease file")?;
    ensure!(file.metadata()?.is_file(), "Invalid lease file");
    Ok(file)
}

pub(crate) fn lock_session(state: &State, name: &str, create: bool) -> Result<File> {
    validate_label(name)?;
    let lease = open_lease_file(&state.root().join(format!("{name}.session.lock")), create)?;
    FileExt::try_lock_exclusive(&lease)
        .context("Account is already open; connect through its shared service")?;
    Ok(lease)
}

impl Snapshot {
    fn into_data(self) -> SessionData {
        SessionData {
            home_dc: self.home_dc,
            dc_options: self.dc_options.into_iter().map(|d| (d.id, d)).collect(),
            peer_infos: self.peer_infos.into_iter().map(|p| (p.id(), p)).collect(),
            updates_state: self.updates_state,
        }
    }
}

pub(crate) fn load_readonly_snapshot(
    state: &State,
    name: &str,
    generation: &str,
) -> Result<Option<SessionData>> {
    validate_label(name)?;
    let file = state.root().join(format!("{name}.session.json"));
    match file.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(meta) => ensure!(meta.is_file(), "Session state must be a regular file"),
    }
    let Some(bytes) = state.read_json_bytes_path_unlocked(&file)? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes)
        .context("Private state record must be UTF-8; existing bytes were preserved")?;
    let snapshot: Snapshot = serde_json::from_str(text)?;
    ensure!(
        snapshot
            .authorization_source
            .as_deref()
            .is_none_or(|source| source == generation),
        "Session belongs to a different configuration revision"
    );
    Ok(Some(snapshot.into_data()))
}

impl PersistentSession {
    pub(crate) fn label(&self) -> &str {
        &self.name
    }

    pub fn open(state: Arc<State>, name: &str) -> Result<Self> {
        let lease = lock_session(&state, name, true)?;
        let saved: Option<Snapshot> = state
            .read_json_as(&format!("{name}.session.json"))
            .context("Invalid session; preserved without resetting authorization")?;
        let has_snapshot = saved.is_some();
        let (data, binding, origin) = match saved {
            None => (SessionData::default(), None, "native".into()),
            Some(mut snapshot) => {
                let binding = snapshot.authorization_source.take();
                let origin = std::mem::take(&mut snapshot.authorization_origin);
                (snapshot.into_data(), binding, origin)
            }
        };
        let self_peer_id = find_self_peer_id(&data.peer_infos);
        let session = Self {
            data: Mutex::new(data),
            self_peer_id: Mutex::new(self_peer_id),
            state,
            name: name.to_owned(),
            _lease: lease,
            auth_leases: Mutex::new(std::collections::HashMap::new()),
            binding: Mutex::new(binding),
            origin: Mutex::new(origin),
            write_uncertain: AtomicBool::new(false),
            persisted: AtomicBool::new(has_snapshot),
            health_changed: tokio::sync::Notify::new(),
        };
        session.acquire_auth_leases(&*session.data()?)?;
        Ok(session)
    }
    fn data(&self) -> std::result::Result<MutexGuard<'_, SessionData>, SessionError> {
        self.check_health()?;
        let data = self.data.lock().map_err(|_| SessionError)?;
        self.check_health()?;
        Ok(data)
    }
    pub(crate) fn check_health(&self) -> std::result::Result<(), SessionError> {
        if self.write_uncertain.load(Ordering::Acquire) {
            Err(SessionError)
        } else {
            Ok(())
        }
    }
    pub(crate) async fn wait_for_write_uncertainty(&self) {
        loop {
            let changed = self.health_changed.notified();
            tokio::pin!(changed);
            // Register before checking the flag so a commit between the check
            // and awaiting cannot lose notify_waiters' notification.
            changed.as_mut().enable();
            if self.check_health().is_err() {
                return;
            }
            changed.await;
        }
    }
    fn persist(&self, data: &SessionData) -> std::result::Result<(), SessionError> {
        self.check_health()?;
        self.acquire_auth_leases(data).map_err(|_| SessionError)?;
        let binding = self.binding.lock().map_err(|_| SessionError)?.clone();
        let origin = self.origin.lock().map_err(|_| SessionError)?.clone();
        let snapshot = SnapshotRef {
            home_dc: data.home_dc,
            dc_options: DcOptionsIter(&data.dc_options),
            peer_infos: PeerInfosIter(&data.peer_infos),
            updates_state: &data.updates_state,
            authorization_source: &binding,
            authorization_origin: &origin,
        };
        self.state
            .write_json_as(&format!("{}.session.json", self.name), &snapshot)
            .map_err(|error| {
                if error
                    .downcast_ref::<crate::state::storage::DurabilityUncertain>()
                    .is_some()
                {
                    self.write_uncertain.store(true, Ordering::Release);
                    self.health_changed.notify_waiters();
                }
                SessionError
            })?;
        self.persisted.store(true, Ordering::Release);
        Ok(())
    }
    /// Import authorization from a legacy v1 StringSession.
    pub fn import_string_session(&self, text: &str) -> Result<()> {
        let mut current = self.data().map_err(anyhow::Error::new)?;
        let mut data = Self::clone_data(&current);
        if data.dc_options.values().any(|d| d.auth_key.is_some()) {
            bail!("Refusing to overwrite an existing authorization");
        }
        decode_string_into(text, &mut data)?;
        self.persist_import(&data)?;
        *current = data;
        Ok(())
    }
}

pub(crate) fn decode_string_session(text: &str) -> Result<SessionData> {
    let mut data = SessionData::default();
    decode_string_into(text, &mut data)?;
    Ok(data)
}

fn decode_string_into(text: &str, data: &mut SessionData) -> Result<()> {
    use base64::Engine;
    if !text.starts_with('1') {
        bail!("Unsupported StringSession version");
    }
    let bytes = base64::engine::general_purpose::URL_SAFE
        .decode(&text[1..])
        .context("Invalid StringSession encoding")?;
    let ip_len = match bytes.len() {
        263 => 4,
        275 => 16,
        _ => bail!("Invalid StringSession length"),
    };
    let dc = bytes[0] as i32;
    let port = u16::from_be_bytes(bytes[1 + ip_len..3 + ip_len].try_into()?);
    ensure!(port != 0, "StringSession datacenter port must not be zero");
    ensure!(
        bytes[3 + ip_len..].iter().any(|byte| *byte != 0),
        "StringSession authorization key must not be all zero"
    );
    let option = data
        .dc_options
        .get_mut(&dc)
        .context("Unsupported StringSession datacenter")?;
    if ip_len == 4 {
        let ip = std::net::Ipv4Addr::new(bytes[1], bytes[2], bytes[3], bytes[4]);
        option.ipv4 = std::net::SocketAddrV4::new(ip, port);
    } else {
        let ip = std::net::Ipv6Addr::from(<[u8; 16]>::try_from(&bytes[1..17])?);
        option.ipv6 = std::net::SocketAddrV6::new(ip, port, 0, 0);
    }
    option.auth_key = Some(bytes[3 + ip_len..].try_into()?);
    data.home_dc = dc;
    Ok(())
}
impl Session for PersistentSession {
    type Error = SessionError;
    fn home_dc_id(&self) -> std::result::Result<i32, SessionError> {
        Ok(self.data()?.home_dc)
    }
    fn set_home_dc_id(&self, id: i32) -> BoxFuture<'_, std::result::Result<(), SessionError>> {
        Box::pin(async move {
            let mut current = self.data()?;
            if self.persisted.load(Ordering::Acquire) && current.home_dc == id {
                return Ok(());
            }
            let mut candidate = Self::clone_data(&current);
            candidate.home_dc = id;
            self.persist(&candidate)?;
            *current = candidate;
            Ok(())
        })
    }
    fn dc_option(&self, id: i32) -> std::result::Result<Option<DcOption>, SessionError> {
        Ok(self.data()?.dc_options.get(&id).cloned())
    }
    fn set_dc_option(
        &self,
        option: &DcOption,
    ) -> BoxFuture<'_, std::result::Result<(), SessionError>> {
        let option = option.clone();
        Box::pin(async move {
            let mut current = self.data()?;
            if self.persisted.load(Ordering::Acquire)
                && current.dc_options.get(&option.id).is_some_and(|e| {
                    e.id == option.id
                        && e.ipv4 == option.ipv4
                        && e.ipv6 == option.ipv6
                        && e.auth_key == option.auth_key
                })
            {
                return Ok(());
            }
            let mut candidate = Self::clone_data(&current);
            candidate.dc_options.insert(option.id, option);
            self.persist(&candidate)?;
            *current = candidate;
            Ok(())
        })
    }
    fn peer(
        &self,
        id: PeerId,
    ) -> BoxFuture<'_, std::result::Result<Option<PeerInfo>, SessionError>> {
        Box::pin(async move {
            let data = self.data()?;
            Ok(if id == PeerId::self_user() {
                let cached = *self.self_peer_id.lock().map_err(|_| SessionError)?;
                if let Some(self_id) = cached
                    && let Some(peer) = data.peer_infos.get(&self_id)
                {
                    return Ok(Some(peer.clone()));
                }
                let found = data
                    .peer_infos
                    .values()
                    .find(|peer| {
                        matches!(
                            peer,
                            PeerInfo::User {
                                is_self: Some(true),
                                ..
                            }
                        )
                    })
                    .cloned();
                if let Some(ref peer) = found
                    && let Ok(mut slot) = self.self_peer_id.lock()
                {
                    *slot = Some(peer.id());
                }
                found
            } else {
                data.peer_infos.get(&id).cloned()
            })
        })
    }
    fn cache_peer(&self, peer: PeerInfo) -> BoxFuture<'_, std::result::Result<(), SessionError>> {
        Box::pin(async move {
            let mut current = self.data()?;
            let key = peer.id();
            let previous = current.peer_infos.get(&key).cloned();
            if let Some(existing) = &previous {
                let mut merged = existing.clone();
                merged.extend_info(&peer);
                if self.persisted.load(Ordering::Acquire) && existing == &merged {
                    return Ok(());
                }
                current.peer_infos.insert(key, merged);
            } else {
                current.peer_infos.insert(key, peer.clone());
            }
            if let Err(error) = self.persist(&current) {
                match previous {
                    Some(old) => {
                        current.peer_infos.insert(key, old);
                    }
                    None => {
                        current.peer_infos.remove(&key);
                    }
                }
                return Err(error);
            }
            if matches!(
                peer,
                PeerInfo::User {
                    is_self: Some(true),
                    ..
                }
            ) && let Ok(mut slot) = self.self_peer_id.lock()
            {
                *slot = Some(key);
            }
            Ok(())
        })
    }
    fn cache_peers(
        &self,
        peers: Vec<PeerInfo>,
    ) -> BoxFuture<'_, std::result::Result<(), SessionError>> {
        Box::pin(async move {
            if peers.is_empty() {
                return self.check_health();
            }
            let mut current = self.data()?;
            let mut backups: Vec<(PeerId, Option<PeerInfo>)> = Vec::new();
            let mut new_self = None;
            let mut changed = false;
            for peer in peers {
                let key = peer.id();
                let is_self = matches!(
                    peer,
                    PeerInfo::User {
                        is_self: Some(true),
                        ..
                    }
                );
                match current.peer_infos.get(&key) {
                    None => {
                        backups.push((key, None));
                        current.peer_infos.insert(key, peer);
                        changed = true;
                        if is_self {
                            new_self = Some(key);
                        }
                    }
                    Some(existing) => {
                        let mut merged = existing.clone();
                        merged.extend_info(&peer);
                        if existing != &merged {
                            backups.push((key, Some(existing.clone())));
                            current.peer_infos.insert(key, merged);
                            changed = true;
                            if is_self {
                                new_self = Some(key);
                            }
                        }
                    }
                }
            }
            if !changed && self.persisted.load(Ordering::Acquire) {
                return Ok(());
            }
            if let Err(error) = self.persist(&current) {
                for (key, previous) in backups.into_iter().rev() {
                    match previous {
                        Some(old) => {
                            current.peer_infos.insert(key, old);
                        }
                        None => {
                            current.peer_infos.remove(&key);
                        }
                    }
                }
                return Err(error);
            }
            if let Some(id) = new_self
                && let Ok(mut slot) = self.self_peer_id.lock()
            {
                *slot = Some(id);
            }
            Ok(())
        })
    }
    fn updates_state(&self) -> BoxFuture<'_, std::result::Result<UpdatesState, SessionError>> {
        Box::pin(async move { Ok(self.data()?.updates_state.clone()) })
    }
    fn set_update_state(
        &self,
        update: UpdateState,
    ) -> BoxFuture<'_, std::result::Result<(), SessionError>> {
        Box::pin(async move {
            let mut current = self.data()?;
            let previous = current.updates_state.clone();
            match update {
                UpdateState::All(state) => current.updates_state = state,
                UpdateState::Primary { pts, date, seq } => {
                    current.updates_state.pts = pts;
                    current.updates_state.date = date;
                    current.updates_state.seq = seq;
                }
                UpdateState::Secondary { qts } => current.updates_state.qts = qts,
                UpdateState::Channel { id, pts } => {
                    current.updates_state.channels.retain(|c| c.id != id);
                    current
                        .updates_state
                        .channels
                        .push(ChannelState { id, pts });
                }
            }
            if let Err(error) = self.persist(&current) {
                current.updates_state = previous;
                return Err(error);
            }
            Ok(())
        })
    }
}
