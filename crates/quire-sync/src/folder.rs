// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::compact::{Manifest, Node, Part, Policy, Stats};
use crate::crypto::WrappedKey;
use crate::keyring::{DeviceRecord, EpochRecord, KeySet, LaneRules};
use crate::protocol::{Content, DeviceId, FileId, LanePos, PushOutcome, RevId, Revision, Sealing, SpaceId};
use crate::transport::{BatchOutcome, BatchReply, Fork, Transport, TransportError};

pub const FOLDER_NAME: &str = "Quire Sync";
pub(crate) const SEGMENT_LIMIT: u64 = 1 << 20;
pub const SHARED_LANE: &str = "shared";
const FORMAT_0_8_READS: u32 = 1;
pub(crate) const LEVEL_BEFORE_MIN_READER: u32 = 1;
pub const READER_FORMAT: u32 = 4;
pub const LEVEL_HARDENED: u32 = 4;
pub const LOWERED: &str = "The vault's sync format was lowered in the sync storage (Quire never does that; a removed device or someone else with access to the storage may have). Sync stopped on this device so nothing is sealed the old way.";
pub const SETTLE_TICKS: u32 = 72;
const TICK_SECS: i64 = 10 * 60;
const NOT_NUMBERED: u64 = 0;
const LEFTOVER_AGE: std::time::Duration = std::time::Duration::from_hours(24);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    at: i64,
    ticks: u32,
    last: i64,
}

