use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use quire_sync::engine::is_attachment;
use quire_sync::{Bases, DeleteMark, FileId, Print, Skipped, SyncState, Tracked};
use serde::{Deserialize, Serialize};

use super::sync_dir;

const FORMAT: u32 = 1;
const SHA256_HEX_DIGITS: usize = 64;
const PACK_LIMIT: u64 = if cfg!(test) { 4 * 1024 } else { 16 * 1024 * 1024 };
const SMALLEST_JOURNAL_TO_FOLD: u64 = if cfg!(test) { 2 * 1024 } else { 256 * 1024 };

fn cant_read(path: &Path, e: &std::io::Error) -> String {
    format!("Couldn't read what sync did last ({}): {e}", path.display())
}

fn started_afresh(aside: &Path) -> String {
    format!(
        "Sync's record of what it last did on this device was damaged, so it started afresh (the old record is kept as “{}” until a folder is next locked). Nothing is deleted; a note that differs from the synced version is kept next to it as a copy, like “Plan (2).md”.",
        aside.display()
    )
}

fn went_back(aside: &Path) -> String {
    format!(
        "Part of sync's record of what it last did on this device was damaged (kept as “{}”), so sync went on from the part before it. Nothing is deleted; a note that differs from the synced version is kept next to it as a copy, like “Plan (2).md”.",
        aside.display()
    )
}

const DAMAGED_BASE: &str = "Part of sync's record on this device (the last synced text of some notes) was damaged. Nothing is lost: where both this device and another changed such a note, both versions are kept, one as a copy like “Plan (conflict …).md”.";

const OLDER_RAN_ONCE: &str = "Sync found a newer record left by an older Quire (0.13 or earlier) on this device and went on from it.";

const OLDER_RUNS: &str = "An older Quire (0.13 or earlier) also syncs this vault on this device, so each of them starts sync afresh and keeps changed notes as copies. Update every Quire on this device (the app and `quire-cli`) together.";

#[cfg(test)]
#[derive(Clone, Copy)]
struct Fault {
    steps_before: Option<usize>,
    is_a_crash: bool,
    crashed: bool,
}

#[cfg(test)]
thread_local! {
    static FAULT: std::cell::Cell<Fault> = const { std::cell::Cell::new(Fault { steps_before: None, is_a_crash: false, crashed: false }) };
}

#[cfg(test)]
fn step() -> std::io::Result<()> {
    let fault = FAULT.get();
    if fault.crashed {
        return Err(std::io::Error::other("crashed"));
    }
    match fault.steps_before {
        Some(0) => {
            FAULT.set(Fault { steps_before: None, crashed: fault.is_a_crash, ..fault });
            Err(std::io::Error::other("injected fault"))
        }
        Some(n) => {
            FAULT.set(Fault { steps_before: Some(n - 1), ..fault });
            Ok(())
        }
        None => Ok(()),
    }
}

#[cfg(not(test))]
#[expect(clippy::unnecessary_wraps, reason = "tests inject failures here")]
#[inline]
const fn step() -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
fn crashed() -> bool {
    FAULT.get().crashed
}

#[cfg(not(test))]
const fn crashed() -> bool {
    false
}

#[cfg(test)]
pub(super) fn inject(steps_before: Option<usize>, is_a_crash: bool) {
    FAULT.set(Fault { steps_before, is_a_crash, crashed: false });
}

#[cfg(test)]
pub(super) fn fault_fired() -> bool {
    FAULT.get().steps_before.is_none()
}

#[cfg(test)]
#[derive(Default)]
struct SurvivesPowerCut {
    len: u64,
    folder_entry: bool,
}

#[cfg(test)]
#[derive(Default)]
struct Disk {
    files: BTreeMap<PathBuf, SurvivesPowerCut>,
}

#[cfg(test)]
thread_local! {
    static DISK: std::cell::RefCell<Disk> = std::cell::RefCell::default();
}

fn open_append(path: &Path) -> std::io::Result<File> {
    #[cfg(test)]
    {
        let len = std::fs::metadata(path).ok().map(|m| m.len());
        DISK.with(|d| {
            d.borrow_mut()
                .files
                .entry(path.to_path_buf())
                .or_insert_with(|| SurvivesPowerCut { len: len.unwrap_or(0), folder_entry: len.is_some() });
        });
    }
    OpenOptions::new().create(true).append(true).open(path)
}

#[cfg(test)]
pub(super) fn power_cut() {
    inject(None, false);
    for (path, SurvivesPowerCut { len, folder_entry }) in DISK.with(|d| std::mem::take(&mut d.borrow_mut().files)) {
        if !folder_entry {
            crate::dropped::leftover(std::fs::remove_file(&path));
        } else if std::fs::metadata(&path).is_ok_and(|m| m.len() > len) {
            OpenOptions::new().write(true).open(&path).and_then(|f| f.set_len(len)).unwrap();
        }
    }
}

#[cfg(test)]
fn flushed(path: &Path, len: Option<u64>, folder_entry: bool) {
    DISK.with(|d| {
        let mut d = d.borrow_mut();
        match len {
            Some(len) => {
                let file = d.files.entry(path.to_path_buf()).or_default();
                file.len = len;
                file.folder_entry |= folder_entry;
            }
            None => {
                d.files.remove(path);
            }
        }
    });
}

