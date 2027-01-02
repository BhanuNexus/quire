// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

pub mod net;
pub mod s3;
pub mod sigv4;
pub mod webdav;
pub mod xml;

#[cfg(feature = "mock-server")]
pub mod mock;

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use quire_base::fs::{Options, write_atomic};
use serde::{Deserialize, Serialize};

use crate::compact::{Manifest, Policy};
use crate::crypto::{CryptoError, WrappedKey};
use crate::folder::{Compacted, FolderTransport};
use crate::keyring::{DeviceRecord, EpochRecord, KeySet};
use crate::protocol::{Content, DeviceId, FileId, LanePos, PushOutcome, RevId, Revision, Sealing, SpaceId};
use crate::transport::{Fork, Transport, TransportError};

pub use s3::{S3Config, S3Credentials, S3Store};
pub use webdav::{WebDavConfig, WebDavCredentials, WebDavStore};
pub use zeroize::Zeroizing;

pub const ROOT: &str = "quire-sync";
pub const FORMAT: u32 = 3;
pub const LEVEL_HARDENED: u32 = 4;
pub const READER: u32 = 4;
pub const MAX_OBJECT: u64 = 64 * 1024 * 1024;
const MAX_METADATA_OBJECT: u64 = 256 * 1024;
const PARALLEL: usize = 8;
const MAX_FETCH_PER_PASS: u64 = 50_000;
const OBJECTS_HELD_IN_MEMORY: u64 = 32;
const MAX_FETCH_BYTES_PER_PASS: u64 = 256 * 1024 * 1024;
const LOST_RETRIED_AT_ONCE: usize = 16;
const CALLED_MISSING_AFTER: Duration = Duration::from_mins(10);
const TIP_MAY_EXCEED_OBJECTS_BY: u64 = 64;
const MAX_DEVICES: usize = 1000;
const MAX_VAULTS_LISTED: usize = 100;
const MAGIC: &[u8] = b"quire-rev/1\n";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("{0}")]
    Offline(String),
    #[error("{0}")]
    Auth(String),
    #[error("{0}")]
    ClockSkew(String),
    #[error("{0}")]
    Config(String),
    #[error("this storage doesn't support conditional writes")]
    NoConditional,
    #[error("{0}")]
    Refused(String),
}