impl Seen {
    const fn first(now: i64) -> Self {
        Self { at: now, ticks: 0, last: now }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SpaceFile {
    format: u32,
    space: SpaceId,
    created: i64,
    wrapped_key: WrappedKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min_reader: Option<u32>,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

impl SpaceFile {
    fn level(&self) -> u32 {
        self.min_reader.unwrap_or(LEVEL_BEFORE_MIN_READER)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderSpaceInfo {
    pub space: SpaceId,
    pub created: i64,
    pub devices: usize,
}

pub fn sync_root(chosen: &Path) -> PathBuf {
    if chosen.file_name().is_some_and(|n| n == FOLDER_NAME) { chosen.to_path_buf() } else { chosen.join(FOLDER_NAME) }
}

fn io_err(what: &str, e: &std::io::Error) -> TransportError {
    TransportError::Offline(format!("{what}: {e}"))
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

pub(crate) fn is_segment_name(name: &str) -> bool {
    parse_segment_name(name).is_some()
}

fn parse_segment_name(name: &str) -> Option<u32> {
    const DIGITS: usize = 6;
    let digits = name.strip_suffix(".jsonl")?;
    (digits.len() == DIGITS && digits.bytes().all(|b| b.is_ascii_digit())).then(|| digits.parse().ok())?
}

pub(crate) fn segment_path(device_dir: &Path, number: u32) -> PathBuf {
    device_dir.join(format!("{number:06}.jsonl"))
}

fn last_segment(device_dir: &Path) -> std::io::Result<Option<u32>> {
    Ok(fs::read_dir(device_dir)?.flatten().filter_map(|e| parse_segment_name(e.file_name().to_str()?)).max())
}

pub(crate) fn segment_to_append_to(device_dir: &Path) -> std::io::Result<PathBuf> {
    let is_full = |n: u32| fs::metadata(segment_path(device_dir, n)).map_or(0, |m| m.len()) >= SEGMENT_LIMIT;
    Ok(match last_segment(device_dir)? {
        Some(n) if is_full(n) => segment_path(device_dir, n + 1),
        Some(n) => segment_path(device_dir, n),
        None => segment_path(device_dir, 1),
    })
}

use quire_base::fs::{Options, sweep_leftovers, write_atomic};

pub fn create_space(root: &Path, space: &SpaceId, key: &WrappedKey) -> Result<(), TransportError> {
    create_space_at(root, space, key, LEVEL_BEFORE_MIN_READER)
}

pub fn create_space_at(root: &Path, space: &SpaceId, key: &WrappedKey, level: u32) -> Result<(), TransportError> {
    let dir = root.join(&space.0);
    fs::create_dir_all(dir.join("devices")).map_err(|e| io_err("can't create the sync folder", &e))?;
    let file = SpaceFile {
        format: FORMAT_0_8_READS.max(level),
        space: space.clone(),
        created: unix_now(),
        wrapped_key: key.clone(),
        min_reader: (level > LEVEL_BEFORE_MIN_READER).then_some(level),
        other: serde_json::Map::new(),
    };
    let json = serde_json::to_vec_pretty(&file).unwrap_or_default();
    write_atomic(&dir.join("space.json"), &json, Options::EXISTING_FOLDER).map_err(|e| io_err("can't write to the sync folder", &e))
}

fn read_space(dir: &Path) -> Result<SpaceFile, TransportError> {
    let bytes = fs::read(dir.join("space.json")).map_err(|e| io_err("can't read the vault in the sync folder", &e))?;
    let f: SpaceFile = serde_json::from_slice(&bytes)
        .map_err(|e| TransportError::Refused(format!("the vault's space.json is damaged or still downloading ({e})")))?;
    if f.min_reader.is_some_and(|m| m > READER_FORMAT) {
        return Err(TransportError::Refused("this vault was made by a newer Quire; update Quire on this device".into()));
    }
    Ok(f)
}

pub fn open_lane(root: &Path, space: &SpaceId, lane: &str) -> Result<(), TransportError> {
    fs::create_dir_all(root.join(&space.0).join(lane).join("devices")).map_err(|e| io_err("can't write to the sync folder", &e))
}

pub fn lane_exists(root: &Path, space: &SpaceId, lane: &str) -> bool {
    root.join(&space.0).join(lane).join("devices").is_dir()
}

pub fn min_reader(root: &Path, space: &SpaceId) -> Result<u32, TransportError> {
    Ok(read_space(&root.join(&space.0))?.level())
}

pub fn raise_min_reader(root: &Path, space: &SpaceId, min: u32) -> Result<(), TransportError> {
    let dir = root.join(&space.0);
    let mut f = read_space(&dir)?;
    f.format = f.format.max(min);
    f.min_reader = Some(f.level().max(min));
    let json = serde_json::to_vec_pretty(&f).unwrap_or_default();
    write_atomic(&dir.join("space.json"), &json, Options::EXISTING_FOLDER).map_err(|e| io_err("can't write to the sync folder", &e))
}

pub fn list_spaces(root: &Path) -> Result<Vec<FolderSpaceInfo>, TransportError> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(root).map_err(|e| io_err("can't read the sync folder", &e))?;
    let mut out: Vec<FolderSpaceInfo> = entries
        .flatten()
        .filter_map(|e| read_space(&e.path()).ok().map(|f| (e.path(), f)))
        .map(|(dir, f)| FolderSpaceInfo {
            space: f.space,
            created: f.created,
            devices: fs::read_dir(dir.join("devices")).map_or(0, |d| d.flatten().filter(|e| e.path().is_dir()).count()),
        })
        .collect();
    out.sort_by(|a, b| (a.created, &a.space).cmp(&(b.created, &b.space)));
    Ok(out)
}

pub fn wrapped_key(root: &Path, space: &SpaceId) -> Result<WrappedKey, TransportError> {
    Ok(read_space(&root.join(&space.0))?.wrapped_key)
}

#[derive(Debug, Clone)]
struct LinePlace {
    path: Arc<PathBuf>,
    offset: u64,
    len: usize,
}

#[derive(Debug, Clone)]
struct KnownRevision {
    file: FileId,
    parents: Vec<RevId>,
    device: DeviceId,
    place: LinePlace,
}

#[derive(Debug, Default)]
struct Index {
    revs: HashMap<RevId, KnownRevision>,
    children: HashMap<RevId, Vec<RevId>>,
    roots: HashMap<FileId, Vec<RevId>>,
    read_to: HashMap<PathBuf, (u64, u64)>,
    delivered: HashMap<FileId, (RevId, u64)>,
    seq: u64,
    mine: HashSet<RevId>,
    scanned_once: bool,
    problem: Option<String>,
    waiting_for_download: usize,
    snapshot: Option<Manifest>,
    snapshots_checked: HashSet<String>,
    parents_of_missing: HashMap<RevId, RevId>,
    links_across_dropped: HashMap<RevId, Vec<RevId>>,
    starts_after_snapshot: HashMap<FileId, RevId>,
    lane_end: HashMap<DeviceId, LanePos>,
    a_line_needs_a_newer_key: bool,
    lanes_held: BTreeSet<DeviceId>,
    oldest_named_but_missing: HashMap<FileId, BTreeSet<RevId>>,
}

impl Index {
    fn forget_what_was_read(&mut self) {
        *self = Self {
            delivered: std::mem::take(&mut self.delivered),
            seq: self.seq,
            mine: std::mem::take(&mut self.mine),
            scanned_once: self.scanned_once,
            problem: self.problem.take(),
            snapshots_checked: std::mem::take(&mut self.snapshots_checked),
            ..Self::default()
        };
    }
}

#[derive(Debug)]
pub struct FolderTransport {
    dir: PathBuf,
    logs: PathBuf,
    space: SpaceId,
    lane_name: String,
    device: DeviceId,
    seq_file: Option<PathBuf>,
    seen_file: Option<PathBuf>,
    own_file: Option<PathBuf>,
    index: Mutex<Index>,
    keys: Mutex<Option<KeySet>>,
    removed: Mutex<BTreeMap<DeviceId, LanePos>>,
    level: AtomicU32,
    floor: AtomicU32,
    rules: Mutex<LaneRules>,
    settle: i64,
    check_lines: bool,
}

pub fn is_device_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn segment_number(path: &Path) -> u32 {
    path.file_name().and_then(|n| n.to_str()).and_then(parse_segment_name).unwrap_or(0)
}

use crate::compact::sha256_hex;

impl FolderTransport {
    pub fn new(root: &Path, space: &SpaceId, device: DeviceId, state_dir: Option<&Path>) -> Self {
        let seq_file = state_dir.map(|d| d.join("folder-seq"));
        let saved = seq_file.as_ref().and_then(|f| fs::read_to_string(f).ok()).and_then(|s| s.trim().parse::<u64>().ok());
        let clock = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX));
        let seq = saved.unwrap_or(clock);
        let dir = root.join(&space.0);
        let level = read_space(&dir).ok().map_or(LEVEL_BEFORE_MIN_READER, |f| f.level());
        Self {
            logs: dir.clone(),
            dir,
            space: space.clone(),
            lane_name: String::new(),
            device,
            seq_file,
            seen_file: state_dir.map(|d| d.join("snapshots-seen.json")),
            own_file: state_dir.map(|d| d.join("folder-own.json")),
            index: Mutex::new(Index { seq, ..Index::default() }),
            keys: Mutex::new(None),
            removed: Mutex::new(BTreeMap::new()),
            level: AtomicU32::new(level),
            floor: AtomicU32::new(0),
            rules: Mutex::new(LaneRules::default()),
            settle: crate::compact::SETTLE,
            check_lines: true,
        }
    }

    pub fn lane(root: &Path, space: &SpaceId, device: DeviceId, state_dir: Option<&Path>, lane: &str) -> Self {
        let dir = state_dir.map(|d| d.join(format!("lane-{lane}")));
        if let Some(d) = &dir {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "without it only the lane's counters aren't kept, and nothing else is stored there"
            )]
            let _ = fs::create_dir_all(d);
        }
        let mut t = Self::new(root, space, device, dir.as_deref());
        t.logs = t.dir.join(lane);
        t.lane_name = lane.to_string();
        t
    }

    #[must_use]
    pub fn with_keys(self, keys: impl Into<KeySet>) -> Self {
        *self.keys.lock().unwrap_or_else(PoisonError::into_inner) = Some(keys.into());
        self
    }

    pub fn set_keys(&self, keys: KeySet) {
        let lines_wait_for_a_key = self.lock().a_line_needs_a_newer_key;
        *self.keys.lock().unwrap_or_else(PoisonError::into_inner) = Some(keys);
        if lines_wait_for_a_key {
            self.reset();
        }
    }

    fn keyset(&self) -> Option<KeySet> {
        self.keys.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn set_removed(&self, removed: BTreeMap<DeviceId, LanePos>) {
        let changed = {
            let mut r = self.removed.lock().unwrap_or_else(PoisonError::into_inner);
            let changed = *r != removed;
            *r = removed;
            changed
        };
        if changed {
            self.reset();
        }
    }

    pub fn set_rules(&self, rules: LaneRules) {
        let changed = {
            let mut r = self.rules.lock().unwrap_or_else(PoisonError::into_inner);
            let changed = *r != rules;
            *r = rules;
            changed
        };
        if changed {
            self.reset();
        }
    }

    fn rules(&self) -> LaneRules {
        self.rules.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn set_floor(&self, level: u32) {
        self.floor.fetch_max(level, Ordering::Relaxed);
    }

    #[cfg(feature = "remote")]
    pub(crate) fn floor(&self) -> u32 {
        self.floor.load(Ordering::Relaxed)
    }

    pub const fn settle(&self) -> i64 {
        self.settle
    }

    pub fn reload(&self) {
        self.reset();
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn with_settle(mut self, secs: i64) -> Self {
        self.settle = secs;
        self
    }

    #[doc(hidden)]
    pub const fn set_settle(&mut self, secs: i64) {
        self.settle = secs;
    }

    pub const fn set_check_lines(&mut self, on: bool) {
        self.check_lines = on;
    }

    fn reset(&self) {
        let mut ix = self.lock();
        ix.forget_what_was_read();
        ix.scanned_once = false;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Index> {
        self.index.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn own_dir(&self) -> PathBuf {
        self.logs.join("devices").join(&self.device.0)
    }

    fn check_folder(&self) -> Result<(), TransportError> {
        if self.dir.join("space.json").is_file() || self.dir.join("devices").is_dir() {
            Ok(())
        } else {
            Err(TransportError::Offline(format!(
                "the sync folder isn't available ({}); is the drive connected and the sync app running?",
                self.dir.display()
            )))
        }
    }

    pub fn problem(&self) -> Option<String> {
        self.lock().problem.clone()
    }

    pub fn waiting(&self) -> Option<String> {
        let ix = self.lock();
        let n = ix.waiting_for_download;
        let mut out = Vec::new();
        if n > 0 {
            out.push(format!(
                "Waiting for {n} file(s) in the sync folder to download. In iCloud Drive, choose “Keep Downloaded” for the Quire Sync folder."
            ));
        }
        if ix.a_line_needs_a_newer_key {
            out.push("Some changes use the vault's new key, which this device doesn't have yet.".to_string());
        }
        if !ix.lanes_held.is_empty() {
            let who: Vec<&str> = ix.lanes_held.iter().map(|d| d.0.get(..8).unwrap_or(&d.0)).collect();
            out.push(format!(
                "Changes from device(s) {} use the vault's old key after that device took the new one; they wait until it syncs again (if a removed device wrote them, they're never taken).",
                who.join(", ")
            ));
        }
        (!out.is_empty()).then(|| out.join(" "))
    }

    pub fn fingerprint(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for sub in ["devices", "snapshots"] {
            if let Ok(devs) = fs::read_dir(self.logs.join(sub)) {
                let mut files: Vec<(PathBuf, u64, Option<SystemTime>)> = devs
                    .flatten()
                    .filter_map(|d| fs::read_dir(d.path()).ok())
                    .flat_map(Iterator::flatten)
                    .filter_map(|f| f.metadata().ok().map(|m| (f.path(), m.len(), m.modified().ok())))
                    .collect();
                files.sort();
                for f in files {
                    f.hash(&mut h);
                }
            }
        }
        if let Ok(keys) = fs::read_dir(self.dir.join("keys")) {
            let mut names: Vec<String> = keys.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            for n in &names {
                n.hash(&mut h);
            }
        }
        h.finish()
    }

    pub fn level(&self) -> u32 {
        self.level.load(Ordering::Relaxed)
    }

    pub fn set_level(&self, level: u32) {
        self.level.store(level, Ordering::Relaxed);
    }

    pub fn read_level(&self) -> Result<u32, TransportError> {
        let l = read_space(&self.dir)?.level();
        self.store_level(l)?;
        Ok(l)
    }

    fn store_level(&self, l: u32) -> Result<(), TransportError> {
        if l < self.floor.load(Ordering::Relaxed) {
            return Err(TransportError::Refused(LOWERED.into()));
        }
        self.level.store(l, Ordering::Relaxed);
        Ok(())
    }

    pub fn raise_level(&self, level: u32) -> Result<(), TransportError> {
        let root = self.dir.parent().ok_or_else(|| TransportError::Refused("no sync folder".into()))?;
        raise_min_reader(root, &self.space, level)?;
        self.level.store(level.max(self.level()), Ordering::Relaxed);
        Ok(())
    }

    fn snapshots_dir(&self) -> PathBuf {
        self.logs.join("snapshots")
    }

    fn snapshots(&self, ix: &mut Index) -> Vec<Manifest> {
        let Some(keys) = self.keyset() else { return Vec::new() };
        let Ok(rd) = fs::read_dir(self.snapshots_dir()) else { return Vec::new() };
        let rules = self.rules();
        let removed = self.removed.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut out = Vec::new();
        for e in rd.flatten() {
            let Some(name) = e.file_name().to_str().map(str::to_string) else { continue };
            let Some((g, maker)) = crate::compact::parse_name(&name) else { continue };
            let Ok(bytes) = fs::read(e.path().join("manifest.json")) else { continue };
            let Ok(m) = serde_json::from_slice::<Manifest>(&bytes) else { continue };
            if m.generation != g || m.maker != maker || !m.verify(&keys, &self.space, &self.lane_name) {
                continue;
            }
            if !Self::takes(&rules, &removed, &keys, &m, &bytes) {
                continue;
            }
            if self.check_lines && !ix.snapshots_checked.contains(&name) && !self.cut_is_here(&m) {
                continue;
            }
            let every_part_is_whole = ix.snapshots_checked.contains(&name)
                || m.parts.iter().all(|p| {
                    crate::compact::parse_part(&p.name)
                        && fs::read(e.path().join(&p.name)).is_ok_and(|b| b.len() as u64 == p.size && sha256_hex(&b) == p.sha256)
                });
            if !every_part_is_whole {
                continue;
            }
            ix.snapshots_checked.insert(name);
            out.push(m);
        }
        out
    }

    fn takes(rules: &LaneRules, removed: &BTreeMap<DeviceId, LanePos>, keys: &KeySet, m: &Manifest, bytes: &[u8]) -> bool {
        let (name, sha) = (m.name(), sha256_hex(bytes));
        let pinned = rules.snapshots.iter().any(|(n, h)| *n == name && *h == sha);
        rules.takes_snapshot(keys.current(), m.epoch, &name, &sha) && (pinned || !removed.contains_key(&m.maker))
    }

    #[cfg(feature = "remote")]
    pub(crate) fn takes_snapshot(&self, keys: &KeySet, m: &Manifest, bytes: &[u8]) -> bool {
        let removed = self.removed.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Self::takes(&self.rules(), &removed, keys, m, bytes)
    }

    fn cut_is_here(&self, m: &Manifest) -> bool {
        m.cut.iter().all(|(d, c)| {
            if c.is_empty() {
                return true;
            }
            if c.n > 0 || c.seg == 0 || !is_device_name(&d.0) {
                return false;
            }
            let dir = self.logs.join("devices").join(&d.0);
            match last_segment(&dir).ok().flatten() {
                Some(l) if l > c.seg => true,
                Some(l) if l == c.seg => {
                    fs::read(segment_path(&dir, l)).is_ok_and(|b| b.split(|&x| x == b'\n').count().saturating_sub(1) as u64 >= c.line)
                }
                _ => false,
            }
        })
    }

    fn load_seen(&self) -> BTreeMap<String, Seen> {
        let Some(b) = self.seen_file.as_ref().and_then(|f| fs::read(f).ok()) else { return BTreeMap::new() };
        serde_json::from_slice(&b)
            .or_else(|_| {
                type SeenBefore0_13_1 = BTreeMap<String, i64>;
                serde_json::from_slice::<SeenBefore0_13_1>(&b)
                    .map(|first_seen| first_seen.into_iter().map(|(k, at)| (k, Seen::first(at))).collect())
            })
            .unwrap_or_default()
    }

    fn mark_seen(&self, m: &Manifest) -> Seen {
        let mut seen = self.load_seen();
        let now = unix_now();
        let e = seen.entry(m.name()).or_insert_with(|| Seen { at: now.max(m.made), ticks: 0, last: now });
        let changed = if now - e.last >= TICK_SECS {
            e.ticks = e.ticks.saturating_add(1);
            e.last = now;
            true
        } else {
            e.ticks == 0 && e.last == now
        };
        let out = *e;
        if changed && let Some(f) = &self.seen_file {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "not kept, the snapshot counts as seen later, so old logs go later, never sooner"
            )]
            let _ = write_atomic(f, &serde_json::to_vec(&seen).unwrap_or_default(), Options::EXISTING_FOLDER.lazy());
        }
        out
    }

    const fn settled(&self, s: &Seen, now: i64) -> bool {
        now - s.at >= self.settle && (self.settle == 0 || s.ticks >= SETTLE_TICKS)
    }

    fn scan(&self, ix: &mut Index) -> Result<(), TransportError> {
        self.check_folder()?;
        if let Ok(f) = read_space(&self.dir) {
            self.store_level(f.level())?;
        }
        let snapshots = self.snapshots(ix);
        let winner = crate::compact::winner(&snapshots).cloned();
        if winner.as_ref().map(Manifest::name) != ix.snapshot.as_ref().map(Manifest::name) {
            ix.forget_what_was_read();
            if let Some(m) = winner {
                let dir = self.snapshots_dir().join(m.name());
                let keys = self.keyset();
                for p in &m.parts {
                    self.read_part(ix, &dir.join(&p.name), keys.as_ref());
                }
                for (a, b) in &m.links {
                    ix.links_across_dropped.entry(a.clone()).or_default().push(b.clone());
                }
                ix.starts_after_snapshot = m.starts.iter().map(|(f, r)| (f.clone(), r.clone())).collect();
                ix.snapshot = Some(m);
            }
        }
        if let Some(m) = &ix.snapshot {
            self.mark_seen(m);
        }
        ix.waiting_for_download = 0;
        ix.lanes_held.clear();
        let Ok(devs) = fs::read_dir(self.logs.join("devices")) else { return Ok(()) };
        let mut logs = Vec::new();
        for dev in devs.flatten() {
            let Some(name) = dev.file_name().to_str().map(str::to_string) else { continue };
            let own = name == self.device.0;
            let Ok(files) = fs::read_dir(dev.path()) else { continue };
            for f in files.flatten() {
                let fname = f.file_name().to_string_lossy().into_owned();
                if fname.ends_with(".icloud") {
                    ix.waiting_for_download += 1;
                } else if Path::new(&fname).extension().is_some_and(|e| e.eq_ignore_ascii_case("jsonl")) {
                    if own && (!is_segment_name(&fname) || self.grew_elsewhere(&fname, f.metadata().map_or(0, |m| m.len()))) {
                        ix.problem = Some(Self::shared_identity());
                    }
                    logs.push((DeviceId(name.clone()), own, f.path()));
                }
            }
        }
        logs.sort();
        let keys = self.keyset();
        let removed = self.removed.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let rules = self.rules();
        for (dev, own, path) in logs {
            if ix.lanes_held.contains(&dev) {
                continue;
            }
            self.read_log(ix, &dev, own, &path, keys.as_ref(), removed.get(&dev), &rules);
        }
        ix.scanned_once = true;
        Ok(())
    }

    fn shared_identity() -> String {
        "Another computer is syncing as this one (a copy of this vault's .quire folder?). Turn sync off and on again on one of them.".into()
    }

    fn read_part(&self, ix: &mut Index, path: &Path, keys: Option<&KeySet>) {
        let Ok(buf) = fs::read(path) else { return };
        let shared = Arc::new(path.to_path_buf());
        let mut start = 0;
        while let Some(nl) = buf[start..].iter().position(|&b| b == b'\n') {
            let line = &buf[start..start + nl];
            if let Ok(r) = serde_json::from_slice::<Revision>(line)
                && keys.is_none_or(|k| Content::open_set(k, &self.space, &r, true).is_ok())
            {
                Self::insert(ix, &r, LinePlace { path: Arc::clone(&shared), offset: start as u64, len: line.len() });
            }
            start += nl + 1;
        }
    }

    fn read_log(
        &self,
        ix: &mut Index,
        dev: &DeviceId,
        own: bool,
        path: &Path,
        keys: Option<&KeySet>,
        cutoff: Option<&LanePos>,
        rules: &LaneRules,
    ) {
        let Ok(mut f) = File::open(path) else { return };
        let len = f.metadata().map_or(0, |m| m.len());
        let (mut from, mut lines) = ix.read_to.get(path).copied().unwrap_or((0, 0));
        if len < from {
            (from, lines) = (0, 0);
        }
        if len == from || f.seek(SeekFrom::Start(from)).is_err() {
            return;
        }
        let mut buf = Vec::new();
        if f.take(len - from).read_to_end(&mut buf).is_err() {
            return;
        }
        let seg = segment_number(path);
        let own_noted_len = if own { self.own_len(path) } else { None };
        let cut = ix.snapshot.as_ref().and_then(|m| m.cut.get(dev)).copied();
        let shared = Arc::new(path.to_path_buf());
        let mut start = 0;
        while let Some(nl) = buf[start..].iter().position(|&b| b == b'\n') {
            let line = &buf[start..start + nl];
            let parsed = serde_json::from_slice::<Revision>(line).ok();
            let n = parsed.as_ref().map_or(0, |r| r.seq);
            let pos_line = lines + 1;
            let covered = cut.is_some_and(|c| c.covers(seg, pos_line, n));
            let after_removal = cutoff.is_some_and(|c| !c.covers(seg, pos_line, n));
            let past_what_we_wrote = own_noted_len.is_some_and(|l| from + start as u64 >= l);
            if let Some(r) = parsed.filter(|_| !covered && !after_removal && !past_what_we_wrote) {
                if !own && !rules.allows(dev, seg, pos_line, n, &r.sealed) {
                    ix.lanes_held.insert(dev.clone());
                    break;
                }
                let check = if own || !self.check_lines {
                    Ok(())
                } else {
                    keys.map_or(Ok(()), |k| Content::open_set(k, &self.space, &r, true).map(|_| ()))
                };
                if let Err(crate::crypto::CryptoError::UnknownEpoch(_)) = check {
                    ix.a_line_needs_a_newer_key = true;
                    break;
                }
                if check.is_ok() && r.device == *dev {
                    let place = LinePlace { path: Arc::clone(&shared), offset: from + start as u64, len: line.len() };
                    if own && ix.scanned_once && !ix.mine.contains(&r.rev) && !ix.revs.contains_key(&r.rev) {
                        ix.problem = Some(Self::shared_identity());
                    }
                    Self::insert(ix, &r, place);
                }
            }
            let end = ix.lane_end.entry(dev.clone()).or_default();
            if n > 0 {
                end.n = end.n.max(n);
            } else if (seg, pos_line) > (end.seg, end.line) {
                (end.seg, end.line) = (seg, pos_line);
            }
            lines += 1;
            start += nl + 1;
        }
        ix.read_to.insert(path.to_path_buf(), (from + start as u64, lines));
    }

    fn insert(ix: &mut Index, r: &Revision, place: LinePlace) {
        if ix.revs.contains_key(&r.rev) {
            return;
        }
        if let Some(p) = ix.parents_of_missing.remove(&r.rev)
            && let Some(c) = ix.children.get_mut(&p)
        {
            c.retain(|x| *x != r.rev);
        }
        match r.parents.first() {
            Some(p) => {
                let c = ix.children.entry(p.clone()).or_default();
                if !c.contains(&r.rev) {
                    c.push(r.rev.clone());
                }
            }
            None => ix.roots.entry(r.file.clone()).or_default().push(r.rev.clone()),
        }
        let named_ancestors: Vec<&RevId> = r.parents.first().into_iter().chain(r.chain.iter()).take(crate::protocol::CHAIN + 1).collect();
        for w in named_ancestors.windows(2) {
            let (x, px) = (w[0], w[1]);
            if !ix.revs.contains_key(x) && !ix.parents_of_missing.contains_key(x) {
                ix.parents_of_missing.insert(x.clone(), px.clone());
                let c = ix.children.entry(px.clone()).or_default();
                if !c.contains(x) {
                    c.push(x.clone());
                }
            }
        }
        if let Some(top) = named_ancestors.last().filter(|t| !ix.revs.contains_key(*t)) {
            let top = (*top).clone();
            ix.oldest_named_but_missing.entry(r.file.clone()).or_default().insert(top);
        }
        if let Some(d) = ix.oldest_named_but_missing.get_mut(&r.file) {
            d.remove(&r.rev);
        }
        ix.revs.insert(r.rev.clone(), KnownRevision { file: r.file.clone(), parents: r.parents.clone(), device: r.device.clone(), place });
    }

    fn files(ix: &Index) -> Vec<FileId> {
        let mut files: Vec<FileId> =
            ix.roots.keys().chain(ix.starts_after_snapshot.keys()).chain(ix.oldest_named_but_missing.keys()).cloned().collect();
        files.sort();
        files.dedup();
        files
    }

    fn head(ix: &Index, file: &FileId) -> Option<RevId> {
        let mut cur = match ix.starts_after_snapshot.get(file).filter(|s| ix.revs.contains_key(*s)) {
            Some(s) => s,
            None => match ix.roots.get(file).and_then(|r| r.iter().min()) {
                Some(r) => r,
                None => ix.oldest_named_but_missing.get(file)?.iter().find(|d| !ix.revs.contains_key(*d))?,
            },
        };
        for _ in 0..=ix.revs.len() + ix.parents_of_missing.len() {
            match ix.children.get(cur).and_then(|c| c.iter().min()) {
                Some(next) => cur = next,
                None => break,
            }
        }
        ix.revs.contains_key(cur).then(|| cur.clone())
    }

    fn read_rev(ix: &Index, rev: &RevId) -> Result<Revision, TransportError> {
        let m = ix.revs.get(rev).ok_or_else(|| TransportError::Refused("a revision went missing from the sync folder".into()))?;
        let mut f = File::open(&*m.place.path).map_err(|e| io_err("can't read the sync folder", &e))?;
        f.seek(SeekFrom::Start(m.place.offset)).map_err(|e| io_err("can't read the sync folder", &e))?;
        let mut buf = vec![0; m.place.len];
        f.read_exact(&mut buf).map_err(|e| io_err("can't read the sync folder", &e))?;
        serde_json::from_slice(&buf)
            .map_err(|e| TransportError::Refused(format!("a log file in the sync folder changed unexpectedly ({e})")))
    }

    const fn next_seq(ix: &mut Index) -> u64 {
        ix.seq += 1;
        ix.seq
    }

    fn save_seq(&self, ix: &Index) {
        #[cfg(test)]
        WRITES.with(|w| w.set(Writes { counter_saves: w.get().counter_saves + 1, ..w.get() }));
        if let Some(f) = &self.seq_file {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "not kept, it starts lower after a restart, and the pull before every push raises it past the engine's cursor"
            )]
            let _ = write_atomic(f, ix.seq.to_string().as_bytes(), Options::EXISTING_FOLDER.lazy());
        }
    }

    fn builds_on(ix: &Index, r: &RevId) -> Vec<RevId> {
        let mut out: Vec<RevId> = match ix.revs.get(r) {
            Some(m) => m.parents.clone(),
            None => ix.parents_of_missing.get(r).cloned().into_iter().collect(),
        };
        out.extend(ix.links_across_dropped.get(r).into_iter().flatten().cloned());
        out
    }

    fn ancestry(ix: &Index, rev: &RevId) -> HashSet<RevId> {
        let mut seen = HashSet::new();
        let mut todo = vec![rev.clone()];
        while let Some(r) = todo.pop() {
            if seen.insert(r.clone()) {
                todo.extend(Self::builds_on(ix, &r).into_iter().filter(|p| !seen.contains(p)));
            }
        }
        seen
    }

    fn current_segment(&self) -> Result<PathBuf, TransportError> {
        let dir = self.own_dir();
        fs::create_dir_all(&dir).map_err(|e| io_err("can't write to the sync folder", &e))?;
        segment_to_append_to(&dir).map_err(|e| io_err("can't read the sync folder", &e))
    }

    fn append_many(&self, ix: &mut Index, items: &[(&Revision, u64)]) -> (usize, Option<TransportError>) {
        let werr = |e: std::io::Error| io_err("can't write to the sync folder", &e);
        let mut done = 0;
        while done < items.len() {
            let res = (|| -> Result<usize, TransportError> {
                let path = self.current_segment()?;
                let mut f = OpenOptions::new().create(true).read(true).append(true).open(&path).map_err(werr)?;
                let before = f.metadata().map_err(werr)?.len();
                let mut buf = Vec::new();
                if before > 0 {
                    let mut last = [0u8];
                    f.seek(SeekFrom::Start(before - 1)).map_err(werr)?;
                    f.read_exact(&mut last).map_err(werr)?;
                    if last[0] != b'\n' {
                        buf.push(b'\n');
                    }
                }
                let mut locs = Vec::new();
                let mut i = done;
                while i < items.len() && (i == done || before + (buf.len() as u64) < SEGMENT_LIMIT) {
                    let (r, n) = items[i];
                    let json = serde_json::to_vec(&Revision { seq: n, ..r.clone() }).map_err(|e| TransportError::Refused(e.to_string()))?;
                    locs.push((before + buf.len() as u64, json.len()));
                    buf.extend_from_slice(&json);
                    buf.push(b'\n');
                    i += 1;
                }
                self.note_own(&path, before + buf.len() as u64).map_err(werr)?;
                f.write_all(&buf).map_err(werr)?;
                f.sync_data().map_err(werr)?;
                #[cfg(test)]
                WRITES.with(|w| w.set(Writes { log_flushes: w.get().log_flushes + 1, ..w.get() }));
                let path = Arc::new(path);
                for ((r, _), (offset, len)) in items[done..i].iter().zip(locs) {
                    ix.mine.insert(r.rev.clone());
                    Self::insert(ix, r, LinePlace { path: Arc::clone(&path), offset, len });
                }
                Ok(i)
            })();
            match res {
                Ok(i) => done = i,
                Err(e) => return (done, Some(e)),
            }
        }
        (done, None)
    }

    fn append(&self, ix: &mut Index, r: &Revision, n: u64) -> Result<(), TransportError> {
        match self.append_many(ix, &[(r, n)]) {
            (_, Some(e)) => Err(e),
            (_, None) => Ok(()),
        }
    }

    fn note_own(&self, path: &Path, len: u64) -> std::io::Result<()> {
        let (Some(f), Some(name)) = (&self.own_file, path.file_name().and_then(|n| n.to_str())) else { return Ok(()) };
        let mut own: BTreeMap<String, u64> = fs::read(f).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        own.insert(name.to_string(), len);
        write_atomic(f, &serde_json::to_vec(&own).unwrap_or_default(), Options::EXISTING_FOLDER)
    }

    fn own_len(&self, path: &Path) -> Option<u64> {
        if !self.check_lines {
            return None;
        }
        let name = path.file_name()?.to_str()?;
        let own: BTreeMap<String, u64> = fs::read(self.own_file.as_ref()?).ok().and_then(|b| serde_json::from_slice(&b).ok())?;
        own.get(name).copied()
    }

    fn grew_elsewhere(&self, name: &str, len: u64) -> bool {
        self.own_len(&self.own_dir().join(name)).is_some_and(|l| len > l)
    }

    pub fn push_numbered(&self, rev: &Revision, n: u64) -> Result<PushOutcome, TransportError> {
        let mut ix = self.lock();
        self.check_folder()?;
        if let Some(p) = &ix.problem {
            return Err(TransportError::Refused(p.clone()));
        }
        match (Self::head(&ix, &rev.file), rev.parents.first()) {
            (None, None) => {}
            (Some(h), Some(p)) if h == *p => {}
            (Some(h), _) => {
                let mut head = Self::read_rev(&ix, &h)?;
                head.seq = ix.delivered.get(&rev.file).map_or(0, |(_, s)| *s);
                return Ok(PushOutcome::Conflict { head });
            }
            (None, Some(_)) => return Err(TransportError::Refused(crate::transport::LOST_PARENT.into())),
        }
        self.append(&mut ix, rev, n)?;
        let seq = Self::next_seq(&mut ix);
        self.save_seq(&ix);
        ix.delivered.insert(rev.file.clone(), (rev.rev.clone(), seq));
        Ok(PushOutcome::Accepted { seq })
    }

    pub fn push_batch_numbered(&self, revs: &[Revision], first: u64) -> BatchReply {
        let fail = |e: TransportError| BatchReply { outcomes: Vec::new(), error: Some(e) };
        let mut ix = self.lock();
        if let Err(e) = self.check_folder() {
            return fail(e);
        }
        if let Some(p) = &ix.problem {
            return fail(TransportError::Refused(p.clone()));
        }
        let mut heads: HashMap<FileId, RevId> = HashMap::new();
        let mut outcomes = Vec::with_capacity(revs.len());
        let mut take: Vec<(&Revision, u64)> = Vec::new();
        let mut at: Vec<usize> = Vec::new();
        for (i, r) in revs.iter().enumerate() {
            let head = heads.get(&r.file).cloned().or_else(|| Self::head(&ix, &r.file));
            match (head, r.parents.first()) {
                (None, None) => {}
                (Some(h), Some(p)) if h == *p => {}
                (Some(_), _) => {
                    outcomes.push(BatchOutcome::Conflict);
                    continue;
                }
                (None, Some(_)) => {
                    outcomes.push(BatchOutcome::LostParent);
                    continue;
                }
            }
            heads.insert(r.file.clone(), r.rev.clone());
            let n = if first == NOT_NUMBERED { NOT_NUMBERED } else { first + take.len() as u64 };
            take.push((r, n));
            at.push(i);
            outcomes.push(BatchOutcome::Accepted { seq: 0 });
        }
        let (written, error) = self.append_many(&mut ix, &take);
        for (k, (r, _)) in take.iter().enumerate().take(written) {
            let seq = Self::next_seq(&mut ix);
            ix.delivered.insert(r.file.clone(), (r.rev.clone(), seq));
            outcomes[at[k]] = BatchOutcome::Accepted { seq };
        }
        if written > 0 {
            self.save_seq(&ix);
        }
        if error.is_some() {
            outcomes.truncate(at.get(written).copied().unwrap_or(outcomes.len()));
        }
        BatchReply { outcomes, error }
    }

    pub fn lane_ends(&self) -> Result<BTreeMap<DeviceId, LanePos>, TransportError> {
        let mut ix = self.lock();
        self.scan(&mut ix)?;
        let mut out: BTreeMap<DeviceId, LanePos> = ix.lane_end.iter().map(|(d, p)| (d.clone(), *p)).collect();
        if let Some(m) = &ix.snapshot {
            for (d, c) in &m.cut {
                let e = out.entry(d.clone()).or_default();
                if e.is_empty() || (c.n > 0 && e.n < c.n) {
                    *e = LanePos { seg: e.seg.max(c.seg), line: if e.seg > c.seg { e.line } else { e.line.max(c.line) }, n: e.n.max(c.n) };
                }
            }
        }
        Ok(out)
    }

    pub fn own_end(&self) -> Result<LanePos, TransportError> {
        Ok(self.lane_ends()?.get(&self.device).copied().unwrap_or_default())
    }

    pub fn snapshots_taken(&self) -> Vec<(String, String)> {
        let mut ix = self.lock();
        let ms = self.snapshots(&mut ix);
        drop(ix);
        ms.iter()
            .filter_map(|m| {
                let bytes = fs::read(self.snapshots_dir().join(m.name()).join("manifest.json")).ok()?;
                Some((m.name(), sha256_hex(&bytes)))
            })
            .collect()
    }

    pub fn writers(&self) -> Vec<DeviceId> {
        let mut out: Vec<DeviceId> = fs::read_dir(self.logs.join("devices")).map_or_default(|rd| {
            rd.flatten().filter_map(|e| e.file_name().to_str().filter(|n| is_device_name(n)).map(|n| DeviceId(n.to_string()))).collect()
        });
        out.sort();
        out
    }

    pub fn generation(&self) -> Option<(Manifest, i64)> {
        self.generation_settled().map(|(m, s, _)| (m, s))
    }

    pub fn generation_settled(&self) -> Option<(Manifest, i64, bool)> {
        let mut ix = self.lock();
        let read = self.scan(&mut ix).is_ok();
        let m = ix.snapshot.clone()?;
        let now = unix_now();
        let seen = self.load_seen().get(&m.name()).copied().unwrap_or_else(|| Seen::first(now));
        Some((m, seen.at, read && self.settled(&seen, now)))
    }

    fn lanes_whole(&self, ix: &Index) -> bool {
        if ix.waiting_for_download > 0 {
            return false;
        }
        ix.lane_end.iter().all(|(d, end)| {
            if end.seg == 0 {
                return true;
            }
            let base = ix.snapshot.as_ref().and_then(|m| m.cut.get(d)).map_or(1, |c| c.seg.max(1));
            let dir = self.logs.join("devices").join(&d.0);
            (base..end.seg).all(|s| {
                let p = segment_path(&dir, s);
                let len = fs::metadata(&p).map_or(None, |m| Some(m.len()));
                len.is_some_and(|l| ix.read_to.get(&p).is_some_and(|(r, _)| *r == l))
            })
        })
    }

    pub fn compact(&self, policy: Policy, cut: Option<BTreeMap<DeviceId, LanePos>>, force: bool) -> Result<Compacted, TransportError> {
        let keys = self.keyset().ok_or_else(|| TransportError::Refused("compaction needs the vault's keys".into()))?;
        let mut ix = self.lock();
        self.scan(&mut ix)?;
        if self.level() < LEVEL_HARDENED {
            return Ok(Compacted::NotUpgraded);
        }
        if ix.a_line_needs_a_newer_key {
            return Ok(Compacted::Busy("some changes use a key this device doesn't have yet".into()));
        }
        if !self.lanes_whole(&ix) {
            return Ok(Compacted::Busy("some sync files haven't arrived yet".into()));
        }
        let now = unix_now();
        let generation = match &ix.snapshot {
            Some(m) => {
                let seen = self.load_seen().get(&m.name()).copied().unwrap_or_else(|| Seen::first(now));
                if !self.settled(&seen, now) {
                    return Ok(Compacted::Settling { until: (seen.at + self.settle).max(now) });
                }
                m.generation + 1
            }
            None => 1,
        };
        if fs::read_dir(self.snapshots_dir()).is_ok_and(|rd| {
            rd.flatten().any(|e| e.file_name().to_str().and_then(crate::compact::parse_name).is_some_and(|(g, _)| g >= generation))
        }) {
            return Ok(Compacted::Busy("another device is compacting".into()));
        }
        let mut nodes = HashMap::new();
        let ids: Vec<RevId> = ix.revs.keys().cloned().collect();
        for id in ids {
            let r = Self::read_rev(&ix, &id)?;
            let opened = Content::open_set(&keys, &self.space, &r, true);
            let bytes = ix.revs.get(&id).map_or(0, |m| m.place.len as u64);
            nodes.insert(
                id,
                Node { at: opened.as_ref().map_or(0, |c| c.at), bytes, opaque: opened.is_err(), file: r.file, parents: r.parents },
            );
        }
        let files = Self::files(&ix);
        let heads: BTreeMap<FileId, RevId> = files.iter().filter_map(|f| Some((f.clone(), Self::head(&ix, f)?))).collect();
        let a_note_has_no_current_revision = ix.revs.values().any(|m| !heads.contains_key(&m.file));
        if a_note_has_no_current_revision {
            return Ok(Compacted::Busy("some sync files haven't arrived yet".into()));
        }
        let links: HashMap<RevId, Vec<RevId>> = ix.links_across_dropped.clone();
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
        let plan = crate::compact::plan(&nodes, &heads, &links, policy, now_ms);
        if plan.stats.dropped == 0 || (!force && !crate::compact::worth_it(&plan.stats)) {
            return Ok(Compacted::NotWorthIt(plan.stats));
        }
        let mut cut = cut.unwrap_or_else(|| ix.lane_end.iter().map(|(d, p)| (d.clone(), *p)).collect());
        if let Some(m) = &ix.snapshot {
            for (d, c) in &m.cut {
                cut.entry(d.clone()).or_insert(*c);
            }
        }
        let name = crate::compact::name(generation, &self.device);
        let dir = self.snapshots_dir().join(&name);
        let tmp = self.snapshots_dir().join(format!(".{name}.tmp"));
        let werr = |e: std::io::Error| io_err("can't write to the sync folder", &e);
        #[expect(clippy::let_underscore_must_use, reason = "a crash's leftover; a stray file in it isn't in the manifest")]
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).map_err(werr)?;
        let mut kept: Vec<(&RevId, &KnownRevision)> = ix.revs.iter().filter(|(id, _)| plan.keep.contains(*id)).collect();
        kept.sort_by(|a, b| (&*a.1.place.path, a.1.place.offset).cmp(&(&*b.1.place.path, b.1.place.offset)));
        let mut parts = Vec::new();
        let mut buf: Vec<u8> = Vec::new();
        let mut lines = 0;
        let flush = |buf: &mut Vec<u8>, lines: &mut u64, parts: &mut Vec<Part>| -> Result<(), TransportError> {
            if buf.is_empty() {
                return Ok(());
            }
            let pname = crate::compact::part_name(parts.len() + 1);
            write_atomic(&tmp.join(&pname), buf, Options::EXISTING_FOLDER).map_err(werr)?;
            parts.push(Part { name: pname, size: buf.len() as u64, sha256: sha256_hex(buf), lines: *lines });
            buf.clear();
            *lines = 0;
            Ok(())
        };
        for (id, _) in kept {
            let line = serde_json::to_vec(&Revision { seq: 0, ..Self::read_rev(&ix, id)? }).unwrap_or_default();
            buf.extend_from_slice(&line);
            buf.push(b'\n');
            lines += 1;
            if buf.len() >= crate::compact::PART_BYTES {
                flush(&mut buf, &mut lines, &mut parts)?;
            }
        }
        flush(&mut buf, &mut lines, &mut parts)?;
        let mut m = Manifest {
            format: crate::compact::FORMAT,
            space: self.space.clone(),
            lane: self.lane_name.clone(),
            generation,
            maker: self.device.clone(),
            made: now,
            epoch: 0,
            cut,
            parts,
            starts: plan.starts,
            links: plan.links,
            stats: plan.stats,
            mac: String::new(),
        };
        m.seal(&keys);
        write_atomic(&tmp.join("manifest.json"), &serde_json::to_vec_pretty(&m).unwrap_or_default(), Options::EXISTING_FOLDER)
            .map_err(werr)?;
        #[expect(clippy::disallowed_methods, reason = "a finished snapshot folder takes its name in one step (a folder, not a file)")]
        fs::rename(&tmp, &dir).map_err(werr)?;
        drop(ix);
        self.mark_seen(&m);
        Ok(Compacted::Done(Box::new(m)))
    }

    pub fn tidy(&self) -> usize {
        let mut swept = sweep_leftovers(&self.dir, LEFTOVER_AGE) + sweep_leftovers(&self.dir.join("keys"), LEFTOVER_AGE);
        if let Ok(rd) = fs::read_dir(self.dir.join("devices")) {
            swept += rd.flatten().map(|e| sweep_leftovers(&e.path(), LEFTOVER_AGE)).sum::<usize>();
        }
        let Some((m, _, settled)) = self.generation_settled() else { return swept };
        if !settled {
            return swept;
        }
        let removed = self.removed.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut gone = 0;
        for (d, c) in &m.cut {
            if (*d != self.device && !removed.contains_key(d)) || c.seg == 0 {
                continue;
            }
            let Ok(rd) = fs::read_dir(self.logs.join("devices").join(&d.0)) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                let s = segment_number(&p);
                if s > 0 && s < c.seg && fs::remove_file(&p).is_ok() {
                    gone += 1;
                }
            }
        }
        if let Ok(rd) = fs::read_dir(self.snapshots_dir()) {
            for e in rd.flatten() {
                let Some(n) = e.file_name().to_str().map(str::to_string) else { continue };
                let older = crate::compact::parse_name(&n).is_some_and(|(g, _)| g < m.generation || (g == m.generation && n != m.name()));
                if older && fs::remove_dir_all(e.path()).is_ok() {
                    gone += 1;
                }
            }
        }
        gone + swept
    }