#[cfg(test)]
fn folder_flushed(dir: &Path) {
    DISK.with(|d| {
        for (path, file) in &mut d.borrow_mut().files {
            if path.parent() == Some(dir) {
                file.folder_entry = true;
            }
        }
    });
}

fn write_all(f: &mut File, bytes: &[u8]) -> std::io::Result<()> {
    if let Err(e) = step() {
        let torn_write = crashed();
        if torn_write {
            f.write_all(&bytes[..bytes.len() / 2])?;
        }
        return Err(e);
    }
    f.write_all(bytes)
}

fn sync_data(f: &File, path: &Path) -> std::io::Result<()> {
    step()?;
    f.sync_data()?;
    #[cfg(test)]
    flushed(path, Some(f.metadata()?.len()), false);
    #[cfg(not(test))]
    let _ = path;
    Ok(())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    step()?;
    quire_base::fs::write_atomic(path, bytes, quire_base::fs::Options::STATE)?;
    #[cfg(test)]
    flushed(path, Some(bytes.len() as u64), true);
    Ok(())
}

fn remove_file(path: &Path) -> std::io::Result<()> {
    step()?;
    #[cfg(test)]
    flushed(path, None, false);
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

fn remove_dir_all(path: &Path) -> std::io::Result<()> {
    step()?;
    match std::fs::remove_dir_all(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

fn set_len(path: &Path, len: u64) -> std::io::Result<()> {
    step()?;
    OpenOptions::new().write(true).open(path)?.set_len(len)
}

fn sync_folder(dir: &Path) -> std::io::Result<()> {
    step()?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    #[cfg(test)]
    folder_flushed(dir);
    Ok(())
}

#[expect(clippy::disallowed_methods, reason = "a damaged record is renamed aside whole, packs included, so nothing is copied")]
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    step()?;
    #[cfg(test)]
    flushed(from, None, false);
    std::fs::rename(from, to)
}

fn aside_name(path: &Path) -> PathBuf {
    let base = format!("{}.unreadable", path.display());
    (1..10_000)
        .map(|n| if n == 1 { PathBuf::from(&base) } else { PathBuf::from(format!("{base}-{n}")) })
        .find(|p| !p.exists())
        .unwrap_or_else(|| PathBuf::from(base))
}

fn sha256_hex(s: &str) -> String {
    quire_base::enc::sha256_hex(s.as_bytes())
}

fn frame(d: &str) -> String {
    format!("{{\"h\":\"{}\",\"d\":{d}}}\n", sha256_hex(d))
}

fn unframe(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("{\"h\":\"")?;
    let (h, rest) = rest.split_at_checked(SHA256_HEX_DIGITS)?;
    let d = rest.strip_prefix("\",\"d\":")?.strip_suffix('}')?;
    (sha256_hex(d) == h).then_some(d)
}

enum Checkpoint {
    Good(Box<Body>),
    Damaged,
    Newer,
}

fn checkpoint_bytes(body: &Body) -> Result<Vec<u8>, String> {
    let d = serde_json::to_string(body).map_err(|e| e.to_string())?;
    Ok(format!("{{\"format\":{FORMAT},\"h\":\"{}\",\"d\":{d}}}\n", sha256_hex(&d)).into_bytes())
}

fn parse_checkpoint(bytes: &[u8]) -> Checkpoint {
    let Ok(text) = std::str::from_utf8(bytes) else { return Checkpoint::Damaged };
    let Some(rest) = text.strip_prefix("{\"format\":") else { return Checkpoint::Damaged };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let Ok(format) = digits.parse::<u32>() else { return Checkpoint::Damaged };
    if format > FORMAT {
        return Checkpoint::Newer;
    }
    let Some(line) = rest[digits.len()..].strip_prefix(',').and_then(|r| r.strip_suffix('\n')) else { return Checkpoint::Damaged };
    match unframe(&format!("{{{line}")).map(serde_json::from_str::<Body>) {
        Some(Ok(b)) => Checkpoint::Good(Box::new(b)),
        _ => Checkpoint::Damaged,
    }
}

type PackNumber = u32;
type RecordStart = u64;
type RecordLength = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Place(PackNumber, RecordStart, RecordLength);

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Body {
    state: SyncState,
    #[serde(default)]
    verified_at: i64,
    #[serde(default)]
    packs: BTreeMap<u32, u64>,
    #[serde(default)]
    places: BTreeMap<Print, Place>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    migrated_from: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    older_runs: u32,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's skip_serializing_if passes a reference")]
const fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Delta {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    files: BTreeMap<FileId, Option<Tracked>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    left: Option<BTreeMap<String, quire_sync::engine::LeftCopy>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skipped: Option<BTreeMap<FileId, Skipped>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deletes_sent: Option<Vec<DeleteMark>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verified_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    packs: Option<BTreeMap<u32, u64>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    places: BTreeMap<Print, Option<Place>>,
}

impl Delta {
    fn between(old: &Body, new: &Body) -> Self {
        fn entries<K: Ord + Clone, V: PartialEq + Clone>(old: &BTreeMap<K, V>, new: &BTreeMap<K, V>) -> BTreeMap<K, Option<V>> {
            let mut out: BTreeMap<K, Option<V>> =
                new.iter().filter(|(k, v)| old.get(*k) != Some(*v)).map(|(k, v)| (k.clone(), Some(v.clone()))).collect();
            out.extend(old.keys().filter(|k| !new.contains_key(*k)).map(|k| (k.clone(), None)));
            out
        }
        fn whole<T: PartialEq + Clone>(old: &T, new: &T) -> Option<T> {
            (old != new).then(|| new.clone())
        }
        let (o, n) = (&old.state, &new.state);
        Self {
            files: entries(&o.files, &n.files),
            cursor: whole(&o.cursor, &n.cursor),
            left: whole(&o.left, &n.left),
            skipped: whole(&o.skipped, &n.skipped),
            deletes_sent: whole(&o.deletes_sent, &n.deletes_sent),
            verified_at: whole(&old.verified_at, &new.verified_at),
            packs: whole(&old.packs, &new.packs),
            places: entries(&old.places, &new.places),
        }
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn apply(self, b: &mut Body) {
        fn entries<K: Ord, V>(map: &mut BTreeMap<K, V>, d: BTreeMap<K, Option<V>>) {
            for (k, v) in d {
                match v {
                    Some(v) => map.insert(k, v),
                    None => map.remove(&k),
                };
            }
        }
        entries(&mut b.state.files, self.files);
        entries(&mut b.places, self.places);
        if let Some(c) = self.cursor {
            b.state.cursor = c;
        }
        if let Some(l) = self.left {
            b.state.left = l;
        }
        if let Some(s) = self.skipped {
            b.state.skipped = s;
        }
        if let Some(d) = self.deletes_sent {
            b.state.deletes_sent = d;
        }
        if let Some(v) = self.verified_at {
            b.verified_at = v;
        }
        if let Some(p) = self.packs {
            b.packs = p;
        }
    }
}

fn note_bases(state: &SyncState) -> impl Iterator<Item = (&str, Print)> {
    let empty = Print::of("");
    state
        .files
        .values()
        .flat_map(|t| std::iter::once((t.path.as_str(), t.base)).chain(t.kept.iter().map(|k| (k.path.as_str(), k.base))))
        .chain(state.left.iter().filter_map(|(path, left)| left.base.map(|base| (path.as_str(), base))))
        .filter(move |(path, base)| !is_attachment(path) && *base != empty)
}

pub(super) fn live_prints(state: &SyncState) -> BTreeSet<Print> {
    note_bases(state).map(|(_, base)| base).collect()
}

const LENGTH_BYTES: usize = 4;
const CODEC_AT: usize = LENGTH_BYTES + 32;
const HEADER_BYTES: usize = CODEC_AT + 1;
const CODEC_PLAIN: u8 = 0;
const CODEC_DEFLATE: u8 = 1;

fn pack_name(n: u32) -> String {
    format!("bases-{n:06}.pack")
}

fn encode_record(p: Print, text: &str) -> Vec<u8> {
    let raw = text.as_bytes();
    let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    let packed = z.write_all(raw).and_then(|()| z.finish()).ok().filter(|z| z.len() < raw.len());
    let (codec, bytes) = match &packed {
        Some(z) => (CODEC_DEFLATE, z.as_slice()),
        None => (CODEC_PLAIN, raw),
    };
    let mut out = Vec::with_capacity(HEADER_BYTES + bytes.len());
    out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(&p.0);
    out.push(codec);
    out.extend_from_slice(bytes);
    out
}

fn decode_record(rec: &[u8], p: &Print) -> Option<String> {
    let len = usize::try_from(u32::from_le_bytes(rec.get(..LENGTH_BYTES)?.try_into().ok()?)).ok()?;
    if rec.get(LENGTH_BYTES..CODEC_AT)? != p.0 || rec.len() != HEADER_BYTES + len {
        return None;
    }
    let bytes = &rec[HEADER_BYTES..];
    let text = match rec[CODEC_AT] {
        CODEC_PLAIN => String::from_utf8(bytes.to_vec()).ok()?,
        CODEC_DEFLATE => {
            let mut out = String::new();
            flate2::read::DeflateDecoder::new(bytes).read_to_string(&mut out).ok()?;
            out
        }
        _ => return None,
    };
    (Print::of(&text) == *p).then_some(text)
}

#[derive(Debug)]
struct Packs {
    dir: PathBuf,
    places: BTreeMap<Print, Place>,
    lens: BTreeMap<u32, u64>,
    active: u32,
    unflushed: BTreeSet<u32>,
    folder_entry_unflushed: bool,
    damaged: bool,
    damage_told: bool,
    open: Option<(u32, File)>,
}

impl Packs {
    fn path(&self, n: u32) -> PathBuf {
        self.dir.join(pack_name(n))
    }

    fn read(&mut self, p: &Print) -> Result<Option<String>, String> {
        if *p == Print::of("") {
            return Ok(Some(String::new()));
        }
        let Some(Place(n, at, len)) = self.places.get(p).copied() else { return Ok(None) };
        let path = self.path(n);
        let mut f = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.forget_damaged(p);
                return Ok(None);
            }
            Err(e) => return Err(cant_read(&path, &e)),
        };
        let mut rec = vec![0u8; len as usize];
        f.seek(SeekFrom::Start(at)).map_err(|e| cant_read(&path, &e))?;
        match f.read_exact(&mut rec) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                self.forget_damaged(p);
                return Ok(None);
            }
            Err(e) => return Err(cant_read(&path, &e)),
        }
        let text = decode_record(&rec, p);
        if text.is_none() {
            self.forget_damaged(p);
        }
        Ok(text)
    }

    fn unused_number(&self) -> u32 {
        self.lens.keys().next_back().map_or(1, |n| n + 1)
    }

    fn forget_damaged(&mut self, p: &Print) {
        self.damaged = true;
        self.places.remove(p);
    }

    fn append(&mut self, p: Print, text: &str) -> Result<(), String> {
        let rec = encode_record(p, text);
        let at = self.lens.get(&self.active).copied().unwrap_or(0);
        if at > 0 && at + rec.len() as u64 > PACK_LIMIT {
            self.active = self.unused_number().max(self.active + 1);
            return self.append(p, text);
        }
        let path = self.path(self.active);
        let fresh = at == 0;
        if self.open.as_ref().is_none_or(|(n, _)| *n != self.active) {
            self.open = None;
            let opened = std::fs::create_dir_all(&self.dir).and_then(|()| open_append(&path));
            match opened {
                Ok(f) => self.open = Some((self.active, f)),
                Err(e) => return Err(format!("Couldn't save a note's synced text in {}: {e}", path.display())),
            }
        }
        let res = match self.open.as_mut() {
            Some((_, f)) => match f.metadata() {
                Ok(m) if m.len() != at => Err(std::io::Error::other("pack length changed")),
                Ok(_) => write_all(f, &rec),
                Err(e) => Err(e),
            },
            None => Err(std::io::Error::other("the pack isn't open")),
        };
        if let Err(e) = res {
            self.open = None;
            if std::fs::metadata(&path).is_ok_and(|m| m.len() != at) {
                self.lens.entry(self.active).or_insert(0);
                self.active = self.unused_number();
            }
            return Err(format!("Couldn't save a note's synced text in {}: {e}", path.display()));
        }
        self.folder_entry_unflushed |= fresh;
        self.lens.insert(self.active, at + rec.len() as u64);
        self.unflushed.insert(self.active);
        self.places.insert(p, Place(self.active, at, u32::try_from(rec.len()).unwrap_or(u32::MAX)));
        Ok(())
    }

    fn flush(&mut self) -> Result<(), String> {
        for n in self.unflushed.clone() {
            let path = self.path(n);
            let f = OpenOptions::new().append(true).open(&path).map_err(|e| e.to_string());
            if let Err(e) = f.and_then(|f| sync_data(&f, &path).map_err(|e| e.to_string())) {
                return Err(format!("Couldn't save sync's record in {}: {e}", path.display()));
            }
            self.unflushed.remove(&n);
        }
        if self.folder_entry_unflushed {
            sync_folder(&self.dir).map_err(|e| e.to_string())?;
            self.folder_entry_unflushed = false;
        }
        Ok(())
    }

    fn compact(&mut self, n: u32) -> Result<(), String> {
        if n == self.active {
            self.active = self.unused_number();
        }
        let moving: Vec<Print> = self.places.iter().filter(|(_, pl)| pl.0 == n).map(|(p, _)| *p).collect();
        for p in moving {
            match self.read(&p)? {
                Some(text) => self.append(p, &text)?,
                None => {
                    self.places.remove(&p);
                }
            }
        }
        self.lens.remove(&n);
        Ok(())
    }

    fn live_bytes(&self) -> BTreeMap<u32, u64> {
        let mut out = BTreeMap::new();
        for Place(n, _, len) in self.places.values() {
            *out.entry(*n).or_insert(0) += u64::from(*len);
        }
        out
    }
}