impl From<StoreError> for TransportError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::Offline(m) => Self::Offline(m),
            e => Self::Refused(e.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub etag: String,
    pub stamp: String,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Put {
    Done,
    Exists,
}

pub trait ObjectStore: Send + Sync + std::fmt::Debug {
    fn get(&self, key: &str, limit: u64) -> Result<Option<Vec<u8>>, StoreError>;
    fn exists(&self, key: &str) -> Result<bool, StoreError>;
    fn put(&self, key: &str, body: &[u8], create_only: bool) -> Result<Put, StoreError>;
    fn list(&self, dir: &str) -> Result<Vec<Entry>, StoreError>;
    fn delete(&self, key: &str) -> Result<(), StoreError>;
    fn describe(&self) -> String;
    fn etag_tracks_content(&self) -> bool {
        false
    }
}

pub fn clean_prefix(p: &str) -> Result<String, StoreError> {
    let t = p.trim().trim_matches('/');
    if t.is_empty() {
        return Ok(String::new());
    }
    if !quire_base::path::Rule::BucketPrefix.accepts(t) {
        return Err(StoreError::Config(format!("“{p}” isn't a usable folder name in the bucket")));
    }
    Ok(t.to_string())
}

pub fn is_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn space_dir(space: &SpaceId) -> String {
    format!("{ROOT}/{space}/")
}

fn object_key(space: &SpaceId, device: &DeviceId, n: u64) -> String {
    format!("{ROOT}/{space}/devices/{device}/{n:012}.rev")
}

fn tip_key(space: &SpaceId, device: &DeviceId) -> String {
    format!("{ROOT}/{space}/tips/{device}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SpaceFile {
    format: u32,
    space: SpaceId,
    created: i64,
    wrapped_key: WrappedKey,
    min_reader: u32,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSpaceInfo {
    pub space: SpaceId,
    pub created: i64,
    pub devices: usize,
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn put_new(store: &dyn ObjectStore, key: &str, body: &[u8], conditional: &AtomicBool) -> Result<Put, StoreError> {
    if conditional.load(Ordering::Relaxed) {
        match store.put(key, body, true) {
            Err(StoreError::NoConditional) => conditional.store(false, Ordering::Relaxed),
            r => return r,
        }
    }
    if store.exists(key)? {
        return Ok(Put::Exists);
    }
    store.put(key, body, false)
}

pub fn create_space(store: &dyn ObjectStore, space: &SpaceId, key: &WrappedKey) -> Result<(), TransportError> {
    create_space_at(store, space, key, FORMAT)
}

pub fn create_space_at(store: &dyn ObjectStore, space: &SpaceId, key: &WrappedKey, level: u32) -> Result<(), TransportError> {
    let file = SpaceFile {
        format: level.max(FORMAT),
        space: space.clone(),
        created: unix_now(),
        wrapped_key: key.clone(),
        min_reader: level.max(FORMAT),
        other: serde_json::Map::new(),
    };
    let json = serde_json::to_vec_pretty(&file).unwrap_or_default();
    match put_new(store, &format!("{}space.json", space_dir(space)), &json, &AtomicBool::new(true))? {
        Put::Done => Ok(()),
        Put::Exists => Err(TransportError::Refused("a vault with this id already exists in the storage".into())),
    }
}

fn read_space(store: &dyn ObjectStore, space: &SpaceId) -> Result<SpaceFile, TransportError> {
    let bytes = store
        .get(&format!("{}space.json", space_dir(space)), MAX_METADATA_OBJECT)?
        .ok_or_else(|| TransportError::Refused("this vault isn't in the storage".into()))?;
    let f: SpaceFile = serde_json::from_slice(&bytes)
        .map_err(|e| TransportError::Refused(format!("the vault's space.json in the storage is damaged ({e})")))?;
    if f.space != *space {
        return Err(TransportError::Refused("the vault's space.json in the storage names another vault".into()));
    }
    if f.min_reader > READER {
        return Err(TransportError::Refused("this vault was made by a newer Quire; update Quire on this device".into()));
    }
    Ok(f)
}

pub fn level(store: &dyn ObjectStore, space: &SpaceId) -> Result<u32, TransportError> {
    Ok(read_space(store, space)?.min_reader)
}

pub fn raise_level(store: &dyn ObjectStore, space: &SpaceId, level: u32) -> Result<(), TransportError> {
    let mut f = read_space(store, space)?;
    if f.min_reader >= level {
        return Ok(());
    }
    f.format = f.format.max(level);
    f.min_reader = level;
    let json = serde_json::to_vec_pretty(&f).unwrap_or_default();
    store.put(&format!("{}space.json", space_dir(space)), &json, false)?;
    Ok(())
}

pub fn wrapped_key(store: &dyn ObjectStore, space: &SpaceId) -> Result<WrappedKey, TransportError> {
    Ok(read_space(store, space)?.wrapped_key)
}

pub fn list_spaces(store: &dyn ObjectStore) -> Result<Vec<RemoteSpaceInfo>, TransportError> {
    let mut out = Vec::new();
    for e in store.list(&format!("{ROOT}/"))?.into_iter().filter(|e| e.dir && is_id(&e.name)).take(MAX_VAULTS_LISTED) {
        let space = SpaceId(e.name);
        let Ok(f) = read_space(store, &space) else { continue };
        let devices = store.list(&format!("{}tips/", space_dir(&space)))?.iter().filter(|t| !t.dir && is_id(&t.name)).count();
        out.push(RemoteSpaceInfo { space, created: f.created, devices });
    }
    out.sort_by(|a, b| (a.created, &a.space).cmp(&(b.created, &b.space)));
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub conditional_writes: bool,
    pub vaults: usize,
}

impl Probe {
    pub fn summary(&self) -> String {
        let vaults = match self.vaults {
            0 => "no Quire vaults yet".to_string(),
            1 => "1 Quire vault".to_string(),
            n => format!("{n} Quire vaults"),
        };
        let cond = if self.conditional_writes {
            "conditional writes supported"
        } else {
            "no conditional writes (fine: each device writes only its own files)"
        };
        format!("Connected: {vaults}; {cond}.")
    }
}

pub fn probe(store: &dyn ObjectStore) -> Result<Probe, StoreError> {
    let listed = store.list(&format!("{ROOT}/"))?;
    let id = crate::crypto::hex(&crate::crypto::random_bytes::<8>().map_err(|e| StoreError::Refused(e.to_string()))?);
    let key = format!("{ROOT}/.probe-{id}");
    let body = format!("quire probe {id}\n");
    let first = match store.put(&key, body.as_bytes(), true) {
        Err(StoreError::NoConditional) => store.put(&key, body.as_bytes(), false).map(|_| None),
        r => r.map(Some),
    }?;
    let conditional_writes = match first {
        Some(Put::Done) => store.put(&key, body.as_bytes(), true) == Ok(Put::Exists),
        _ => false,
    };
    let back = store.get(&key, MAX_METADATA_OBJECT)?;
    #[expect(clippy::let_underscore_must_use, reason = "a probe object left behind is harmless; what was read back decides")]
    let _ = store.delete(&key);
    if back.as_deref() != Some(body.as_bytes()) {
        return Err(StoreError::Refused("the storage didn't give back what Quire wrote".into()));
    }
    Ok(Probe { conditional_writes, vaults: listed.iter().filter(|e| e.dir && is_id(&e.name)).count() })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Tip {
    #[serde(rename = "n")]
    uploaded: u64,
    #[serde(rename = "w", default)]
    writer: String,
    #[serde(rename = "s", default, skip_serializing_if = "String::is_empty")]
    snapshot: String,
    #[serde(rename = "k", default, skip_serializing_if = "is_zero")]
    key_epoch: u32,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's skip_serializing_if passes a reference")]
const fn is_zero(n: &u32) -> bool {
    *n == 0
}

pub fn encode_object(r: &Revision) -> Vec<u8> {
    let head = serde_json::to_vec(&Revision { seq: 0, sealed: Vec::new(), ..r.clone() }).unwrap_or_default();
    let mut out = Vec::with_capacity(MAGIC.len() + head.len() + 1 + r.sealed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&head);
    out.push(b'\n');
    out.extend_from_slice(&r.sealed);
    out
}

pub fn decode_object(b: &[u8]) -> Option<Revision> {
    let rest = b.strip_prefix(MAGIC)?;
    let nl = rest.iter().position(|&c| c == b'\n')?;
    let mut r: Revision = serde_json::from_slice(&rest[..nl]).ok()?;
    let ids_ok = is_id(&r.file.0)
        && is_id(&r.rev.0)
        && is_id(&r.device.0)
        && r.parents.iter().chain(r.chain.iter()).all(|p| is_id(&p.0))
        && r.parents.len() <= 2
        && r.chain.len() <= crate::protocol::CHAIN;
    if !ids_ok || !r.sealed.is_empty() {
        return None;
    }
    r.sealed = rest[nl + 1..].to_vec();
    r.seq = 0;
    Some(r)
}

#[derive(Debug)]
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        #[expect(clippy::let_underscore_must_use, reason = "cleanup in drop: nobody to tell")]
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Progress {
    done: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    lost: Vec<(u64, u64)>,
}

impl Progress {
    fn lose(&mut self, from: u64, to: u64) {
        if from > to {
            return;
        }
        match self.lost.last_mut() {
            Some(last) if last.1 + 1 == from => last.1 = to,
            _ => self.lost.push((from, to)),
        }
    }

    fn found(&mut self, n: u64) {
        let Some(i) = self.lost.iter().position(|&(a, b)| (a..=b).contains(&n)) else { return };
        let (a, b) = self.lost.remove(i);
        let parts = [(a, n.saturating_sub(1)), (n + 1, b)];
        for (j, (x, y)) in parts.into_iter().filter(|(x, y)| x <= y).enumerate() {
            self.lost.insert(i + j, (x, y));
        }
    }

    fn lost_count(&self) -> u64 {
        self.lost.iter().map(|(a, b)| b - a + 1).sum()
    }

    fn lost_numbers(&self, k: usize) -> Vec<u64> {
        self.lost.iter().flat_map(|&(a, b)| a..=b).take(k).collect()
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct LostLine {
    lost: u64,
}

enum Placed {
    Ours,
    AnotherComputersRevision,
}

enum FetchStopped {
    WhereObjectsEnd,
    AtThePassLimit,
}

enum Got {
    Missing,
    Bad,
    NoKey,
    Rev(Revision),
}

fn short(d: &DeviceId) -> &str {
    d.0.get(..8).unwrap_or(&d.0)
}

fn numbers(entries: &[Entry]) -> HashMap<u64, Option<u64>> {
    entries
        .iter()
        .filter(|e| !e.dir)
        .filter_map(|e| {
            let n = e.name.strip_suffix(".rev").filter(|n| n.len() == 12 && n.bytes().all(|b| b.is_ascii_digit()))?;
            Some((n.parse().ok()?, e.size))
        })
        .collect()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct TipNews {
    snapshot: String,
    key_epoch: u32,
}

impl TipNews {
    const fn is_nothing(&self) -> bool {
        self.snapshot.is_empty() && self.key_epoch == 0
    }
}

#[derive(Debug, Default)]
struct Mirror {
    started: bool,
    fetched: HashMap<DeviceId, Progress>,
    writer_when_lost_was_tried: HashMap<DeviceId, String>,
    announced_but_missing: HashMap<DeviceId, (u64, Instant)>,
    more_to_fetch: bool,
    tip_etags_read: HashMap<String, String>,
    own_count: u64,
    uploaded: u64,
    tip_written: Option<u64>,
    outbox: Vec<(u64, Revision)>,
    level: u32,
    snapshots_mirrored: HashSet<String>,
    tip_last_said: TipNews,
    a_tip_names_a_newer_key: bool,
    tidied: bool,
    tidy_note: Option<String>,
    needs_a_newer_key: bool,
    removed_cuts: HashMap<DeviceId, u64>,
    problem: Option<String>,
    upload_error: Option<String>,
}

#[derive(Debug)]
pub struct RemoteTransport {
    store: Arc<dyn ObjectStore>,
    space: SpaceId,
    device: DeviceId,
    mirror: PathBuf,
    folder: FolderTransport,
    state: Mutex<Mirror>,
    nonce: String,
    conditional: AtomicBool,
    keys: Mutex<Option<KeySet>>,
    _temp: Option<TempDir>,
}

fn io_err(what: &str, e: &std::io::Error) -> TransportError {
    TransportError::Refused(format!("{what}: {e}"))
}

fn shared_identity() -> String {
    "Another computer is syncing as this one (a copy of this vault's .quire folder?). Turn sync off and on again on one of them.".into()
}

fn read_logs(dir: &Path) -> Vec<(u64, Option<Revision>)> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "jsonl")).collect();
    files.sort();
    let mut out = Vec::new();
    let mut n = 0;
    for f in files {
        let Ok(bytes) = fs::read(&f) else { continue };
        for line in bytes.split(|&b| b == b'\n') {
            if let Ok(r) = serde_json::from_slice::<Revision>(line) {
                n = if r.seq > 0 { r.seq } else { n + 1 };
                out.push((n, Some(r)));
            } else if let Ok(l) = serde_json::from_slice::<LostLine>(line) {
                n = l.lost.max(n + 1);
                out.push((n, None));
            }
        }
    }
    out
}

fn mirror_line(r: &Revision, n: u64) -> Vec<u8> {
    serde_json::to_vec(&Revision { seq: n, ..r.clone() }).unwrap_or_default()
}

fn append_lines(dir: &Path, revs: &[(u64, Revision)]) -> Result<(), TransportError> {
    let lines: Vec<Vec<u8>> = revs.iter().map(|(n, r)| mirror_line(r, *n)).collect();
    append_raw(dir, &lines)
}

fn append_raw(dir: &Path, lines: &[Vec<u8>]) -> Result<(), TransportError> {
    if lines.is_empty() {
        return Ok(());
    }
    let werr = |e: std::io::Error| io_err("can't write the sync mirror", &e);
    fs::create_dir_all(dir).map_err(werr)?;
    let seg = crate::folder::segment_to_append_to(dir).map_err(werr)?;
    let mut f = OpenOptions::new().create(true).read(true).append(true).open(&seg).map_err(werr)?;
    let len = f.metadata().map_err(werr)?.len();
    let mut buf = Vec::new();
    if len > 0 {
        let mut last = [0u8];
        f.seek(SeekFrom::Start(len - 1)).map_err(werr)?;
        f.read_exact(&mut last).map_err(werr)?;
        if last[0] != b'\n' {
            buf.push(b'\n');
        }
    }
    for l in lines {
        buf.extend_from_slice(l);
        buf.push(b'\n');
    }
    if let Err(e) = f.write_all(&buf).and_then(|()| f.sync_data()) {
        #[expect(clippy::let_underscore_must_use, reason = "cleanup after a failed write, whose error is returned")]
        let _ = f.set_len(len);
        return Err(werr(e));
    }
    Ok(())
}

fn parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if items.len() <= 1 {
        return items.iter().map(&f).collect();
    }
    let chunk = items.len().div_ceil(PARALLEL);
    std::thread::scope(|s| {
        let handles: Vec<_> = items.chunks(chunk).map(|c| s.spawn(|| c.iter().map(&f).collect::<Vec<R>>())).collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_else(|p| std::panic::resume_unwind(p))).collect()
    })
}

impl RemoteTransport {
    pub fn new(store: Arc<dyn ObjectStore>, space: &SpaceId, device: DeviceId, state_dir: Option<&Path>) -> Result<Self, TransportError> {
        let (root, temp) = if let Some(d) = state_dir {
            (d.join("mirror"), None)
        } else {
            let id = crate::crypto::hex(&crate::crypto::random_bytes::<8>().map_err(|e| TransportError::Refused(e.to_string()))?);
            let t = std::env::temp_dir().join(format!("quire-remote-{id}"));
            (t.clone(), Some(TempDir(t)))
        };
        let mirror = root.join(&space.0);
        fs::create_dir_all(mirror.join("devices")).map_err(|e| io_err("can't make the sync mirror", &e))?;
        let mut folder = FolderTransport::new(&root, space, device.clone(), state_dir);
        folder.set_check_lines(false);
        let nonce = crate::crypto::hex(&crate::crypto::random_bytes::<8>().map_err(|e| TransportError::Refused(e.to_string()))?);
        Ok(Self {
            store,
            space: space.clone(),
            device,
            mirror,
            folder,
            state: Mutex::new(Mirror::default()),
            nonce,
            conditional: AtomicBool::new(true),
            keys: Mutex::new(None),
            _temp: temp,
        })
    }

    #[must_use]
    pub fn with_keys(self, keys: impl Into<KeySet>) -> Self {
        let keys = keys.into();
        self.folder.set_keys(keys.clone());
        *self.keys.lock().unwrap_or_else(PoisonError::into_inner) = Some(keys);
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_settle(mut self, secs: i64) -> Self {
        self.folder.set_settle(secs);
        self
    }

    pub fn set_keys(&self, keys: KeySet) {
        self.folder.set_keys(keys.clone());
        *self.keys.lock().unwrap_or_else(PoisonError::into_inner) = Some(keys);
        let mut m = self.lock();
        if m.needs_a_newer_key {
            m.needs_a_newer_key = false;
            m.tip_etags_read.clear();
        }
    }

    fn keyset(&self) -> Option<KeySet> {
        self.keys.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn mirror_root(state_dir: &Path) -> PathBuf {
        state_dir.join("mirror")
    }

    fn lock(&self) -> MutexGuard<'_, Mirror> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn device_dir(&self, d: &DeviceId) -> PathBuf {
        self.mirror.join("devices").join(&d.0)
    }

    pub fn space(&self) -> &SpaceId {
        &self.space
    }

    pub fn store(&self) -> &dyn ObjectStore {
        &*self.store
    }

    pub fn problem(&self) -> Option<String> {
        self.lock().problem.clone().or_else(|| self.folder.problem())
    }

    pub fn waiting(&self) -> Option<String> {
        let m = self.lock();
        let now = Instant::now();
        let mut out = Vec::new();
        let mut stuck: Vec<(&DeviceId, &(u64, Instant))> = m.announced_but_missing.iter().collect();
        stuck.sort_by_key(|(d, _)| *d);
        let slow = stuck.iter().filter(|(_, (_, since))| now.duration_since(*since) < CALLED_MISSING_AFTER).count();
        if slow > 0 {
            out.push(format!("Waiting for {slow} device(s)' latest changes to finish uploading to the storage."));
        }
        for (d, (n, _)) in stuck.iter().filter(|(_, (_, since))| now.duration_since(*since) >= CALLED_MISSING_AFTER) {
            out.push(format!(
                "Revision {n} of device {} is missing from the storage; that device's later changes arrive when it next syncs and uploads it again.",
                short(d)
            ));
        }
        let mut lost: Vec<(&DeviceId, &Progress)> = m.fetched.iter().filter(|(_, p)| !p.lost.is_empty()).collect();
        lost.sort_by_key(|(d, _)| *d);
        if !lost.is_empty() {
            let total: u64 = lost.iter().map(|(_, p)| p.lost_count()).sum();
            let which: Vec<String> = lost
                .iter()
                .take(3)
                .map(|(d, p)| {
                    let nums: Vec<String> = p.lost_numbers(3).iter().map(u64::to_string).collect();
                    let more = if p.lost_count() > 3 { ", …" } else { "" };
                    format!("device {} revision {}{more}", short(d), nums.join(", "))
                })
                .collect();
            out.push(format!(
                "Skipped {total} revision(s) missing or damaged in the storage ({}); later changes are synced, and the skipped ones are fetched again when their device next syncs.",
                which.join("; ")
            ));
        }
        if m.more_to_fetch {
            out.push("Still downloading other devices' changes.".into());
        }
        if m.needs_a_newer_key {
            out.push("Some changes use the vault's new key, which this device doesn't have yet.".into());
        }
        if let Some(n) = &m.tidy_note {
            out.push(n.clone());
        }
        (!out.is_empty()).then(|| out.join(" "))
    }

    pub fn unsent(&self) -> Option<usize> {
        let m = self.lock();
        m.started.then_some(m.outbox.len())
    }

    pub fn more_to_fetch(&self) -> bool {
        self.lock().more_to_fetch
    }

    pub fn pending(&self) -> Option<String> {
        let m = self.lock();
        let n = m.outbox.len();
        m.upload_error.as_ref().filter(|_| n > 0).map(|e| format!("{n} change(s) saved here, not uploaded yet: {e}"))
    }

    fn progress_path(&self) -> PathBuf {
        self.mirror.join("progress.json")
    }

    fn save_progress(&self, m: &Mirror) -> Result<(), TransportError> {
        let map: std::collections::BTreeMap<&str, &Progress> = m.fetched.iter().map(|(d, p)| (d.0.as_str(), p)).collect();
        let json = serde_json::to_vec(&map).unwrap_or_default();
        write_atomic(&self.progress_path(), &json, Options::EXISTING_FOLDER).map_err(|e| io_err("can't write the sync mirror", &e))
    }

    fn start(&self, m: &mut Mirror) -> Result<(), TransportError> {
        if m.started {
            return Ok(());
        }
        let saved: HashMap<String, Progress> =
            fs::read(self.progress_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        #[expect(clippy::iter_over_hash_type, reason = "fills a map")]
        for (name, p) in saved {
            if is_id(&name) && name != self.device.0 {
                m.fetched.insert(DeviceId(name), p);
            }
        }
        let devices = fs::read_dir(self.mirror.join("devices")).map_err(|e| io_err("can't read the sync mirror", &e))?;
        for d in devices.flatten() {
            let Some(name) = d.file_name().to_str().filter(|n| is_id(n)).map(str::to_string) else { continue };
            let id = DeviceId(name);
            if id != self.device && !m.fetched.contains_key(&id) {
                m.fetched.insert(id, Progress { done: read_logs(&d.path()).last().map_or(0, |(n, _)| *n), lost: Vec::new() });
            }
        }
        let mut own = read_logs(&self.device_dir(&self.device));
        let from_before_0_13 = own.iter().any(|(_, r)| r.as_ref().is_some_and(|r| r.seq == 0));
        if from_before_0_13 {
            self.number_own_lines()?;
            own = read_logs(&self.device_dir(&self.device));
        }
        m.own_count = own.last().map_or(0, |(n, _)| *n);
        m.level = match read_space(&*self.store, &self.space) {
            Ok(f) if f.min_reader < self.folder.floor() => return Err(TransportError::Refused(crate::folder::LOWERED.into())),
            Ok(f) => f.min_reader,
            Err(_) => FORMAT.max(self.folder.floor()).max(m.level),
        };
        self.folder.set_level(m.level);
        let tip = self.read_tip(&self.device)?.map_or(0, |t| t.uploaded);
        let listed = if tip > 0 {
            match self.store.list(&format!("{}devices/{}/", space_dir(&self.space), self.device)) {
                Ok(l) => Some(numbers(&l)),
                Err(StoreError::Offline(e)) => return Err(TransportError::Offline(e)),
                Err(_) => None,
            }
        } else {
            None
        };
        if tip > m.own_count {
            self.restore(m, tip, listed.as_ref())?;
            own = read_logs(&self.device_dir(&self.device));
            m.own_count = own.last().map_or(0, |(n, _)| *n).max(m.own_count);
        }
        m.uploaded = tip;
        m.outbox = own.iter().filter(|(n, _)| *n > tip).filter_map(|(n, r)| r.clone().map(|r| (*n, r))).collect();
        if let Some(l) = &listed {
            self.repair(m, &own, tip, l)?;
        }
        m.started = true;
        Ok(())
    }

    fn read_tip(&self, d: &DeviceId) -> Result<Option<Tip>, TransportError> {
        Ok(self.store.get(&tip_key(&self.space, d), MAX_METADATA_OBJECT)?.and_then(|b| serde_json::from_slice::<Tip>(&b).ok()))
    }

    fn check(&self, bytes: &[u8], d: &DeviceId) -> Got {
        let Some(r) = decode_object(bytes).filter(|r| r.device == *d) else { return Got::Bad };
        match self.keyset().map(|k| Content::open_set(&k, &self.space, &r, true)) {
            None | Some(Ok(_)) => Got::Rev(r),
            Some(Err(CryptoError::UnknownEpoch(_))) => Got::NoKey,
            Some(Err(_)) => Got::Bad,
        }
    }

    fn get_many(&self, d: &DeviceId, nums: &[u64], budget: &mut u64) -> Result<Vec<Got>, TransportError> {
        let got = parallel(nums, |n| self.store.get(&object_key(&self.space, d, *n), MAX_OBJECT));
        let mut out = Vec::with_capacity(got.len());
        for r in got {
            out.push(match r {
                Ok(None) => Got::Missing,
                Ok(Some(bytes)) => {
                    *budget = budget.saturating_sub(bytes.len() as u64);
                    self.check(&bytes, d)
                }
                Err(StoreError::Refused(_)) => Got::Bad,
                Err(e) => return Err(e.into()),
            });
        }
        Ok(out)
    }

    fn restore(&self, m: &mut Mirror, tip: u64, listed: Option<&HashMap<u64, Option<u64>>>) -> Result<(), TransportError> {
        if let Some(l) = listed {
            let there = l.keys().filter(|&&n| n > m.own_count && n <= tip).count() as u64;
            if tip - m.own_count > there + TIP_MAY_EXCEED_OBJECTS_BY {
                return Err(TransportError::Refused(format!(
                    "This device's tip in the storage says it uploaded {tip} revisions, but the storage holds only {there} of the {} missing here. Turn sync off and on again on this device.",
                    tip - m.own_count
                )));
            }
        }
        let dir = self.device_dir(&self.device);
        if let Some(first) = listed.and_then(|l| l.keys().copied().filter(|&n| n > m.own_count).min())
            && first > m.own_count + 1
        {
            append_raw(&dir, &[serde_json::to_vec(&LostLine { lost: first - 1 }).unwrap_or_default()])?;
            m.own_count = first - 1;
        }
        let mut budget = u64::MAX;
        while m.own_count < tip {
            let nums: Vec<u64> = (m.own_count + 1..=tip.min(m.own_count + OBJECTS_HELD_IN_MEMORY)).collect();
            let got = self.get_many(&self.device, &nums, &mut budget)?;
            let mut lines = Vec::new();
            let mut stopped = false;
            for (n, g) in nums.iter().zip(got) {
                match g {
                    Got::Rev(r) => lines.push(mirror_line(&r, *n)),
                    _ if listed.is_none() => {
                        stopped = true;
                        break;
                    }
                    _ => lines.push(serde_json::to_vec(&LostLine { lost: *n }).unwrap_or_default()),
                }
            }
            append_raw(&dir, &lines)?;
            m.own_count += lines.len() as u64;
            if stopped {
                return Err(TransportError::Offline("this device's own revisions aren't all readable in the storage yet".into()));
            }
        }
        Ok(())
    }

    fn repair(
        &self,
        m: &mut Mirror,
        own: &[(u64, Option<Revision>)],
        upto: u64,
        listed: &HashMap<u64, Option<u64>>,
    ) -> Result<(), TransportError> {
        let mut todo = Vec::new();
        for (n, r) in own.iter().filter(|(n, _)| *n <= upto) {
            let (n, Some(r)) = (*n, r) else { continue };
            let body = encode_object(r);
            match listed.get(&n) {
                None => todo.push((n, r, body, false)),
                Some(Some(size)) if *size != body.len() as u64 => todo.push((n, r, body, true)),
                Some(_) => {}
            }
        }
        let res = parallel(&todo, |(n, r, body, there)| self.place(&object_key(&self.space, &self.device, *n), r, body, *there));
        for r in res {
            match r {
                Ok(Placed::Ours) => {}
                Ok(Placed::AnotherComputersRevision) => m.problem = Some(shared_identity()),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn place(&self, key: &str, r: &Revision, body: &[u8], known_there: bool) -> Result<Placed, StoreError> {
        if !known_there && put_new(&*self.store, key, body, &self.conditional)? == Put::Done {
            return Ok(Placed::Ours);
        }
        let damaged = Some(Vec::new());
        let existing = match self.store.get(key, MAX_OBJECT) {
            Ok(b) => b,
            Err(StoreError::Refused(_)) => damaged,
            Err(e) => return Err(e),
        };
        match existing {
            Some(b) if b == body => Ok(Placed::Ours),
            Some(b) if decode_object(&b).is_some_and(|o| o.rev != r.rev) => Ok(Placed::AnotherComputersRevision),
            _ => self.store.put(key, body, false).map(|_| Placed::Ours),
        }
    }

    fn fetch_into(&self, m: &mut Mirror, d: &DeviceId, upto: u64, budget: &mut u64) -> Result<FetchStopped, TransportError> {
        let first = m.fetched.get(d).map_or(0, |p| p.done);
        let cap = upto.min(first.saturating_add(MAX_FETCH_PER_PASS));
        let dir = self.device_dir(d);
        let mut listed: Option<HashMap<u64, Option<u64>>> = None;
        loop {
            let done = m.fetched.get(d).map_or(0, |p| p.done);
            if done >= cap {
                return Ok(if done < upto { FetchStopped::AtThePassLimit } else { FetchStopped::WhereObjectsEnd });
            }
            if *budget == 0 {
                return Ok(FetchStopped::AtThePassLimit);
            }
            let mut nums: Vec<u64> = (done + 1..=cap.min(done + OBJECTS_HELD_IN_MEMORY)).collect();
            let mut got = self.get_many(d, &nums, budget)?;
            if let Some(i) = got.iter().position(|g| matches!(g, Got::NoKey)) {
                m.needs_a_newer_key = true;
                got.truncate(i);
                nums.truncate(i);
                if nums.is_empty() {
                    return Ok(FetchStopped::WhereObjectsEnd);
                }
            }
            let skip_up_to = if let Some(i) = got.iter().rposition(|g| !matches!(g, Got::Missing)) {
                nums[i]
            } else {
                if listed.is_none() {
                    listed = Some(numbers(&self.store.list(&format!("{}devices/{d}/", space_dir(&self.space)))?));
                }
                match listed.iter().flat_map(HashMap::keys).copied().filter(|&k| k > done + 1 && k <= cap).min() {
                    Some(k) => k - 1,
                    None => return Ok(FetchStopped::WhereObjectsEnd),
                }
            };
            let mut revs = Vec::new();
            let mut lost = Vec::new();
            for (n, g) in nums.iter().zip(got) {
                if *n > skip_up_to {
                    break;
                }
                match g {
                    Got::Rev(r) => revs.push((*n, r)),
                    Got::Missing | Got::Bad | Got::NoKey => lost.push(*n),
                }
            }
            append_lines(&dir, &revs)?;
            let p = m.fetched.entry(d.clone()).or_default();
            for n in lost {
                p.lose(n, n);
            }
            p.lose(nums.last().map_or(done, |l| *l) + 1, skip_up_to);
            p.done = skip_up_to;
            self.save_progress(m)?;
        }
    }

    fn retry_lost(&self, m: &mut Mirror, d: &DeviceId, budget: &mut u64) -> Result<(), TransportError> {
        loop {
            let nums = m.fetched.get(d).map_or_default(|p| p.lost_numbers(LOST_RETRIED_AT_ONCE));
            if nums.is_empty() {
                return Ok(());
            }
            let got = self.get_many(d, &nums, budget)?;
            let mut revs = Vec::new();
            let mut found = Vec::new();
            for (n, g) in nums.iter().zip(got) {
                if let Got::Rev(r) = g {
                    revs.push((*n, r));
                    found.push(*n);
                }
            }
            if found.is_empty() {
                return Ok(());
            }
            append_lines(&self.device_dir(d), &revs)?;
            if let Some(p) = m.fetched.get_mut(d) {
                for n in &found {
                    p.found(*n);
                }
            }
            self.save_progress(m)?;
            if found.len() < nums.len() {
                return Ok(());
            }
        }
    }

    fn download(&self, m: &mut Mirror) -> Result<(), TransportError> {
        let tips = self.store.list(&format!("{}tips/", space_dir(&self.space)))?;
        let etags_tell_changes = self.store.etag_tracks_content();
        let mut budget = MAX_FETCH_BYTES_PER_PASS;
        let mut devices = 0;
        m.more_to_fetch = false;
        for e in tips.into_iter().filter(|e| !e.dir && is_id(&e.name)) {
            devices += 1;
            if devices > MAX_DEVICES {
                break;
            }
            if etags_tell_changes && !e.etag.is_empty() && m.tip_etags_read.get(&e.name) == Some(&e.etag) {
                continue;
            }
            let d = DeviceId(e.name.clone());
            let Some(tip) = self.read_tip(&d)? else { continue };
            if !tip.snapshot.is_empty()
                && !m.snapshots_mirrored.contains(&tip.snapshot)
                && crate::compact::parse_name(&tip.snapshot).is_some()
                && self.fetch_snapshot(&tip.snapshot)?
            {
                m.snapshots_mirrored.insert(tip.snapshot.clone());
            }
            if tip.key_epoch > self.keyset().map_or(0, |k| k.current()) {
                m.a_tip_names_a_newer_key = true;
            }
            if d == self.device {
                let another_computer_wrote_it = tip.writer != self.nonce && (m.tip_written.is_some() || tip.uploaded != m.uploaded);
                if another_computer_wrote_it {
                    m.problem = Some(shared_identity());
                }
                m.tip_etags_read.insert(e.name, e.etag);
                continue;
            }
            let has_synced_again = m.writer_when_lost_was_tried.get(&d) != Some(&tip.writer);
            if has_synced_again {
                self.retry_lost(m, &d, &mut budget)?;
                m.writer_when_lost_was_tried.insert(d.clone(), tip.writer.clone());
            }
            let done = m.fetched.get(&d).map_or(0, |p| p.done);
            let upto = m.removed_cuts.get(&d).map_or(tip.uploaded, |c| tip.uploaded.min(*c));
            if upto > done {
                let stopped = self.fetch_into(m, &d, upto, &mut budget)?;
                let now = m.fetched.get(&d).map_or(0, |p| p.done);
                if now < upto {
                    if matches!(stopped, FetchStopped::AtThePassLimit) {
                        m.more_to_fetch = true;
                        m.announced_but_missing.remove(&d);
                    } else if m.announced_but_missing.get(&d).is_none_or(|(n, _)| *n != now + 1) {
                        m.announced_but_missing.insert(d, (now + 1, Instant::now()));
                    }
                    continue;
                }
            }
            m.announced_but_missing.remove(&d);
            m.tip_etags_read.insert(e.name, e.etag);
        }
        Ok(())
    }

    fn upload(&self, m: &mut Mirror) -> Result<(), TransportError> {
        if let Some(p) = &m.problem {
            return Err(TransportError::Refused(p.clone()));
        }
        let res = parallel(&m.outbox, |(n, r)| self.place(&object_key(&self.space, &self.device, *n), r, &encode_object(r), false));
        let mut done = 0;
        let mut err = None;
        for r in res {
            match r {
                Ok(Placed::Ours) => done += 1,
                Ok(Placed::AnotherComputersRevision) => {
                    m.problem = Some(shared_identity());
                    break;
                }
                Err(e) => {
                    err = Some(e);
                    break;
                }
            }
        }
        if done > 0 {
            m.uploaded = m.outbox[done - 1].0;
        }
        m.outbox.drain(..done);
        let says = TipNews {
            snapshot: self.folder.generation().map_or_default(|(g, _)| g.name()),
            key_epoch: self.keyset().map_or(0, |k| k.current()),
        };
        let has_news = says != m.tip_last_said && !says.is_nothing();
        let count_changed = m.tip_written != Some(m.uploaded) && (m.uploaded > 0 || m.tip_written.is_some());
        if count_changed || has_news {
            let tip = serde_json::to_vec(&Tip {
                uploaded: m.uploaded,
                writer: self.nonce.clone(),
                snapshot: says.snapshot.clone(),
                key_epoch: says.key_epoch,
            })
            .unwrap_or_default();
            match self.store.put(&tip_key(&self.space, &self.device), &tip, false) {
                Ok(_) => {
                    m.tip_written = Some(m.uploaded);
                    m.tip_last_said = says;
                }
                Err(e) => err = err.or(Some(e)),
            }
        }
        if let Some(p) = &m.problem {
            return Err(TransportError::Refused(p.clone()));
        }
        m.upload_error = err.as_ref().map(ToString::to_string);
        err.map_or(Ok(()), |e| Err(e.into()))
    }

    pub fn flush(&self) -> Result<(), TransportError> {
        let mut m = self.lock();
        self.start(&mut m)?;
        self.upload(&mut m)
    }

    fn refresh(&self) -> Result<(), TransportError> {
        let mut m = self.lock();
        self.start(&mut m)?;
        self.download(&mut m)?;
        if self.adopt(&mut m)? {
            self.download(&mut m)?;
        }
        self.upload(&mut m)?;
        if !m.tidied {
            m.tidied = true;
            m.tidy_note = self.tidy(&m).err();
        }
        Ok(())
    }

    pub fn fingerprint(&self) -> Result<u64, TransportError> {
        fingerprint(&*self.store, &self.space, &self.device)
    }

    pub fn level(&self) -> u32 {
        let mut m = self.lock();
        if !m.started {
            #[expect(clippy::let_underscore_must_use, reason = "a getter: the next refresh or push starts again and gives the error")]
            let _ = self.start(&mut m);
        }
        m.level
    }

    pub fn read_level(&self) -> Result<u32, TransportError> {
        let l = read_space(&*self.store, &self.space)?.min_reader;
        let mut m = self.lock();
        if l < self.folder.floor().max(m.level) {
            return Err(TransportError::Refused(crate::folder::LOWERED.into()));
        }
        m.level = l;
        self.folder.set_level(l);
        Ok(l)
    }

    pub fn raise_level(&self, level: u32) -> Result<(), TransportError> {
        raise_level(&*self.store, &self.space, level)?;
        self.lock().level = level;
        self.folder.set_level(level);
        Ok(())
    }

    pub fn take_key_news(&self) -> bool {
        std::mem::take(&mut self.lock().a_tip_names_a_newer_key)
    }

    fn fetch_snapshot(&self, name: &str) -> Result<bool, TransportError> {
        let Some(keys) = self.keyset() else { return Ok(false) };
        let dir = self.mirror.join("snapshots").join(name);
        if dir.join("manifest.json").is_file() {
            return Ok(true);
        }
        let base = format!("{}snapshots/{name}/", space_dir(&self.space));
        let Some(bytes) = self.store.get(&format!("{base}manifest"), MAX_OBJECT)? else { return Ok(false) };
        let Ok(man) = serde_json::from_slice::<Manifest>(&bytes) else { return Ok(false) };
        if man.name() != name || !man.verify(&keys, &self.space, "") {
            return Ok(false);
        }
        if !self.folder.takes_snapshot(&keys, &man, &bytes) {
            return Ok(false);
        }
        for (d, c) in &man.cut {
            if c.is_empty() {
                continue;
            }
            if c.seg > 0 || !is_id(&d.0) || self.read_tip(d)?.is_none_or(|t| c.n > t.uploaded) {
                return Ok(false);
            }
        }
        let tmp = self.mirror.join("snapshots").join(format!(".{name}.tmp"));
        let werr = |e: std::io::Error| io_err("can't write the sync mirror", &e);
        #[expect(clippy::let_underscore_must_use, reason = "a crash's leftover; a stray file in it isn't in the manifest")]
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).map_err(werr)?;
        let names: Vec<&crate::compact::Part> = man.parts.iter().filter(|p| crate::compact::parse_part(&p.name)).collect();
        if names.len() != man.parts.len() {
            return Ok(false);
        }
        let got = parallel(&names, |p| self.store.get(&format!("{base}{}", p.name), MAX_OBJECT));
        for (p, g) in names.iter().zip(got) {
            let Some(b) = g? else { return Ok(false) };
            if b.len() as u64 != p.size || crate::compact::sha256_hex(&b) != p.sha256 {
                return Ok(false);
            }
            write_atomic(&tmp.join(&p.name), &b, Options::EXISTING_FOLDER).map_err(werr)?;
        }
        write_atomic(&tmp.join("manifest.json"), &bytes, Options::EXISTING_FOLDER).map_err(werr)?;
        #[expect(clippy::let_underscore_must_use, reason = "if it stays, the rename below fails with the error")]
        let _ = fs::remove_dir_all(&dir);
        #[expect(clippy::disallowed_methods, reason = "a fetched snapshot folder takes its name in one step (a folder, not a file)")]
        fs::rename(&tmp, &dir).map_err(werr)?;
        Ok(true)
    }

    fn adopt(&self, m: &mut Mirror) -> Result<bool, TransportError> {
        let Some((g, _)) = self.folder.generation() else { return Ok(false) };
        let name = g.name();
        let path = self.mirror.join("adopted");
        if fs::read_to_string(&path).ok().as_deref() == Some(name.as_str()) {
            m.snapshots_mirrored.insert(name);
            return Ok(false);
        }
        for (d, c) in &g.cut {
            if c.n == 0 || !is_id(&d.0) {
                continue;
            }
            let waits_for_tidy_as_another_snapshot_may_still_win = *d == self.device;
            if waits_for_tidy_as_another_snapshot_may_still_win {
                continue;
            }
            #[expect(
                clippy::let_underscore_must_use,
                reason = "the lines before the cut are in the snapshot, and copies left here read as the same revisions"
            )]
            let _ = fs::remove_dir_all(self.device_dir(d));
            let p = m.fetched.entry(d.clone()).or_default();
            p.done = c.n;
            p.lost = p.lost.iter().filter(|(_, b)| *b > c.n).map(|&(a, b)| (a.max(c.n + 1), b)).collect();
        }
        m.announced_but_missing.clear();
        m.tip_etags_read.clear();
        self.save_progress(m)?;
        write_atomic(&path, name.as_bytes(), Options::EXISTING_FOLDER).map_err(|e| io_err("can't write the sync mirror", &e))?;
        m.snapshots_mirrored.insert(name);
        self.folder.reload();
        Ok(true)
    }

    fn number_own_lines(&self) -> Result<(), TransportError> {
        self.keep_own_lines_after(0)
    }

    fn keep_own_lines_after(&self, cut: u64) -> Result<(), TransportError> {
        let dir = self.device_dir(&self.device);
        let lines = read_logs(&dir);
        if lines.iter().all(|(n, r)| *n > cut && r.as_ref().is_none_or(|r| r.seq > 0)) {
            return Ok(());
        }
        let max = lines.last().map_or(0, |(n, _)| *n);
        let mut keep: Vec<Vec<u8>> = lines
            .iter()
            .filter(|(n, _)| *n > cut)
            .map(|(n, r)| match r {
                Some(r) => mirror_line(r, *n),
                None => serde_json::to_vec(&LostLine { lost: *n }).unwrap_or_default(),
            })
            .collect();
        let numbering_would_restart = keep.is_empty() && max > 0;
        if numbering_would_restart {
            keep.push(serde_json::to_vec(&LostLine { lost: max }).unwrap_or_default());
        }
        let werr = |e: std::io::Error| io_err("can't write the sync mirror", &e);
        let (tmp, old) = (dir.with_extension("new"), dir.with_extension("old"));
        #[expect(clippy::let_underscore_must_use, reason = "a crash's leftover; the folder is made again below")]
        let _ = fs::remove_dir_all(&tmp);
        #[expect(clippy::let_underscore_must_use, reason = "a crash's leftover; if it stays, the rename below fails with the error")]
        let _ = fs::remove_dir_all(&old);
        fs::create_dir_all(&tmp).map_err(werr)?;
        append_raw(&tmp, &keep)?;
        if dir.exists() {
            #[expect(clippy::disallowed_methods, reason = "the old log folder steps aside for the new one (a folder swap)")]
            fs::rename(&dir, &old).map_err(werr)?;
        }
        #[expect(clippy::disallowed_methods, reason = "the rewritten log folder takes the old one's place (a folder swap)")]
        fs::rename(&tmp, &dir).map_err(werr)?;
        #[expect(clippy::let_underscore_must_use, reason = "the old copy, already replaced; removed again next time")]
        let _ = fs::remove_dir_all(&old);
        Ok(())
    }

    fn tidy(&self, m: &Mirror) -> Result<(), String> {
        let Some((g, _, settled)) = self.folder.generation_settled() else { return Ok(()) };
        if !settled {
            return Ok(());
        }
        let cut = g.cut.get(&self.device).map_or(0, |c| c.n).min(m.uploaded);
        if cut > 0 {
            self.keep_own_lines_after(cut).map_err(|e| e.to_string())?;
            self.folder.reload();
        }
        let cant = |e: StoreError| format!("Old revisions stay in the storage: this device's key can't delete them ({e}).");
        if cut > 0 {
            let listed = self.store.list(&format!("{}devices/{}/", space_dir(&self.space), self.device)).map_err(|e| e.to_string())?;
            let old: Vec<u64> = numbers(&listed).keys().copied().filter(|&n| n <= cut).collect();
            for r in parallel(&old, |n| self.store.delete(&object_key(&self.space, &self.device, *n))) {
                match r {
                    Ok(()) => {}
                    Err(e @ (StoreError::Auth(_) | StoreError::Refused(_))) => return Err(cant(e)),
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
        let snaps = self.store.list(&format!("{}snapshots/", space_dir(&self.space))).map_err(|e| e.to_string())?;
        for e in snaps.iter().filter(|e| e.dir) {
            let older =
                crate::compact::parse_name(&e.name).is_some_and(|(n, _)| n < g.generation || (n == g.generation && e.name != g.name()));
            if !older {
                continue;
            }
            let base = format!("{}snapshots/{}/", space_dir(&self.space), e.name);
            for f in self.store.list(&base).unwrap_or_default().iter().filter(|f| !f.dir) {
                if f.name == "manifest" || crate::compact::parse_part(&f.name) {
                    #[expect(clippy::let_underscore_must_use, reason = "one left behind is listed and deleted on the next tidy")]
                    let _ = self.store.delete(&format!("{base}{}", f.name));
                }
            }
            #[expect(clippy::let_underscore_must_use, reason = "the local copy of an older snapshot, tried again on the next tidy")]
            let _ = fs::remove_dir_all(self.mirror.join("snapshots").join(&e.name));
        }
        Ok(())
    }

    pub fn compact(&self, policy: Policy, force: bool) -> Result<Compacted, TransportError> {
        self.refresh()?;
        let mut m = self.lock();
        if m.level < LEVEL_HARDENED {
            return Ok(Compacted::NotUpgraded);
        }
        let mut cut: std::collections::BTreeMap<DeviceId, LanePos> = m
            .fetched
            .iter()
            .map(|(d, p)| (d, p.lost.first().map_or(p.done, |(a, _)| a - 1).min(p.done)))
            .filter(|(_, n)| *n > 0)
            .map(|(d, n)| (d.clone(), LanePos { n, ..LanePos::default() }))
            .collect();
        if m.uploaded > 0 {
            cut.insert(self.device.clone(), LanePos { n: m.uploaded, ..LanePos::default() });
        }
        let res = self.folder.compact(policy, Some(cut), force)?;
        let Compacted::Done(man) = &res else { return Ok(res) };
        let name = man.name();
        let local = self.mirror.join("snapshots").join(&name);
        let there = self.store.list(&format!("{}snapshots/", space_dir(&self.space)))?;
        if there.iter().any(|e| e.dir && crate::compact::parse_name(&e.name).is_some_and(|(g, _)| g >= man.generation)) {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "a newer one is in the storage; this copy only makes the next fetch redo it"
            )]
            let _ = fs::remove_dir_all(&local);
            self.folder.reload();
            return Ok(Compacted::Busy("another device is compacting".into()));
        }
        let base = format!("{}snapshots/{name}/", space_dir(&self.space));
        let parts: Vec<&crate::compact::Part> = man.parts.iter().collect();
        for r in parallel(&parts, |p| {
            let b = fs::read(local.join(&p.name)).map_err(|e| StoreError::Refused(e.to_string()))?;
            self.store.put(&format!("{base}{}", p.name), &b, false)
        }) {
            r?;
        }
        let body = fs::read(local.join("manifest.json")).map_err(|e| io_err("can't read the sync mirror", &e))?;
        put_new(&*self.store, &format!("{base}manifest"), &body, &self.conditional)?;
        m.snapshots_mirrored.insert(name);
        self.adopt(&mut m)?;
        self.upload(&mut m)?;
        Ok(res)
    }

    pub fn key_records(&self) -> Result<Vec<EpochRecord>, TransportError> {
        let cache = self.mirror.join("keys");
        let listed = self.store.list(&format!("{}keys/", space_dir(&self.space)))?;
        let mut out = Vec::new();
        for e in listed.iter().filter(|e| !e.dir) {
            let Some(stem) = e.name.strip_suffix(".json").filter(|n| crate::compact::parse_name(n).is_some()) else { continue };
            let file = cache.join(format!("{stem}.json"));
            let bytes = if let Ok(b) = fs::read(&file) {
                b
            } else {
                let Some(b) = self.store.get(&format!("{}keys/{stem}.json", space_dir(&self.space)), MAX_METADATA_OBJECT)? else {
                    continue;
                };
                #[expect(clippy::let_underscore_must_use, reason = "a cache: what isn't kept is fetched again")]
                let _ = fs::create_dir_all(&cache);
                #[expect(clippy::let_underscore_must_use, reason = "a cache: what isn't kept is fetched again")]
                let _ = write_atomic(&file, &b, Options::EXISTING_FOLDER);
                b
            };
            if let Ok(r) = serde_json::from_slice::<EpochRecord>(&bytes)
                && r.space == self.space
            {
                out.push(r);
            }
        }
        out.sort_by(|a, b| (a.epoch, &a.maker).cmp(&(b.epoch, &b.maker)));
        Ok(out)
    }

    pub fn put_key_record(&self, r: &EpochRecord) -> Result<(), TransportError> {
        let key = format!("{}keys/{}.json", space_dir(&self.space), crate::compact::name(r.epoch, &r.maker));
        match put_new(&*self.store, &key, &serde_json::to_vec_pretty(r).unwrap_or_default(), &self.conditional)? {
            Put::Done => {
                self.lock().tip_last_said = TipNews::default();
                Ok(())
            }
            Put::Exists => Err(TransportError::Refused("that key record is already in the storage".into())),
        }
    }

    pub fn device_records(&self) -> Result<Vec<DeviceRecord>, TransportError> {
        let listed = self.store.list(&format!("{}devices/", space_dir(&self.space)))?;
        let ids: Vec<String> = listed.into_iter().filter(|e| e.dir && is_id(&e.name)).map(|e| e.name).take(MAX_DEVICES).collect();
        let got = parallel(&ids, |d| self.store.get(&format!("{}devices/{d}/device.json", space_dir(&self.space)), MAX_METADATA_OBJECT));
        let mut out = Vec::new();
        for (d, g) in ids.iter().zip(got) {
            if let Some(r) = g?.and_then(|b| serde_json::from_slice::<DeviceRecord>(&b).ok()).filter(|r| r.device.0 == *d) {
                out.push(r);
            }
        }
        Ok(out)
    }

    pub fn put_device_record(&self, r: &DeviceRecord) -> Result<(), TransportError> {
        let key = format!("{}devices/{}/device.json", space_dir(&self.space), self.device);
        self.store.put(&key, &serde_json::to_vec_pretty(r).unwrap_or_default(), false)?;
        Ok(())
    }

    pub fn writers(&self) -> Result<Vec<DeviceId>, TransportError> {
        let tips = self.store.list(&format!("{}tips/", space_dir(&self.space)))?;
        let mut out: Vec<DeviceId> = tips.into_iter().filter(|e| !e.dir && is_id(&e.name)).map(|e| DeviceId(e.name)).collect();
        out.sort();
        Ok(out)
    }

    pub fn lane_ends(&self) -> Result<std::collections::BTreeMap<DeviceId, LanePos>, TransportError> {
        let mut out = std::collections::BTreeMap::new();
        for d in self.writers()? {
            if let Some(t) = self.read_tip(&d)? {
                out.insert(d, LanePos { n: t.uploaded, ..LanePos::default() });
            }
        }
        Ok(out)
    }

    pub fn set_rules(&self, rules: crate::keyring::LaneRules) {
        self.folder.set_rules(rules);
    }

    pub fn set_floor(&self, level: u32) {
        self.folder.set_floor(level);
    }

    pub fn own_end(&self) -> Result<LanePos, TransportError> {
        let mut m = self.lock();
        self.start(&mut m)?;
        Ok(LanePos { n: m.own_count, ..LanePos::default() })
    }

    pub fn set_removed(&self, removed: std::collections::BTreeMap<DeviceId, LanePos>) {
        self.lock().removed_cuts = removed.iter().map(|(d, p)| (d.clone(), p.n)).collect();
        self.folder.set_removed(removed);
    }

    pub fn generation(&self) -> Option<(Manifest, i64)> {
        self.folder.generation()
    }

    pub fn snapshots_taken(&self) -> Vec<(String, String)> {
        self.folder.snapshots_taken()
    }
}

pub fn fingerprint(store: &dyn ObjectStore, space: &SpaceId, device: &DeviceId) -> Result<u64, TransportError> {
    use std::hash::{Hash, Hasher};
    let mut tips = store.list(&format!("{}tips/", space_dir(space)))?;
    tips.retain(|e| !e.dir && is_id(&e.name) && e.name != device.0);
    tips.sort_by(|a, b| a.name.cmp(&b.name));
    tips.truncate(MAX_DEVICES);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let trust = store.etag_tracks_content();
    for e in tips {
        if !trust || e.etag.is_empty() {
            store.get(&format!("{}tips/{}", space_dir(space), e.name), MAX_METADATA_OBJECT)?.hash(&mut h);
        }
        (e.name, e.etag, e.stamp).hash(&mut h);
    }
    Ok(h.finish())
}

impl Transport for RemoteTransport {
    fn pull(&self, after: u64) -> Result<Vec<Revision>, TransportError> {
        self.refresh()?;
        self.folder.pull(after)
    }

    fn push(&self, rev: &Revision) -> Result<PushOutcome, TransportError> {
        let mut m = self.lock();
        self.start(&mut m)?;
        if let Some(p) = &m.problem {
            return Err(TransportError::Refused(p.clone()));
        }
        let out = self.folder.push_numbered(rev, m.own_count + 1)?;
        if matches!(out, PushOutcome::Accepted { .. }) {
            m.own_count += 1;
            let n = m.own_count;
            m.outbox.push((n, Revision { seq: 0, ..rev.clone() }));
        }
        Ok(out)
    }

    fn push_batch(&self, revs: &[Revision]) -> crate::transport::BatchReply {
        let mut m = self.lock();
        if let Err(e) = self.start(&mut m) {
            return crate::transport::BatchReply { outcomes: Vec::new(), error: Some(e) };
        }
        if let Some(p) = &m.problem {
            return crate::transport::BatchReply { outcomes: Vec::new(), error: Some(TransportError::Refused(p.clone())) };
        }
        let reply = self.folder.push_batch_numbered(revs, m.own_count + 1);
        for (r, o) in revs.iter().zip(&reply.outcomes) {
            if matches!(o, crate::transport::BatchOutcome::Accepted { .. }) {
                m.own_count += 1;
                let n = m.own_count;
                m.outbox.push((n, Revision { seq: 0, ..r.clone() }));
            }
        }
        reply
    }

    fn fork_base(&self, file: &FileId, ours: &RevId, theirs: &Revision) -> Option<Revision> {
        self.folder.fork_base(file, ours, theirs)
    }

    fn fork(&self, file: &FileId, ours: &RevId, theirs: &Revision) -> Fork {
        self.folder.fork(file, ours, theirs)
    }

    fn sealing(&self) -> Sealing {
        if self.level() >= LEVEL_HARDENED { Sealing::Epoch } else { Sealing::Bound }
    }

    fn binds_header(&self) -> bool {
        true
    }

    fn history(&self, file: &FileId) -> Result<Vec<Revision>, TransportError> {
        self.refresh()?;
        self.folder.history(file)
    }
}

#[derive(Debug, Default)]
pub struct MemoryObjects {
    objects: Mutex<std::collections::BTreeMap<String, Vec<u8>>>,
    pub no_conditional: AtomicBool,
    pub offline: AtomicBool,
    pub writes_left: std::sync::atomic::AtomicU64,
    version: std::sync::atomic::AtomicU64,
}

const WRITES_NOT_LIMITED: u64 = u64::MAX;

impl MemoryObjects {
    pub fn new() -> Self {
        Self { writes_left: std::sync::atomic::AtomicU64::new(WRITES_NOT_LIMITED), ..Self::default() }
    }

    pub fn keys(&self) -> Vec<String> {
        self.objects.lock().unwrap_or_else(PoisonError::into_inner).keys().cloned().collect()
    }

    pub fn dump(&self) -> Vec<(String, Vec<u8>)> {
        self.objects.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    pub fn set_raw(&self, key: &str, body: Option<Vec<u8>>) {
        let mut o = self.objects.lock().unwrap_or_else(PoisonError::into_inner);
        match body {
            Some(b) => o.insert(key.to_string(), b),
            None => o.remove(key),
        };
    }

    fn check(&self) -> Result<(), StoreError> {
        if self.offline.load(Ordering::Relaxed) { Err(StoreError::Offline("simulated".into())) } else { Ok(()) }
    }
}

impl ObjectStore for MemoryObjects {
    fn get(&self, key: &str, limit: u64) -> Result<Option<Vec<u8>>, StoreError> {
        self.check()?;
        let o = self.objects.lock().unwrap_or_else(PoisonError::into_inner);
        match o.get(key) {
            Some(b) if b.len() as u64 > limit => Err(StoreError::Refused("too big".into())),
            b => Ok(b.cloned()),
        }
    }

    fn exists(&self, key: &str) -> Result<bool, StoreError> {
        self.check()?;
        Ok(self.objects.lock().unwrap_or_else(PoisonError::into_inner).contains_key(key))
    }

    fn put(&self, key: &str, body: &[u8], create_only: bool) -> Result<Put, StoreError> {
        self.check()?;
        if create_only && self.no_conditional.load(Ordering::Relaxed) {
            return Err(StoreError::NoConditional);
        }
        let took = self.writes_left.try_update(Ordering::Relaxed, Ordering::Relaxed, |left| match left {
            0 => None,
            WRITES_NOT_LIMITED => Some(WRITES_NOT_LIMITED),
            n => Some(n - 1),
        });
        if took.is_err() {
            return Err(StoreError::Offline("simulated: connection cut".into()));
        }
        let mut o = self.objects.lock().unwrap_or_else(PoisonError::into_inner);
        if create_only && o.contains_key(key) {
            return Ok(Put::Exists);
        }
        o.insert(key.to_string(), body.to_vec());
        self.version.fetch_add(1, Ordering::Relaxed);
        Ok(Put::Done)
    }

    fn list(&self, dir: &str) -> Result<Vec<Entry>, StoreError> {
        self.check()?;
        let o = self.objects.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out: Vec<Entry> = Vec::new();
        let mut dirs = HashSet::new();
        for (k, v) in o.range(dir.to_string()..) {
            let Some(rest) = k.strip_prefix(dir) else { break };
            if let Some((d, _)) = rest.split_once('/') {
                if dirs.insert(d.to_string()) {
                    out.push(Entry { name: d.to_string(), dir: true, etag: String::new(), stamp: String::new(), size: None });
                }
            } else {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                v.hash(&mut h);
                out.push(Entry {
                    name: rest.to_string(),
                    dir: false,
                    etag: format!("{:x}", h.finish()),
                    stamp: v.len().to_string(),
                    size: Some(v.len() as u64),
                });
            }
        }
        Ok(out)
    }

    fn delete(&self, key: &str) -> Result<(), StoreError> {
        self.check()?;
        self.objects.lock().unwrap_or_else(PoisonError::into_inner).remove(key);
        Ok(())
    }

    fn describe(&self) -> String {
        "memory".into()
    }

    fn etag_tracks_content(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{KdfParams, VaultKey};

    fn rev(file: &FileId, parents: &[&RevId], device: &DeviceId) -> Revision {
        Revision {
            file: file.clone(),
            rev: RevId::random().unwrap(),
            parents: parents.iter().map(|p| (*p).clone()).collect(),
            seq: 0,
            device: device.clone(),
            sealed: vec![0, 1, 2, 255],
            chain: vec![],
        }
    }

    fn space(store: &MemoryObjects) -> SpaceId {
        let s = SpaceId::random().unwrap();
        create_space(store, &s, &WrappedKey::wrap(&VaultKey::generate().unwrap(), "pass phrase", KdfParams::TEST).unwrap()).unwrap();
        s
    }

    #[test]
    fn objects_round_trip_and_reject_lies() {
        let r = rev(&FileId::random().unwrap(), &[], &DeviceId::random().unwrap());
        let b = encode_object(&r);
        assert_eq!(decode_object(&b), Some(r.clone()));
        assert!(decode_object(&b[1..]).is_none());
        let mut bad = r.clone();
        bad.file = FileId("../../etc".into());
        assert!(decode_object(&encode_object(&bad)).is_none(), "ids must be ids");
        let mut odd = MAGIC.to_vec();
        odd.extend_from_slice(&serde_json::to_vec(&r).unwrap());
        odd.push(b'\n');
        assert!(decode_object(&odd).is_none(), "hex `sealed` in the head isn't accepted");
    }

    #[test]
    fn prefixes_and_ids_are_checked() {
        assert_eq!(clean_prefix(" /notes/quire/ ").unwrap(), "notes/quire");
        assert_eq!(clean_prefix("").unwrap(), "");
        for bad in ["a/../b", "..", "a//b", "a\\b", "./a", "a\u{7}b"] {
            assert!(clean_prefix(bad).is_err(), "{bad}");
        }
        assert!(is_id(&DeviceId::random().unwrap().0));
        for bad in ["..", "ABCDEF00112233445566778899aabbcc", "0123456789abcdef0123456789abcde/", ""] {
            assert!(!is_id(bad), "{bad}");
        }
    }

    #[test]
    fn spaces_are_made_once_listed_and_read() {
        let store = MemoryObjects::new();
        assert_eq!(list_spaces(&store).unwrap(), []);
        let s = space(&store);
        let key = WrappedKey::wrap(&VaultKey::generate().unwrap(), "pass phrase", KdfParams::TEST).unwrap();
        assert!(create_space(&store, &s, &key).is_err(), "never overwritten");
        store.no_conditional.store(true, Ordering::Relaxed);
        assert!(create_space(&store, &s, &key).is_err(), "nor without conditional writes");
        let listed = list_spaces(&store).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].space, s);
        assert!(wrapped_key(&store, &s).is_ok());
        let other = SpaceId::random().unwrap();
        let raw = store.get(&format!("{ROOT}/{s}/space.json"), MAX_METADATA_OBJECT).unwrap().unwrap();
        store.set_raw(&format!("{ROOT}/{other}/space.json"), Some(raw.clone()));
        assert!(wrapped_key(&store, &other).is_err(), "its space.json names another space");
        let mut v: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        v["min_reader"] = 9.into();
        store.set_raw(&format!("{ROOT}/{s}/space.json"), Some(serde_json::to_vec(&v).unwrap()));
        assert!(wrapped_key(&store, &s).unwrap_err().to_string().contains("newer Quire"));
    }

    #[test]
    fn probe_tells_conditional_writes_apart() {
        let store = MemoryObjects::new();
        let p = probe(&store).unwrap();
        assert!(p.conditional_writes);
        assert!(store.keys().is_empty(), "the probe cleans up");
        store.no_conditional.store(true, Ordering::Relaxed);
        let p = probe(&store).unwrap();
        assert!(!p.conditional_writes);
        assert!(p.summary().contains("only its own files"));
        store.offline.store(true, Ordering::Relaxed);
        assert!(matches!(probe(&store), Err(StoreError::Offline(_))));
    }

    #[test]
    fn two_devices_see_each_other_and_ties_resolve_alike() {
        let store: Arc<MemoryObjects> = Arc::new(MemoryObjects::new());
        let s = space(&store);
        let (da, db) = (DeviceId::random().unwrap(), DeviceId::random().unwrap());
        let a = RemoteTransport::new(Arc::<MemoryObjects>::clone(&store), &s, da.clone(), None).unwrap();
        let b = RemoteTransport::new(Arc::<MemoryObjects>::clone(&store), &s, db.clone(), None).unwrap();
        let file = FileId::random().unwrap();
        a.pull(0).unwrap();
        let root = rev(&file, &[], &da);
        assert!(matches!(a.push(&root).unwrap(), PushOutcome::Accepted { .. }));
        assert!(b.pull(0).unwrap().is_empty(), "not uploaded until flushed");
        a.flush().unwrap();
        assert_eq!(b.pull(0).unwrap().len(), 1);
        let (ra, rb) = (rev(&file, &[&root.rev], &da), rev(&file, &[&root.rev], &db));
        a.push(&ra).unwrap();
        b.push(&rb).unwrap();
        a.flush().unwrap();
        b.flush().unwrap();
        let winner = ra.rev.clone().min(rb.rev.clone());
        let ha = a.pull(0).unwrap().into_iter().find(|r| r.file == file).unwrap();
        let hb = b.pull(0).unwrap().into_iter().find(|r| r.file == file).unwrap();
        assert_eq!((&ha.rev, &hb.rev), (&winner, &winner));
        let (loser, lrev) = if winner == ra.rev { (&b, &rb.rev) } else { (&a, &ra.rev) };
        assert_eq!(loser.fork_base(&file, lrev, &ha).map(|r| r.rev), Some(root.rev));
        let keys = store.keys();
        assert!(keys.iter().any(|k| k.ends_with(&format!("devices/{da}/000000000002.rev"))), "its second revision, by its number");
        assert!(keys.iter().any(|k| k.ends_with(&format!("tips/{db}"))));
    }

    #[test]
    fn an_upload_cut_short_resumes_and_a_lost_mirror_is_restored() {
        let store: Arc<MemoryObjects> = Arc::new(MemoryObjects::new());
        let s = space(&store);
        let d = DeviceId::random().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = FileId::random().unwrap();
        let mut revs = vec![rev(&file, &[], &d)];
        {
            let t = RemoteTransport::new(Arc::<MemoryObjects>::clone(&store), &s, d.clone(), Some(dir.path())).unwrap();
            t.pull(0).unwrap();
            t.push(&revs[0]).unwrap();
            for _ in 0..5 {
                let r = rev(&file, &[&revs.last().unwrap().rev], &d);
                t.push(&r).unwrap();
                revs.push(r);
            }
            store.writes_left.store(2, Ordering::Relaxed);
            assert!(matches!(t.flush(), Err(TransportError::Offline(_))), "cut after two uploads");
            assert!(t.pending().unwrap().contains("not uploaded yet"));
        }
        store.writes_left.store(WRITES_NOT_LIMITED, Ordering::Relaxed);
        let t = RemoteTransport::new(Arc::<MemoryObjects>::clone(&store), &s, d.clone(), Some(dir.path())).unwrap();
        t.pull(0).unwrap();
        assert!(t.pending().is_none(), "a new process finishes the upload");
        drop(t);
        let other = RemoteTransport::new(Arc::<MemoryObjects>::clone(&store), &s, DeviceId::random().unwrap(), None).unwrap();
        let got = other.pull(0).unwrap();
        assert_eq!(got.iter().map(|r| r.rev.clone()).collect::<Vec<_>>(), [revs.last().unwrap().rev.clone()]);
        assert_eq!(other.history(&file).unwrap().len(), 6, "every revision arrived, once");
        fs::remove_dir_all(dir.path().join("mirror")).unwrap();
        let t = RemoteTransport::new(Arc::<MemoryObjects>::clone(&store), &s, d.clone(), Some(dir.path())).unwrap();
        assert_eq!(t.pull(0).unwrap()[0].rev, revs.last().unwrap().rev, "its own revisions come back from the storage");
        let next = rev(&file, &[&revs.last().unwrap().rev], &d);
        assert!(matches!(t.push(&next).unwrap(), PushOutcome::Accepted { .. }));
        t.flush().unwrap();
        assert!(t.problem().is_none());
        assert!(store.keys().iter().any(|k| k.ends_with(&format!("devices/{d}/000000000007.rev"))));
    }

    #[test]
    fn a_second_computer_writing_as_this_device_is_noticed() {
        for conditional in [true, false] {
            let store: Arc<MemoryObjects> = Arc::new(MemoryObjects::new());
            store.no_conditional.store(!conditional, Ordering::Relaxed);
            let s = space(&store);
            let d = DeviceId::random().unwrap();
            let one = RemoteTransport::new(Arc::<MemoryObjects>::clone(&store), &s, d.clone(), None).unwrap();
            let two = RemoteTransport::new(Arc::<MemoryObjects>::clone(&store), &s, d.clone(), None).unwrap();
            one.pull(0).unwrap();
            two.pull(0).unwrap();
            one.push(&rev(&FileId::random().unwrap(), &[], &d)).unwrap();
            two.push(&rev(&FileId::random().unwrap(), &[], &d)).unwrap();
            one.flush().unwrap();
            assert!(two.flush().is_err(), "its object number holds other bytes; conditional: {conditional}");
            assert!(two.problem().is_some_and(|p| p.contains("Another computer")));
            #[expect(clippy::let_underscore_must_use, reason = "the pull only makes `one` read the tip; the push below is the check")]
            let _ = one.pull(0);
            assert!(two.push(&rev(&FileId::random().unwrap(), &[], &d)).is_err());
        }
    }

    #[test]
    fn fetched_objects_go_to_the_mirror_a_batch_at_a_time_within_a_budget() {
        let store: Arc<MemoryObjects> = Arc::new(MemoryObjects::new());
        let s = space(&store);
        let db = DeviceId::random().unwrap();
        let b = RemoteTransport::new(Arc::<MemoryObjects>::clone(&store), &s, db.clone(), None).unwrap();
        b.pull(0).unwrap();
        for _ in 0..(OBJECTS_HELD_IN_MEMORY * 3) {
            b.push(&rev(&FileId::random().unwrap(), &[], &db)).unwrap();
        }
        b.flush().unwrap();
        let a = RemoteTransport::new(Arc::<MemoryObjects>::clone(&store), &s, DeviceId::random().unwrap(), None).unwrap();
        let mut m = a.lock();
        a.start(&mut m).unwrap();
        let mut smaller_than_one_batch = 1;
        let stopped = a.fetch_into(&mut m, &db, OBJECTS_HELD_IN_MEMORY * 3, &mut smaller_than_one_batch).unwrap();
        assert!(matches!(stopped, FetchStopped::AtThePassLimit));
        assert_eq!(m.fetched[&db].done, OBJECTS_HELD_IN_MEMORY);
        assert_eq!(read_logs(&a.device_dir(&db)).len() as u64, OBJECTS_HELD_IN_MEMORY);
        let saved: HashMap<String, Progress> = serde_json::from_slice(&fs::read(a.progress_path()).unwrap()).unwrap();
        assert_eq!(saved[&db.0].done, OBJECTS_HELD_IN_MEMORY);
        drop(m);
        a.pull(0).unwrap();
        assert!(!a.more_to_fetch());
        assert_eq!(a.lock().fetched[&db].done, OBJECTS_HELD_IN_MEMORY * 3);
    }

    #[test]
    fn lost_ranges_split_and_merge() {
        let mut p = Progress::default();
        p.lose(2, 2);
        p.lose(3, 3);
        p.lose(7, 9);
        assert_eq!(p.lost, [(2, 3), (7, 9)]);
        p.found(8);
        assert_eq!(p.lost, [(2, 3), (7, 7), (9, 9)]);
        p.found(2);
        p.found(7);
        assert_eq!((p.lost_count(), p.lost_numbers(5)), (2, vec![3, 9]));
        p.lose(5, 4);
        assert_eq!(p.lost.len(), 2);
    }

    #[test]
    fn hostile_objects_and_names_are_never_used() {
        let store: Arc<MemoryObjects> = Arc::new(MemoryObjects::new());
        let s = space(&store);
        let (da, db) = (DeviceId::random().unwrap(), DeviceId::random().unwrap());
        store.set_raw(&format!("{ROOT}/{s}/tips/.."), Some(br#"{"n":5}"#.to_vec()));
        store.set_raw(&format!("{ROOT}/{s}/tips/x/y"), Some(br#"{"n":5}"#.to_vec()));
        let says_it_is_from_a = rev(&FileId::random().unwrap(), &[], &da);
        store.set_raw(&object_key(&s, &db, 1), Some(encode_object(&says_it_is_from_a)));
        store.set_raw(&tip_key(&s, &db), Some(br#"{"n":1,"w":"x"}"#.to_vec()));
        let promises_more_than_there_is = DeviceId::random().unwrap();
        store.set_raw(&tip_key(&s, &promises_more_than_there_is), Some(br#"{"n":1000000000000,"w":"x"}"#.to_vec()));
        let a = RemoteTransport::new(Arc::<MemoryObjects>::clone(&store), &s, da, None).unwrap();
        assert_eq!(a.pull(0).unwrap(), []);
        assert!(a.waiting().is_some());
        let entries: Vec<String> =
            fs::read_dir(a.mirror.join("devices")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(entries.iter().all(|n| is_id(n)), "{entries:?}");
    }
}