    pub fn key_records(&self) -> Vec<EpochRecord> {
        let Ok(rd) = fs::read_dir(self.dir.join("keys")) else { return Vec::new() };
        let mut out: Vec<EpochRecord> = rd
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| fs::read(e.path()).ok())
            .filter_map(|b| serde_json::from_slice::<EpochRecord>(&b).ok())
            .filter(|r| r.space == self.space)
            .collect();
        out.sort_by(|a, b| (a.epoch, &a.maker).cmp(&(b.epoch, &b.maker)));
        out
    }

    pub fn put_key_record(&self, r: &EpochRecord) -> Result<(), TransportError> {
        let dir = self.dir.join("keys");
        let werr = |e: std::io::Error| io_err("can't write to the sync folder", &e);
        fs::create_dir_all(&dir).map_err(werr)?;
        let path = dir.join(format!("{:06}-{}.json", r.epoch, r.maker));
        write_atomic(&path, &serde_json::to_vec_pretty(r).unwrap_or_default(), Options::EXISTING_FOLDER).map_err(werr)
    }

    pub fn device_records(&self) -> Vec<DeviceRecord> {
        let Ok(rd) = fs::read_dir(self.dir.join("devices")) else { return Vec::new() };
        rd.flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_string();
                let r: DeviceRecord = serde_json::from_slice(&fs::read(e.path().join("device.json")).ok()?).ok()?;
                (r.device.0 == name).then_some(r)
            })
            .collect()
    }

    pub fn put_device_record(&self, r: &DeviceRecord) -> Result<(), TransportError> {
        let dir = self.dir.join("devices").join(&self.device.0);
        let werr = |e: std::io::Error| io_err("can't write to the sync folder", &e);
        fs::create_dir_all(&dir).map_err(werr)?;
        write_atomic(&dir.join("device.json"), &serde_json::to_vec_pretty(r).unwrap_or_default(), Options::EXISTING_FOLDER).map_err(werr)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Compacted {
    Done(Box<Manifest>),
    NotWorthIt(Stats),
    Settling { until: i64 },
    NotUpgraded,
    Busy(String),
}

impl Transport for FolderTransport {
    fn pull(&self, after: u64) -> Result<Vec<Revision>, TransportError> {
        let mut ix = self.lock();
        self.scan(&mut ix)?;
        ix.seq = ix.seq.max(after);
        let before = ix.seq;
        for f in Self::files(&ix) {
            let Some(h) = Self::head(&ix, &f) else { continue };
            if ix.delivered.get(&f).is_none_or(|(d, _)| *d != h) {
                let seq = Self::next_seq(&mut ix);
                ix.delivered.insert(f, (h, seq));
            }
        }
        if ix.seq != before {
            self.save_seq(&ix);
        }
        let mut due: Vec<(u64, RevId)> = ix.delivered.values().filter(|(_, s)| *s > after).map(|(r, s)| (*s, r.clone())).collect();
        due.sort();
        due.into_iter()
            .filter(|(_, rev)| ix.revs.contains_key(rev))
            .map(|(seq, rev)| {
                let mut r = Self::read_rev(&ix, &rev)?;
                r.seq = seq;
                Ok(r)
            })
            .collect()
    }

    fn push(&self, rev: &Revision) -> Result<PushOutcome, TransportError> {
        self.push_numbered(rev, NOT_NUMBERED)
    }

    fn push_batch(&self, revs: &[Revision]) -> BatchReply {
        self.push_batch_numbered(revs, NOT_NUMBERED)
    }

    fn history(&self, file: &FileId) -> Result<Vec<Revision>, TransportError> {
        let mut ix = self.lock();
        self.scan(&mut ix)?;
        let mine: Vec<RevId> = ix.revs.iter().filter(|(_, m)| m.file == *file).map(|(r, _)| r.clone()).collect();
        mine.iter().map(|r| Self::read_rev(&ix, r).map(|r| Revision { seq: 0, ..r })).collect()
    }

    fn fork_base(&self, file: &FileId, ours: &RevId, theirs: &Revision) -> Option<Revision> {
        match self.fork(file, ours, theirs) {
            Fork::Base(b) => Some(b),
            _ => None,
        }
    }

    fn fork(&self, _file: &FileId, ours: &RevId, theirs: &Revision) -> Fork {
        let ix = self.lock();
        let theirs_has = Self::ancestry(&ix, &theirs.rev);
        if theirs_has.contains(ours) {
            return Fork::Builds;
        }
        let (mut written_here, mut base, mut runs_into_missing) = (false, None, false);
        let mut todo = VecDeque::from([ours.clone()]);
        let mut seen = HashSet::new();
        while let Some(r) = todo.pop_front() {
            if !seen.insert(r.clone()) {
                continue;
            }
            if theirs_has.contains(&r) {
                base = base.or(Some(r));
                continue;
            }
            match ix.revs.get(&r) {
                Some(m) => {
                    written_here |= m.device == self.device;
                    todo.extend(Self::builds_on(&ix, &r));
                }
                None if ix.parents_of_missing.contains_key(&r) => todo.extend(Self::builds_on(&ix, &r)),
                None => runs_into_missing |= r != *ours,
            }
        }
        if !written_here {
            return Fork::Builds;
        }
        match base.and_then(|b| Self::read_rev(&ix, &b).ok()) {
            Some(b) => Fork::Base(b),
            None if runs_into_missing || ix.snapshot.is_some() => Fork::Unknown,
            None => Fork::Builds,
        }
    }

    fn sealing(&self) -> Sealing {
        if self.level() >= LEVEL_HARDENED { Sealing::Epoch } else { Sealing::Plain }
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Writes {
    log_flushes: usize,
    counter_saves: usize,
}

#[cfg(test)]
thread_local! {
    static WRITES: std::cell::Cell<Writes> = const { std::cell::Cell::new(Writes { log_flushes: 0, counter_saves: 0 }) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{KdfParams, VaultKey};

    fn writes_since_last_asked() -> Writes {
        WRITES.with(std::cell::Cell::take)
    }

    #[test]
    fn a_batch_writes_each_segment_once_and_the_counter_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = sync_root(dir.path());
        let space = SpaceId::random().unwrap();
        let key = WrappedKey::wrap(&VaultKey::generate().unwrap(), "pw", KdfParams::TEST).unwrap();
        create_space(&root, &space, &key).unwrap();
        let state = dir.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let d = DeviceId::random().unwrap();
        let t = FolderTransport::new(&root, &space, d.clone(), Some(&state));
        let small: Vec<Revision> = (0..300).map(|_| rev(&FileId::random().unwrap(), &[], &d)).collect();
        writes_since_last_asked();
        let reply = t.push_batch(&small);
        assert!(reply.error.is_none() && reply.outcomes.iter().all(|o| matches!(o, BatchOutcome::Accepted { .. })));
        assert_eq!(writes_since_last_asked(), Writes { log_flushes: 1, counter_saves: 1 }, "300 small revisions fit one segment");
        let big: Vec<Revision> = (0..300).map(|_| Revision { sealed: vec![7; 5000], ..rev(&FileId::random().unwrap(), &[], &d) }).collect();
        t.push_batch(&big);
        let segments = fs::read_dir(t.own_dir()).unwrap().flatten().filter(|e| is_segment_name(&e.file_name().to_string_lossy())).count();
        let Writes { log_flushes, counter_saves } = writes_since_last_asked();
        assert!(segments >= 3 && log_flushes <= segments, "{log_flushes} flushes for {segments} segments");
        assert_eq!(counter_saves, 1);
        let other = FolderTransport::new(&root, &space, DeviceId::random().unwrap(), None);
        let got = other.pull(0).unwrap();
        assert_eq!(got.len(), 600, "another device reads every line");
        let f = FileId::random().unwrap();
        let a = rev(&f, &[], &d);
        let b = rev(&f, &[&a.rev], &d);
        let stale = rev(&small[0].file, &[&RevId::random().unwrap()], &d);
        let lost = rev(&FileId::random().unwrap(), &[&RevId::random().unwrap()], &d);
        let built_on_a_in_the_same_batch = b;
        let reply = t.push_batch(&[a, stale, lost, built_on_a_in_the_same_batch]);
        assert!(matches!(reply.outcomes[0], BatchOutcome::Accepted { .. }));
        assert_eq!(reply.outcomes[1], BatchOutcome::Conflict);
        assert_eq!(reply.outcomes[2], BatchOutcome::LostParent);
        assert!(matches!(reply.outcomes[3], BatchOutcome::Accepted { .. }));
    }

    #[test]
    fn a_pull_writes_the_counter_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = sync_root(dir.path());
        let space = SpaceId::random().unwrap();
        let key = WrappedKey::wrap(&VaultKey::generate().unwrap(), "pw", KdfParams::TEST).unwrap();
        create_space(&root, &space, &key).unwrap();
        let d = DeviceId::random().unwrap();
        let t = FolderTransport::new(&root, &space, d.clone(), None);
        let revs: Vec<Revision> = (0..50).map(|_| rev(&FileId::random().unwrap(), &[], &d)).collect();
        t.push_batch(&revs);
        let state = dir.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let reader = FolderTransport::new(&root, &space, DeviceId::random().unwrap(), Some(&state));
        writes_since_last_asked();
        assert_eq!(reader.pull(0).unwrap().len(), 50);
        assert_eq!(writes_since_last_asked().counter_saves, 1, "one counter write for 50 revisions handed out");
    }

    fn rev(file: &FileId, parents: &[&RevId], device: &DeviceId) -> Revision {
        Revision {
            file: file.clone(),
            rev: RevId::random().unwrap(),
            parents: parents.iter().map(|p| (*p).clone()).collect(),
            seq: 0,
            device: device.clone(),
            sealed: vec![1, 2, 3],
            chain: vec![],
        }
    }

    fn readable_by_0_8(dir: &Path) -> bool {
        let v: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("space.json")).unwrap()).unwrap();
        v["format"].as_u64().unwrap() <= 1
    }

    #[test]
    fn a_lane_is_invisible_to_the_main_logs_and_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = sync_root(dir.path());
        let space = SpaceId::random().unwrap();
        let key = WrappedKey::wrap(&VaultKey::generate().unwrap(), "pw", KdfParams::TEST).unwrap();
        create_space(&root, &space, &key).unwrap();
        let d = DeviceId::random().unwrap();
        assert!(!lane_exists(&root, &space, SHARED_LANE));
        let lane = FolderTransport::lane(&root, &space, d.clone(), None, SHARED_LANE);
        let main = FolderTransport::new(&root, &space, d.clone(), None);
        let f = FileId::random().unwrap();
        let r = rev(&f, &[], &d);
        assert!(matches!(lane.push(&r).unwrap(), PushOutcome::Accepted { .. }));
        assert!(lane_exists(&root, &space, SHARED_LANE));
        assert!(root.join(&space.0).join("shared/devices").join(&d.0).join("000001.jsonl").is_file());
        let other = FolderTransport::new(&root, &space, DeviceId::random().unwrap(), None);
        assert_eq!(other.pull(0).unwrap(), [], "the main logs, all that 0.8 reads, don't have it");
        assert_eq!(main.pull(0).unwrap(), []);
        let main_rev = rev(&FileId::random().unwrap(), &[], &d);
        main.push(&main_rev).unwrap();
        let other_lane = FolderTransport::lane(&root, &space, DeviceId::random().unwrap(), None, SHARED_LANE);
        assert_eq!(other_lane.pull(0).unwrap().iter().map(|r| r.rev.clone()).collect::<Vec<_>>(), [r.rev]);
        assert_eq!(other.pull(0).unwrap().iter().map(|r| r.rev.clone()).collect::<Vec<_>>(), [main_rev.rev]);
    }

    #[test]
    fn format_fields_let_old_and_new_readers_choose() {
        let dir = tempfile::tempdir().unwrap();
        let root = sync_root(dir.path());
        let space = SpaceId::random().unwrap();
        let key = WrappedKey::wrap(&VaultKey::generate().unwrap(), "pw", KdfParams::TEST).unwrap();
        create_space(&root, &space, &key).unwrap();
        let sdir = root.join(&space.0);
        assert!(readable_by_0_8(&sdir), "0.9 keeps writing format 1");
        assert_eq!(min_reader(&root, &space).unwrap(), 1);
        let mut v: serde_json::Value = serde_json::from_slice(&fs::read(sdir.join("space.json")).unwrap()).unwrap();
        v["future"] = serde_json::json!({"x": 1});
        fs::write(sdir.join("space.json"), serde_json::to_vec(&v).unwrap()).unwrap();
        raise_min_reader(&root, &space, 2).unwrap();
        assert!(!readable_by_0_8(&sdir), "0.8 stops at a min-2 space");
        assert_eq!(min_reader(&root, &space).unwrap(), 2);
        let v: serde_json::Value = serde_json::from_slice(&fs::read(sdir.join("space.json")).unwrap()).unwrap();
        assert_eq!(
            (v["format"].clone(), v["min_reader"].clone(), v["future"]["x"].clone()),
            (2.into(), 2.into(), 1.into()),
            "a newer Quire's fields survive"
        );
        assert!(wrapped_key(&root, &space).is_ok());
        raise_min_reader(&root, &space, 1).unwrap();
        assert_eq!(min_reader(&root, &space).unwrap(), 2, "never lowered");
        let mut v = v;
        v["format"] = 3.into();
        fs::write(sdir.join("space.json"), serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(wrapped_key(&root, &space).is_ok(), "format 3 / min_reader 2: readable by 0.9");
        v["min_reader"] = (READER_FORMAT + 1).into();
        fs::write(sdir.join("space.json"), serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(wrapped_key(&root, &space).unwrap_err().to_string().contains("newer Quire"));
    }

    #[test]
    fn spaces_are_listed_and_their_keys_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = sync_root(dir.path());
        assert!(root.ends_with(FOLDER_NAME));
        assert_eq!(sync_root(&root), root);
        assert_eq!(list_spaces(&root).unwrap(), []);
        let space = SpaceId::random().unwrap();
        let key = VaultKey::generate().unwrap();
        let wrapped = WrappedKey::wrap(&key, "correct horse", KdfParams::TEST).unwrap();
        create_space(&root, &space, &wrapped).unwrap();
        let listed = list_spaces(&root).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].space, space);
        assert_eq!(wrapped_key(&root, &space).unwrap(), wrapped);
    }

    #[test]
    fn torn_lines_wait_and_ties_resolve_the_same_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let space = SpaceId::random().unwrap();
        let key = WrappedKey::wrap(&VaultKey::generate().unwrap(), "pass phrase", KdfParams::TEST).unwrap();
        create_space(dir.path(), &space, &key).unwrap();
        let (da, db) = (DeviceId::random().unwrap(), DeviceId::random().unwrap());
        let a = FolderTransport::new(dir.path(), &space, da.clone(), None);
        let b = FolderTransport::new(dir.path(), &space, db.clone(), None);
        let file = FileId::random().unwrap();
        let root = rev(&file, &[], &da);
        assert!(matches!(a.push(&root).unwrap(), PushOutcome::Accepted { .. }));
        assert_eq!(b.pull(0).unwrap().len(), 1);
        let ra = rev(&file, &[&root.rev], &da);
        let rb = rev(&file, &[&root.rev], &db);
        a.push(&ra).unwrap();
        b.push(&rb).unwrap();
        let winner = ra.rev.clone().min(rb.rev.clone());
        let ha = a.pull(0).unwrap().into_iter().find(|r| r.file == file).unwrap();
        let hb = b.pull(0).unwrap().into_iter().find(|r| r.file == file).unwrap();
        assert_eq!((&ha.rev, &hb.rev), (&winner, &winner));
        let (loser, loser_rev) = if winner == ra.rev { (&b, &rb.rev) } else { (&a, &ra.rev) };
        let winner_t = if winner == ra.rev { &a } else { &b };
        assert_eq!(loser.fork_base(&file, loser_rev, &ha).map(|r| r.rev), Some(root.rev), "it merges again, from the root");
        assert_eq!(winner_t.fork_base(&file, &winner, &ha), None, "only the loser merges again");

        let seg = dir.path().join(&space.0).join("devices").join(&da.0).join("000001.jsonl");
        let late = rev(&file, &[&winner], &da);
        let line = serde_json::to_vec(&late).unwrap();
        OpenOptions::new().append(true).open(&seg).unwrap().write_all(&line[..10]).unwrap();
        assert!(!b.pull(0).unwrap().iter().any(|r| r.rev == late.rev), "half a line, still downloading, isn't read");
        let mut rest = line[10..].to_vec();
        rest.push(b'\n');
        OpenOptions::new().append(true).open(&seg).unwrap().write_all(&rest).unwrap();
        assert!(b.pull(0).unwrap().iter().any(|r| r.rev == late.rev));
    }

    #[test]
    fn a_second_computer_writing_as_this_device_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let space = SpaceId::random().unwrap();
        let key = WrappedKey::wrap(&VaultKey::generate().unwrap(), "pass phrase", KdfParams::TEST).unwrap();
        create_space(dir.path(), &space, &key).unwrap();
        let d = DeviceId::random().unwrap();
        let one = FolderTransport::new(dir.path(), &space, d.clone(), None);
        let two = FolderTransport::new(dir.path(), &space, d.clone(), None);
        one.pull(0).unwrap();
        two.pull(0).unwrap();
        two.push(&rev(&FileId::random().unwrap(), &[], &d)).unwrap();
        one.pull(0).unwrap();
        assert!(one.problem().is_some_and(|n| n.contains("Another computer")));
        assert!(matches!(one.push(&rev(&FileId::random().unwrap(), &[], &d)), Err(TransportError::Refused(_))));
    }

    #[test]
    fn a_snapshot_settles_after_a_week_and_enough_passes_not_a_clock_jump() {
        let dir = tempfile::tempdir().unwrap();
        let t = FolderTransport::new(dir.path(), &SpaceId::random().unwrap(), DeviceId::random().unwrap(), None);
        let week = crate::compact::SETTLE;
        let seen = Seen { at: 1_000, ticks: 3, last: 1_000 };
        assert!(!t.settled(&seen, 1_000 + week * 10), "a clock set far forward isn't enough");
        assert!(!t.settled(&Seen { ticks: SETTLE_TICKS, ..seen }, 1_000 + week - 1));
        assert!(t.settled(&Seen { ticks: SETTLE_TICKS, ..seen }, 1_000 + week));
    }

    #[test]
    fn a_missing_folder_is_offline_not_empty() {
        let dir = tempfile::tempdir().unwrap();
        let t = FolderTransport::new(&dir.path().join("unplugged"), &SpaceId::random().unwrap(), DeviceId::random().unwrap(), None);
        assert!(matches!(t.pull(0), Err(TransportError::Offline(_))));
    }
}