#[derive(Debug, Clone)]
pub(super) struct PackBases(Arc<Mutex<Packs>>);

impl PackBases {
    fn lock(&self) -> std::sync::MutexGuard<'_, Packs> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn new(dir: &Path, body: &Body) -> Self {
        let lens = body.packs.clone();
        let active = lens.iter().next_back().map_or(1, |(n, len)| if *len >= PACK_LIMIT { n + 1 } else { *n });
        Self(Arc::new(Mutex::new(Packs {
            dir: dir.to_path_buf(),
            places: body.places.clone(),
            lens,
            active,
            unflushed: BTreeSet::new(),
            folder_entry_unflushed: false,
            damaged: false,
            damage_told: false,
            open: None,
        })))
    }

    pub(super) fn take_notice(&self) -> Option<String> {
        let mut p = self.lock();
        (p.damaged && !p.damage_told).then(|| {
            p.damage_told = true;
            DAMAGED_BASE.to_string()
        })
    }
}

impl Bases for PackBases {
    fn get(&self, p: &Print) -> Result<Option<String>, String> {
        self.lock().read(p)
    }

    fn put(&mut self, p: Print, text: &str) -> Result<(), String> {
        let mut packs = self.lock();
        if p == Print::of("") || packs.places.contains_key(&p) {
            return Ok(());
        }
        packs.append(p, text)
    }
}

