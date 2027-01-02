// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, SystemTime};

use crossbeam_channel::{Receiver, Sender};
use quire_base::cache::{self, Kind};
use sha2::{Digest as _, Sha256};

use crate::storage::UNKNOWN_MTIME;
use crate::{FileStat, NotePath, Result, Storage, Vault, VaultError};

pub const CACHE_PATH: &str = ".quire/cache/manifest";
pub const FORMAT: u32 = 2;
pub const BUILDER: u32 = 1;
pub const RACY_WINDOW: Duration = Duration::from_secs(2);
pub const HASH_BUFFER: usize = 64 * 1024;
const MIN_TOMBSTONES: usize = 1024;
const LIVE_ROWS_PER_TOMBSTONE: usize = 4;
const HASH_LEN: usize = 32;
const EPOCH_LEN: usize = 16;
const NO_HASH: FileHash = FileHash([0; HASH_LEN]);
const EPOCH_NOT_SET_YET: [u8; EPOCH_LEN] = [0; EPOCH_LEN];

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileHash(pub [u8; HASH_LEN]);

impl FileHash {
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    pub fn of_reader(mut reader: impl std::io::Read) -> std::io::Result<(Self, u64)> {
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; HASH_BUFFER];
        let mut len = 0u64;
        loop {
            match reader.read(&mut buf) {
                Ok(0) => return Ok((Self(hasher.finalize().into()), len)),
                Ok(n) => {
                    hasher.update(&buf[..n]);
                    len += n as u64;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    pub fn to_hex(self) -> String {
        quire_base::enc::hex(&self.0)
    }
}

impl std::fmt::Debug for FileHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FileHash({})", self.to_hex())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub path: NotePath,
    pub size: u64,
    pub mtime_ns: u64,
    pub hash: FileHash,
    pub generation: u64,
    pub gone: bool,
    racy: bool,
}

impl Row {
    pub const fn is_racy(&self) -> bool {
        self.racy
    }

    fn bury(&mut self, generation: u64) {
        (self.gone, self.generation) = (true, generation);
        (self.hash, self.size, self.mtime_ns, self.racy) = (NO_HASH, 0, UNKNOWN_MTIME, false);
    }

    fn trusts(&self, stat: Option<FileStat>) -> bool {
        !self.gone && !self.racy && self.mtime_ns != UNKNOWN_MTIME && stat == Some(FileStat { size: self.size, mtime_ns: self.mtime_ns })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Delta {
    pub epoch: [u8; EPOCH_LEN],
    pub generation: u64,
    pub changed: Vec<Row>,
    pub removed: Vec<NotePath>,
    pub unread: Vec<(NotePath, String)>,
    pub verified: bool,
    pub read: usize,
}

impl Delta {
    pub const fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.removed.is_empty()
    }
}

pub type Clock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    OurWrite,
    FoundByReading,
}

#[derive(Debug, Clone)]
enum Own {
    Written { path: NotePath, size: u64, hash: FileHash, source: Source },
    Removed(NotePath),
}

impl Own {
    const fn path(&self) -> &NotePath {
        match self {
            Self::Written { path, .. } | Self::Removed(path) => path,
        }
    }
}

#[derive(Debug)]
struct Table {
    epoch: [u8; EPOCH_LEN],
    generation: u64,
    floor: u64,
    rows: BTreeMap<NotePath, Row>,
    version: u64,
    scanning: bool,
    touched: HashSet<NotePath>,
    scans: u64,
    outbox: Vec<Delta>,
}

impl Table {
    fn fresh(epoch: [u8; EPOCH_LEN]) -> Self {
        Self {
            epoch,
            generation: 0,
            floor: 0,
            rows: BTreeMap::new(),
            version: 0,
            scanning: false,
            touched: HashSet::new(),
            scans: 0,
            outbox: Vec::new(),
        }
    }

    fn apply_own(&mut self, own: Own) {
        if self.scanning {
            self.touched.insert(own.path().clone());
        }
        let next = self.generation + 1;
        match own {
            Own::Written { path, size, hash, source } => {
                match self.rows.get_mut(&path) {
                    Some(r) if source == Source::FoundByReading && !r.gone && r.hash == hash => return,
                    Some(r) if !r.gone && r.hash == hash => {
                        r.size = size;
                        r.mtime_ns = UNKNOWN_MTIME;
                        r.racy = true;
                    }
                    _ => {
                        let row =
                            Row { path: path.clone(), size, mtime_ns: UNKNOWN_MTIME, hash, generation: next, gone: false, racy: true };
                        if source == Source::FoundByReading {
                            self.outbox.push(Delta { epoch: self.epoch, generation: next, changed: vec![row.clone()], ..Delta::default() });
                        }
                        self.rows.insert(path, row);
                        self.generation = next;
                    }
                }
                self.version += 1;
            }
            Own::Removed(path) => {
                if let Some(r) = self.rows.get_mut(&path)
                    && !r.gone
                {
                    r.bury(next);
                    self.generation = next;
                    self.version += 1;
                }
            }
        }
    }

    fn drain(&mut self, pending: &Mutex<Vec<Own>>) {
        let queued = std::mem::take(&mut *pending.lock().unwrap_or_else(PoisonError::into_inner));
        for own in queued {
            self.apply_own(own);
        }
    }

    fn apply_scan(&mut self, listed: &HashSet<NotePath>, read: Vec<Row>, mut unread: Vec<(NotePath, String)>, verified: bool) -> Delta {
        let next = self.generation + 1;
        for (p, _) in &unread {
            if let Some(r) = self.rows.get_mut(p)
                && !r.gone
                && !r.racy
                && !self.touched.contains(p)
            {
                r.racy = true;
                self.version += 1;
            }
        }
        unread.sort();
        let mut delta = Delta { unread, verified, ..Delta::default() };
        for mut row in read {
            if self.touched.contains(&row.path) {
                continue;
            }
            match self.rows.get_mut(&row.path) {
                Some(old) if !old.gone && old.hash == row.hash => {
                    if (old.size, old.mtime_ns, old.racy) != (row.size, row.mtime_ns, row.racy) {
                        (old.size, old.mtime_ns, old.racy) = (row.size, row.mtime_ns, row.racy);
                        self.version += 1;
                    }
                }
                _ => {
                    row.generation = next;
                    delta.changed.push(row.clone());
                    self.rows.insert(row.path.clone(), row);
                }
            }
        }
        for (p, r) in &mut self.rows {
            if !r.gone && !listed.contains(p) && !self.touched.contains(p) {
                r.bury(next);
                delta.removed.push(p.clone());
            }
        }
        if !delta.is_empty() {
            self.generation = next;
            self.version += 1;
        }
        self.prune_tombstones();
        self.scans += 1;
        delta.changed.sort_by(|a, b| a.path.cmp(&b.path));
        (delta.epoch, delta.generation) = (self.epoch, self.generation);
        delta
    }

    fn prune_tombstones(&mut self) {
        let tombs = self.rows.values().filter(|r| r.gone).count();
        let live = self.rows.len() - tombs;
        let limit = MIN_TOMBSTONES.max(live / LIVE_ROWS_PER_TOMBSTONE);
        if tombs <= limit {
            return;
        }
        let mut gens: Vec<u64> = self.rows.values().filter(|r| r.gone).map(|r| r.generation).collect();
        gens.sort_unstable();
        let cut = gens[tombs - limit / 2 - 1];
        self.rows.retain(|_, r| !(r.gone && r.generation <= cut));
        self.floor = self.floor.max(cut);
        self.version += 1;
    }
}

#[derive(Debug, Default)]
struct Saved {
    version: u64,
    kept_newer: bool,
}

struct Shared {
    storage: Arc<dyn Storage>,
    file: Option<PathBuf>,
    origin: [u8; 32],
    clock: Clock,
    table: RwLock<Table>,
    pending: Mutex<Vec<Own>>,
    scanning: Mutex<()>,
    subscribers: Mutex<Vec<Sender<Arc<Delta>>>>,
    saved: Mutex<Saved>,
}

#[derive(Clone)]
pub struct Manifest {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Manifest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let t = self.read();
        f.debug_struct("Manifest")
            .field("file", &self.shared.file)
            .field("generation", &t.generation)
            .field("rows", &t.rows.len())
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct ScanMark<'a>(&'a RwLock<Table>);

impl Drop for ScanMark<'_> {
    fn drop(&mut self) {
        let mut t = self.0.write().unwrap_or_else(PoisonError::into_inner);
        t.scanning = false;
        t.touched.clear();
    }
}

impl Manifest {
    pub fn open(vault: &Vault) -> Self {
        Self::open_with_clock(vault, Arc::new(SystemTime::now))
    }

