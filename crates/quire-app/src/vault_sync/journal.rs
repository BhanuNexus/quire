use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use quire_sync::engine::is_attachment;
use quire_sync::{Bases, DeleteMark, FileId, Print, Skipped, SyncState, Tracked};
use serde::{Deserialize, Serialize};

use super::sync_dir;

mod disk;
mod packs;

#[cfg(test)]
use disk::{fault_fired, inject, power_cut};
use disk::{open_append, remove_dir_all, remove_file, rename, set_len, sync_data, sync_folder, write_all, write_atomic};
pub(super) use packs::PackBases;
#[cfg(test)]
use packs::{PACK_LIMIT, encode_record};
use packs::{Place, pack_name};

const FORMAT: u32 = 1;
const SHA256_HEX_DIGITS: usize = 64;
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

const OLDER_RAN_ONCE: &str = "Sync found a newer record left by an older Quire (0.13 or earlier) on this device and went on from it.";

const OLDER_RUNS: &str = "An older Quire (0.13 or earlier) also syncs this vault on this device, so each of them starts sync afresh and keeps changed notes as copies. Update every Quire on this device (the app and `quire-cli`) together.";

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
        out.extend(packs::texts_in(&std::fs::read(e.path()).unwrap_or_default()));
    }
    out
}

#[cfg(test)]
#[path = "journal_tests.rs"]
mod tests;