#[derive(Debug)]
pub(super) struct Journal {
    dir: PathBuf,
    generation: u32,
    committed: Body,
    log_len: u64,
    checkpoint_len: u64,
    last_append_failed: bool,
    packs_to_delete: BTreeSet<u32>,
    bases: PackBases,
}

#[derive(Debug)]
pub(super) struct Opened {
    pub(super) journal: Journal,
    pub(super) state: SyncState,
    pub(super) bases: PackBases,
    pub(super) notices: Vec<String>,
}

pub(super) fn state_dir(root: &Path, name: &str) -> PathBuf {
    sync_dir(root).join(format!("{}.d", name.trim_end_matches(".json")))
}

fn checkpoint_name(n: u32) -> String {
    format!("checkpoint-{n:06}.json")
}

fn journal_name(n: u32) -> String {
    format!("journal-{n:06}.jsonl")
}

fn numbered(name: &str, prefix: &str, suffix: &str) -> Option<u32> {
    let n = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
    (n.len() == 6 && n.bytes().all(|b| b.is_ascii_digit())).then(|| n.parse().ok()).flatten()
}

#[derive(Debug, Default)]
struct Found {
    body: Body,
    generation: u32,
    log_len: u64,
    checkpoint_len: u64,
    notices: Vec<String>,
    write_a_new_checkpoint: bool,
    stale: Vec<PathBuf>,
    cut: Vec<(PathBuf, u64)>,
    aside: Vec<PathBuf>,
    all_damaged: bool,
    any_checkpoint: bool,
}