    pub fn open_with_clock(vault: &Vault, clock: Clock) -> Self {
        let storage = Arc::clone(vault.storage());
        let file = storage.absolute(&NotePath::new(CACHE_PATH));
        let origin: [u8; 32] = Sha256::digest(file.as_ref().map_or_default(|f| f.to_string_lossy().into_owned()).as_bytes()).into();
        let loaded = file.as_ref().and_then(|f| cache::read(f, Kind::MANIFEST, FORMAT, BUILDER)).and_then(|b| decode(&b, &origin));
        let mut table = loaded.unwrap_or_else(|| Table::fresh(EPOCH_NOT_SET_YET));
        table.epoch = new_epoch(&origin);
        let saved = Saved { version: table.version, kept_newer: false };
        Self {
            shared: Arc::new(Shared {
                storage,
                file,
                origin,
                clock,
                table: RwLock::new(table),
                pending: Mutex::new(Vec::new()),
                scanning: Mutex::new(()),
                subscribers: Mutex::new(Vec::new()),
                saved: Mutex::new(saved),
            }),
        }
    }

    fn read(&self) -> RwLockReadGuard<'_, Table> {
        self.shared.table.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Table> {
        self.shared.table.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn settle(&self) {
        if lock(&self.shared.pending).is_empty() {
            return;
        }
        let Ok(mut t) = self.shared.table.try_write() else { return };
        t.drain(&self.shared.pending);
        let out = std::mem::take(&mut t.outbox);
        drop(t);
        self.send(out);
    }

    pub fn scan(&self) -> Result<Delta> {
        self.run_scan(&|_| true, false)
    }

    pub fn verify(&self) -> Result<Delta> {
        self.run_scan(&|_| false, true)
    }

    pub fn verify_where(&self, which: &dyn Fn(&NotePath) -> bool) -> Result<Delta> {
        self.run_scan(&|p| !which(p), true)
    }

    fn run_scan(&self, trust: &dyn Fn(&NotePath) -> bool, verified: bool) -> Result<Delta> {
        let sh = &*self.shared;
        let _one = lock(&sh.scanning);
        let start_ns = FileStat::nanos((sh.clock)());
        let found_before_the_listing = {
            let mut t = self.write();
            t.drain(&sh.pending);
            t.scanning = true;
            t.touched.clear();
            std::mem::take(&mut t.outbox)
        };
        self.send(found_before_the_listing);
        let mark = ScanMark(&sh.table);
        let listing = sh.storage.list_stat()?;
        let to_read: Vec<(NotePath, Option<FileStat>)> = {
            let t = self.read();
            listing.iter().filter(|(p, st)| !(trust(p) && t.rows.get(p).is_some_and(|r| r.trusts(*st)))).cloned().collect()
        };
        let mut read = Vec::with_capacity(to_read.len());
        let mut vanished = HashSet::new();
        let mut unread = Vec::new();
        for (path, stat) in to_read {
            match sh.storage.hash_file(&path) {
                Ok((hash, size)) => {
                    let mtime_ns = stat.map_or(UNKNOWN_MTIME, |s| s.mtime_ns);
                    let racy = mtime_ns == UNKNOWN_MTIME || mtime_ns.saturating_add(RACY_NS) > start_ns;
                    read.push(Row { path, size, mtime_ns, hash, generation: 0, gone: false, racy });
                }
                Err(VaultError::NotFound(_)) => {
                    vanished.insert(path);
                }
                Err(e) => unread.push((path, e.to_string())),
            }
        }
        let listed: HashSet<NotePath> = listing.into_iter().map(|(p, _)| p).filter(|p| !vanished.contains(p)).collect();
        let opened = read.len() + unread.len();
        let (delta, found_during_the_scan) = {
            let mut t = self.write();
            let mut delta = t.apply_scan(&listed, read, unread, verified);
            delta.read = opened;
            t.drain(&sh.pending);
            (delta, std::mem::take(&mut t.outbox))
        };
        drop(mark);
        if !delta.is_empty() {
            self.send(vec![delta.clone()]);
        }
        self.send(found_during_the_scan);
        Ok(delta)
    }

    pub fn note_written(&self, path: &NotePath, bytes: &[u8]) -> FileHash {
        let hash = FileHash::of(bytes);
        self.own(Own::Written { path: path.clone(), size: bytes.len() as u64, hash, source: Source::OurWrite });
        hash
    }

    pub fn observed(&self, path: &NotePath, bytes: &[u8]) -> FileHash {
        let hash = FileHash::of(bytes);
        self.own(Own::Written { path: path.clone(), size: bytes.len() as u64, hash, source: Source::FoundByReading });
        hash
    }

    pub fn note_removed(&self, path: &NotePath) {
        self.own(Own::Removed(path.clone()));
    }

    fn own(&self, own: Own) {
        let Ok(mut t) = self.shared.table.try_write() else {
            lock(&self.shared.pending).push(own);
            return;
        };
        t.drain(&self.shared.pending);
        t.apply_own(own);
        let out = std::mem::take(&mut t.outbox);
        drop(t);
        self.send(out);
    }

    fn send(&self, deltas: Vec<Delta>) {
        if deltas.is_empty() {
            return;
        }
        let mut subs = lock(&self.shared.subscribers);
        for d in deltas {
            let d = Arc::new(d);
            subs.retain(|s| s.send(Arc::clone(&d)).is_ok());
        }
    }

    pub fn get(&self, path: &NotePath) -> Option<Row> {
        self.settle();
        let queued = lock(&self.shared.pending).iter().rev().find(|o| o.path() == path).cloned();
        let t = self.read();
        match queued {
            Some(Own::Written { source: Source::FoundByReading, hash, .. })
                if t.rows.get(path).is_some_and(|r| !r.gone && r.hash == hash) =>
            {
                t.rows.get(path).cloned()
            }
            Some(Own::Written { path, size, hash, .. }) => {
                Some(Row { path, size, mtime_ns: UNKNOWN_MTIME, hash, generation: t.generation + 1, gone: false, racy: true })
            }
            Some(Own::Removed(_)) => None,
            None => t.rows.get(path).filter(|r| !r.gone).cloned(),
        }
    }

    pub fn has(&self, path: &NotePath) -> bool {
        self.get(path).is_some()
    }

    pub fn since(&self, generation: u64) -> Option<Vec<Row>> {
        self.settle();
        let t = self.read();
        (generation >= t.floor).then(|| t.rows.values().filter(|r| r.generation > generation).cloned().collect())
    }

    pub fn rows(&self) -> Vec<Row> {
        self.settle();
        self.read().rows.values().filter(|r| !r.gone).cloned().collect()
    }

    pub fn generation(&self) -> u64 {
        self.settle();
        self.read().generation
    }

    pub fn epoch(&self) -> [u8; EPOCH_LEN] {
        self.read().epoch
    }

    pub fn scanned(&self) -> bool {
        self.read().scans > 0
    }

    pub fn subscribe(&self) -> Receiver<Arc<Delta>> {
        let (tx, rx) = crossbeam_channel::unbounded();
        lock(&self.shared.subscribers).push(tx);
        rx
    }

    pub fn is_dirty(&self) -> bool {
        self.settle();
        let saved = lock(&self.shared.saved);
        !saved.kept_newer && self.shared.file.is_some() && saved.version != self.read().version
    }

    pub fn flush(&self) -> std::io::Result<()> {
        let Some(file) = &self.shared.file else { return Ok(()) };
        self.settle();
        let mut saved = lock(&self.shared.saved);
        let (body, version) = {
            let t = self.read();
            if saved.kept_newer || saved.version == t.version {
                return Ok(());
            }
            (encode(&t, &self.shared.origin), t.version)
        };
        match cache::write(file, Kind::MANIFEST, FORMAT, BUILDER, &body)? {
            cache::Written::Written => saved.version = version,
            cache::Written::KeptNewer => saved.kept_newer = true,
        }
        Ok(())
    }
}

const RACY_NS: u64 = RACY_WINDOW.as_nanos() as u64;

fn new_epoch(origin: &[u8; 32]) -> [u8; EPOCH_LEN] {
    quire_base::rand::bytes::<EPOCH_LEN>().unwrap_or_else(|_| epoch_that_only_differs_from_the_last(origin))
}

fn epoch_that_only_differs_from_the_last(origin: &[u8; 32]) -> [u8; EPOCH_LEN] {
    let mut h = Sha256::new();
    h.update(FileStat::nanos(SystemTime::now()).to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    h.update(origin);
    let d = h.finalize();
    let mut e = [0u8; EPOCH_LEN];
    e.copy_from_slice(&d[..EPOCH_LEN]);
    e
}

const BODY_HEADER_LEN: usize = HASH_LEN + 3 * size_of::<u64>();
const TYPICAL_ROW_LEN: usize = 88;
const GONE: u8 = 1;
const RACY: u8 = 2;

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn encode(t: &Table, origin: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(BODY_HEADER_LEN + t.rows.len() * TYPICAL_ROW_LEN);
    out.extend_from_slice(origin);
    out.extend_from_slice(&t.generation.to_le_bytes());
    out.extend_from_slice(&t.floor.to_le_bytes());
    out.extend_from_slice(&(t.rows.len() as u64).to_le_bytes());
    for r in t.rows.values() {
        let p = r.path.as_str().as_bytes();
        put_varint(&mut out, p.len() as u64);
        out.extend_from_slice(p);
        out.push(if r.gone { GONE } else { 0 } | if r.racy { RACY } else { 0 });
        put_varint(&mut out, r.generation);
        if !r.gone {
            put_varint(&mut out, r.size);
            out.extend_from_slice(&r.mtime_ns.to_le_bytes());
            out.extend_from_slice(&r.hash.0);
        }
    }
    out
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.0.len() {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn u64(&mut self) -> Option<u64> {
        self.array::<8>().map(u64::from_le_bytes)
    }

    fn varint(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.take(1)?[0];
            v |= u64::from(b & 0x7f).checked_shl(shift)?;
            if b & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
}

fn decode(body: &[u8], origin: &[u8; 32]) -> Option<Table> {
    let mut r = Reader(body);
    if r.array::<32>()? != *origin {
        return None;
    }
    let mut t = Table::fresh(EPOCH_NOT_SET_YET);
    t.generation = r.u64()?;
    t.floor = r.u64()?;
    let count = r.u64()?;
    let mut last: Option<NotePath> = None;
    for _ in 0..count {
        let len = usize::try_from(r.varint()?).ok()?;
        let raw = std::str::from_utf8(r.take(len)?).ok()?;
        if raw.is_empty() || !quire_base::path::Rule::InsideRoot.accepts(raw) {
            return None;
        }
        let path = NotePath::new(raw);
        if path.as_str() != raw || last.as_ref().is_some_and(|l| *l >= path) {
            return None;
        }
        let flags = r.take(1)?[0];
        let generation = r.varint()?;
        let (gone, racy) = (flags & GONE != 0, flags & RACY != 0);
        if flags & !(GONE | RACY) != 0 || (gone && racy) || generation > t.generation {
            return None;
        }
        let mut row = Row { path: path.clone(), size: 0, mtime_ns: UNKNOWN_MTIME, hash: NO_HASH, generation, gone, racy };
        if !gone {
            row.size = r.varint()?;
            row.mtime_ns = r.u64()?;
            row.hash = FileHash(r.array::<32>()?);
        }
        last = Some(path.clone());
        t.rows.insert(path, row);
    }
    r.0.is_empty().then_some(t)
}

#[cfg(test)]
mod tests;