fn read_dir(dir: &Path) -> Result<Option<Found>, String> {
    for _ in 0..10 {
        match read_dir_once(dir) {
            Err(e) if e == VANISHED => {}
            r => return r,
        }
    }
    read_dir_once(dir)
}

const RECORDS: [&str; 3] = ["state", "state-partial", "state-shared"];
const ENCRYPTED_NOTE_EXTENSION: &str = "qenc";

const VANISHED: &str = "a file of the record went away while it was read";

fn read_dir_once(dir: &Path) -> Result<Option<Found>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(cant_read(dir, &e)),
    };
    let (mut checkpoints, mut journals, mut packs, mut others) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for e in entries {
        let e = e.map_err(|e| cant_read(dir, &e))?;
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(n) = numbered(&name, "checkpoint-", ".json") {
            checkpoints.push(n);
        } else if let Some(n) = numbered(&name, "journal-", ".jsonl") {
            journals.push(n);
        } else if let Some(n) = numbered(&name, "bases-", ".pack") {
            packs.push(n);
        } else if quire_base::fs::is_leftover(&name) {
            others.push(e.path());
        }
    }
    checkpoints.sort_unstable();
    let mut found = Found { any_checkpoint: !checkpoints.is_empty(), stale: others, ..Found::default() };
    let Some(g) = read_newest_good_checkpoint(dir, &checkpoints, &mut found)? else {
        found.all_damaged = found.any_checkpoint;
        return Ok(Some(found));
    };
    found.generation = g;
    if let Some(aside) = found.aside.first() {
        found.notices.push(went_back(&aside_name(aside)));
    }
    replay_journal(dir, &mut found)?;
    for n in checkpoints.into_iter().filter(|n| *n != g) {
        let p = dir.join(checkpoint_name(n));
        if !found.aside.contains(&p) {
            found.stale.push(p);
        }
    }
    found.stale.extend(journals.into_iter().filter(|n| *n != g).map(|n| dir.join(journal_name(n))));
    for n in packs {
        let p = dir.join(pack_name(n));
        match found.body.packs.get(&n) {
            Some(len) => found.cut.push((p, *len)),
            None => found.stale.push(p),
        }
    }
    Ok(Some(found))
}

fn read_newest_good_checkpoint(dir: &Path, checkpoints: &[u32], found: &mut Found) -> Result<Option<u32>, String> {
    for &n in checkpoints.iter().rev() {
        let path = dir.join(checkpoint_name(n));
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(VANISHED.into()),
            Err(e) => return Err(cant_read(&path, &e)),
        };
        match parse_checkpoint(&bytes) {
            Checkpoint::Good(body) => {
                found.checkpoint_len = bytes.len() as u64;
                found.body = *body;
                return Ok(Some(n));
            }
            Checkpoint::Newer => {
                return Err("This vault's sync record was written by a newer Quire; update Quire on this device".into());
            }
            Checkpoint::Damaged => found.aside.push(path),
        }
    }
    Ok(None)
}

fn complete_line(raw: &[u8]) -> Option<&str> {
    std::str::from_utf8(raw.strip_suffix(b"\n")?).ok().and_then(unframe)
}

fn replay_journal(dir: &Path, found: &mut Found) -> Result<(), String> {
    let path = dir.join(journal_name(found.generation));
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !dir.join(checkpoint_name(found.generation)).exists() {
                return Err(VANISHED.into());
            }
            Vec::new()
        }
        Err(e) => return Err(cant_read(&path, &e)),
    };
    let lines: Vec<&[u8]> = bytes.split_inclusive(|b| *b == b'\n').collect();
    for (i, raw) in lines.iter().enumerate() {
        if let Some(delta) = complete_line(raw).and_then(|d| serde_json::from_str::<Delta>(d).ok()) {
            delta.apply(&mut found.body);
            found.log_len += raw.len() as u64;
            continue;
        }
        let damaged_in_the_middle = lines[i + 1..].iter().any(|later| complete_line(later).is_some());
        if damaged_in_the_middle {
            found.notices.push(went_back(&aside_name(&path)));
            found.aside.push(path);
            found.write_a_new_checkpoint = true;
        } else {
            found.cut.push((path, found.log_len));
        }
        break;
    }
    Ok(())
}

fn read_state_013(path: &Path, bytes: &[u8], bases: &mut dyn Bases) -> Result<(SyncState, Option<String>), String> {
    if let Ok(old) = serde_json::from_slice::<quire_sync::bases::State13>(bytes) {
        return Ok((old.into_state(bases)?, None));
    }
    let aside = crate::atomic::keep_unreadable(path).ok_or_else(|| format!("Couldn't keep a copy of the damaged {}", path.display()))?;
    Ok((SyncState::default(), Some(started_afresh(&aside))))
}

impl Journal {
    pub(super) fn open(root: &Path, name: &str) -> Result<Opened, String> {
        let legacy = sync_dir(root).join(name);
        let dir = state_dir(root, name);
        match std::fs::read(&legacy) {
            Ok(bytes) => Self::migrate(&dir, &legacy, &bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::open_dir(dir),
            Err(e) => Err(cant_read(&legacy, &e)),
        }
    }

    fn open_dir(dir: PathBuf) -> Result<Opened, String> {
        let Some(mut found) = read_dir(&dir)? else { return Ok(Self::fresh(&dir, Vec::new())) };
        if found.all_damaged {
            let aside = aside_name(&dir);
            rename(&dir, &aside).map_err(|e| format!("Couldn't keep the damaged {} aside: {e}", dir.display()))?;
            return Ok(Self::fresh(&dir, vec![started_afresh(&aside)]));
        }
        if !found.any_checkpoint {
            remove_dir_all(&dir).map_err(|e| e.to_string())?;
            return Ok(Self::fresh(&dir, Vec::new()));
        }
        for p in &found.aside {
            if p.exists() {
                rename(p, &aside_name(p)).map_err(|e| e.to_string())?;
            }
        }
        for (p, len) in &found.cut {
            if std::fs::metadata(p).is_ok_and(|m| m.len() > *len) {
                set_len(p, *len).map_err(|e| e.to_string())?;
            }
        }
        for p in &found.stale {
            remove_file(p).map_err(|e| e.to_string())?;
        }
        let notices = std::mem::take(&mut found.notices);
        let bases = PackBases::new(&dir, &found.body);
        let state = found.body.state.clone();
        let mut journal = Self {
            dir,
            generation: found.generation,
            committed: found.body,
            log_len: found.log_len,
            checkpoint_len: found.checkpoint_len,
            last_append_failed: false,
            packs_to_delete: BTreeSet::new(),
            bases: bases.clone(),
        };
        if found.write_a_new_checkpoint {
            let body = journal.committed.clone();
            journal.checkpoint(body)?;
        }
        Ok(Opened { journal, state, bases, notices })
    }

    fn fresh(dir: &Path, notices: Vec<String>) -> Opened {
        let body = Body::default();
        let bases = PackBases::new(dir, &body);
        let journal = Self {
            dir: dir.to_path_buf(),
            generation: 0,
            committed: body,
            log_len: 0,
            checkpoint_len: 0,
            last_append_failed: false,
            packs_to_delete: BTreeSet::new(),
            bases: bases.clone(),
        };
        Opened { journal, state: SyncState::default(), bases, notices }
    }

    fn migrate(dir: &Path, legacy: &Path, bytes: &[u8]) -> Result<Opened, String> {
        let hash = quire_base::enc::sha256_hex(bytes);
        let mut older_runs = 0;
        if let Some(found) = read_dir(dir)? {
            if found.body.migrated_from.as_deref() == Some(hash.as_str()) && !found.all_damaged && found.any_checkpoint {
                remove_file(legacy).map_err(|e| e.to_string())?;
                sync_folder(&sync_dir_of(legacy)).map_err(|e| e.to_string())?;
                return Self::open_dir(dir.to_path_buf());
            }
            if found.any_checkpoint {
                older_runs = found.body.older_runs + 1;
            }
            remove_dir_all(dir).map_err(|e| format!("Couldn't clear {}: {e}", dir.display()))?;
        }
        let mut opened = Self::fresh(dir, Vec::new());
        let (state, notice) = read_state_013(legacy, bytes, &mut opened.bases)?;
        opened.notices.extend(notice);
        match older_runs {
            0 => {}
            1 => opened.notices.push(OLDER_RAN_ONCE.into()),
            _ => opened.notices.push(OLDER_RUNS.into()),
        }
        let mut body = Body { state: state.clone(), migrated_from: Some(hash), older_runs, ..Body::default() };
        {
            let mut packs = opened.bases.lock();
            packs.flush()?;
            body.packs.clone_from(&packs.lens);
            body.places.clone_from(&packs.places);
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        opened.journal.checkpoint(body)?;
        remove_file(legacy).map_err(|e| format!("Couldn't remove {}: {e}", legacy.display()))?;
        sync_folder(&sync_dir_of(legacy)).map_err(|e| e.to_string())?;
        opened.state = state;
        Ok(opened)
    }

    pub(super) const fn verified_at(&self) -> i64 {
        self.committed.verified_at
    }

    pub(super) fn commit(&mut self, state: &SyncState, verified_at: i64, locked: &dyn Fn(&str) -> bool) -> Result<bool, String> {
        self.retry_removals();
        let live = live_prints(state);
        let purging = self.locked_prints_dropped(&live, locked) || self.moved_into_a_locked_folder(state, &live);
        let mut packs = self.bases.lock();
        packs.places.retain(|p, _| live.contains(p));
        if !purging
            && packs.unflushed.is_empty()
            && verified_at == self.committed.verified_at
            && packs.places == self.committed.places
            && *state == self.committed.state
        {
            return Ok(false);
        }
        let live_bytes = packs.live_bytes();
        let packs_to_rewrite: BTreeSet<u32> = packs
            .lens
            .iter()
            .filter(|(n, len)| {
                let live = live_bytes.get(*n).copied().unwrap_or(0);
                if purging { live < **len } else { **n != packs.active && live * 2 < **len }
            })
            .map(|(n, _)| *n)
            .collect();
        let mut rewritten = Vec::new();
        for n in packs_to_rewrite {
            if packs.lens.contains_key(&n) {
                packs.compact(n)?;
                rewritten.push(n);
            }
        }
        packs.flush()?;
        let body = Body {
            state: state.clone(),
            verified_at,
            packs: packs.lens.iter().filter(|(_, l)| **l > 0).map(|(n, l)| (*n, *l)).collect(),
            places: packs.places.clone(),
            migrated_from: self.committed.migrated_from.clone(),
            older_runs: self.committed.older_runs,
        };
        drop(packs);
        let delta = Delta::between(&self.committed, &body);
        if delta.is_empty() && rewritten.is_empty() {
            return Ok(false);
        }
        if purging || self.generation == 0 || self.last_append_failed || self.journal_is_worth_folding() {
            self.checkpoint(body)?;
        } else {
            self.append(&delta)?;
            self.committed = body;
            if self.journal_is_worth_folding() {
                let body = self.committed.clone();
                self.checkpoint(body)?;
            }
        }
        self.packs_to_delete.extend(rewritten);
        self.retry_removals();
        if purging {
            self.purge_aside();
        }
        Ok(true)
    }

    fn journal_is_worth_folding(&self) -> bool {
        self.log_len > SMALLEST_JOURNAL_TO_FOLD.max(self.checkpoint_len / 4)
    }

    fn locked_prints_dropped(&self, live: &BTreeSet<Print>, locked: &dyn Fn(&str) -> bool) -> bool {
        note_bases(&self.committed.state).any(|(path, base)| !live.contains(&base) && locked(path))
    }

    fn moved_into_a_locked_folder(&self, state: &SyncState, live: &BTreeSet<Print>) -> bool {
        let empty = Print::of("");
        let old = &self.committed.state;
        let tracks_a_new_encrypted_file = state.files.values().any(|t| {
            !t.deleted
                && Path::new(&t.path).extension().is_some_and(|e| e.eq_ignore_ascii_case(ENCRYPTED_NOTE_EXTENSION))
                && !old.files.values().any(|o| !o.deleted && o.path == t.path)
        });
        tracks_a_new_encrypted_file && old.files.values().any(|t| t.base != empty && !is_attachment(&t.path) && !live.contains(&t.base))
    }

    fn retry_removals(&mut self) {
        let named = &self.committed.packs;
        let dir = &self.dir;
        self.packs_to_delete.retain(|n| !named.contains_key(n) && remove_file(&dir.join(pack_name(*n))).is_err());
    }

    fn purge_aside(&self) {
        let Some(parent) = self.dir.parent() else { return };
        for e in std::fs::read_dir(parent).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let kept_aside = |ending: &str| RECORDS.iter().any(|record| name.starts_with(&format!("{record}{ending}.unreadable")));
            if kept_aside(".json") && e.path().is_file() {
                #[expect(clippy::let_underscore_must_use, reason = "tried again at the next purge")]
                let _ = remove_file(&e.path());
                continue;
            }
            if !kept_aside(".d") || !e.path().is_dir() {
                continue;
            }
            for f in std::fs::read_dir(e.path()).into_iter().flatten().flatten() {
                if f.file_name().to_string_lossy().ends_with(".pack") {
                    #[expect(clippy::let_underscore_must_use, reason = "tried again at the next purge")]
                    let _ = remove_file(&f.path());
                }
            }
        }
    }

    fn append(&mut self, delta: &Delta) -> Result<(), String> {
        let line = frame(&serde_json::to_string(delta).map_err(|e| e.to_string())?);
        let path = self.dir.join(journal_name(self.generation));
        let fresh = self.log_len == 0;
        let res = (|| -> std::io::Result<()> {
            let mut f = open_append(&path)?;
            write_all(&mut f, line.as_bytes())?;
            sync_data(&f, &path)?;
            if fresh {
                sync_folder(&self.dir)?;
            }
            Ok(())
        })();
        if let Err(e) = res {
            self.last_append_failed = true;
            return Err(format!("Couldn't save what sync did in {}: {e}", path.display()));
        }
        self.log_len += line.len() as u64;
        Ok(())
    }

    fn checkpoint(&mut self, body: Body) -> Result<(), String> {
        let next = self.generation + 1;
        let bytes = checkpoint_bytes(&body)?;
        let path = self.dir.join(checkpoint_name(next));
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        write_atomic(&path, &bytes).map_err(|e| format!("Couldn't save what sync did in {}: {e}", path.display()))?;
        if self.generation == 0
            && let Some(parent) = self.dir.parent()
        {
            sync_folder(parent).map_err(|e| format!("Couldn't save what sync did in {}: {e}", parent.display()))?;
        }
        let old = self.generation;
        self.generation = next;
        self.committed = body;
        self.log_len = 0;
        self.checkpoint_len = bytes.len() as u64;
        self.last_append_failed = false;
        if old > 0 {
            for p in [self.dir.join(checkpoint_name(old)), self.dir.join(journal_name(old))] {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "an older checkpoint left behind is deleted when the record is next opened"
                )]
                let _ = remove_file(&p);
            }
        }
        Ok(())
    }
}

fn sync_dir_of(legacy: &Path) -> PathBuf {
    legacy.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

pub(super) fn peek(root: &Path, name: &str) -> SyncState {
    if let Ok(bytes) = std::fs::read(sync_dir(root).join(name)) {
        return serde_json::from_slice::<quire_sync::bases::State13>(&bytes)
            .ok()
            .and_then(|s| s.into_state(&mut quire_sync::MemoryBases::default()).ok())
            .unwrap_or_default();
    }
    read_dir(&state_dir(root, name)).ok().flatten().filter(|f| f.any_checkpoint && !f.all_damaged).map_or_default(|f| f.body.state)
}

#[cfg(feature = "bench-hooks")]
pub(super) fn write_013(root: &Path, name: &str) -> Result<usize, String> {
    let o = Journal::open(root, name)?;
    let old = quire_sync::bases::State13::from_state(&o.state, &o.bases).ok_or("a synced text is missing from the base packs")?;
    let bytes = serde_json::to_vec(&old).map_err(|e| e.to_string())?;
    let path = sync_dir(root).join(name);
    write_atomic(&path, &bytes).map_err(|e| format!("Couldn't write {}: {e}", path.display()))?;
    Ok(bytes.len())
}

pub(super) fn exists(root: &Path, name: &str) -> bool {
    sync_dir(root).join(name).exists() || state_dir(root, name).exists()
}

pub(super) fn remove(root: &Path, name: &str) -> Result<(), String> {
    let (file, dir) = (sync_dir(root).join(name), state_dir(root, name));
    gone(&file, std::fs::remove_file(&file))?;
    gone(&dir, std::fs::remove_dir_all(&dir))
}

pub(super) fn gone(path: &Path, removed: std::io::Result<()>) -> Result<(), String> {
    match removed {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Couldn't remove {}: {e}", path.display())),
        _ => Ok(()),
    }
}

pub(super) fn rename_record(root: &Path, from: &str, to: &str) -> Result<(), String> {
    let dir = sync_dir(root);
    if !exists(root, from) {
        return Ok(());
    }
    remove_file(&dir.join(to)).map_err(|e| e.to_string())?;
    remove_dir_all(&state_dir(root, to)).map_err(|e| e.to_string())?;
    if dir.join(from).exists() {
        rename(&dir.join(from), &dir.join(to)).map_err(|e| e.to_string())?;
    }
    if state_dir(root, from).exists() {
        rename(&state_dir(root, from), &state_dir(root, to)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn pack_texts(root: &Path, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(state_dir(root, name)).into_iter().flatten().flatten() {
        if !e.file_name().to_string_lossy().ends_with(".pack") {
            continue;
        }
        let all = std::fs::read(e.path()).unwrap_or_default();
        let mut at = 0;
        while at + HEADER_BYTES <= all.len() {
            let len = u32::from_le_bytes([all[at], all[at + 1], all[at + 2], all[at + 3]]) as usize;
            let Some(rec) = all.get(at..at + HEADER_BYTES + len) else { break };
            let mut p = [0u8; 32];
            p.copy_from_slice(&rec[LENGTH_BYTES..CODEC_AT]);
            out.extend(decode_record(rec, &Print(p)));
            at += HEADER_BYTES + len;
        }
    }
    out
}

#[cfg(test)]
#[path = "journal_tests.rs"]
mod tests;
