// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::{Arc, MutexGuard, PoisonError};

use crate::history_pack::{self, Pack, PackedVersion};
use crate::{NotePath, Result, Vault, VaultError};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;
const TYPING_BURST: i64 = 2 * MINUTE;
const EVERY_VERSION_FOR: i64 = HOUR;
const HOURLY_VERSIONS_FOR: i64 = DAY;
const DAILY_VERSIONS_FOR: i64 = 30 * DAY;
const MAX_SNAPSHOTS: usize = 200;
const PACKED_ONCE_OLDER_THAN: i64 = HOURLY_VERSIONS_FOR;
const LOOSE_FILES_WORTH_PACKING_ON_SAVE: usize = 8;
const LOOSE_FILES_WORTH_PACKING_WHEN_IDLE: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub at_ms: i64,
    kept_in: KeptIn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum KeptIn {
    OwnFile { file: NotePath, provenance: Option<NotePath> },
    Pack { file: NotePath, pack: Arc<Pack>, has_provenance: bool },
}

impl Snapshot {
    pub const fn own_file(&self) -> Option<&NotePath> {
        match &self.kept_in {
            KeptIn::OwnFile { file, .. } => Some(file),
            KeptIn::Pack { .. } => None,
        }
    }

    pub const fn has_provenance(&self) -> bool {
        match &self.kept_in {
            KeptIn::OwnFile { provenance, .. } => provenance.is_some(),
            KeptIn::Pack { has_provenance, .. } => *has_provenance,
        }
    }

    pub const fn is_packed(&self) -> bool {
        matches!(self.kept_in, KeptIn::Pack { .. })
    }
}

const SNAPSHOT_EXT: &str = ".md.gz";
const SEALED_EXT: &str = ".md.gz.qenc";
const PROV_EXT: &str = ".prov.json";
const PACK_NAME: &str = "older.pack";

const FNV_1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_1A_PRIME: u64 = 0x100_0000_01b3;

struct SnapshotName {
    at_ms: i64,
    sealed: bool,
}

fn parse_snapshot_name(name: &str) -> Option<SnapshotName> {
    if let Some(t) = name.strip_suffix(SEALED_EXT) {
        return Some(SnapshotName { at_ms: t.parse().ok()?, sealed: true });
    }
    Some(SnapshotName { at_ms: name.strip_suffix(SNAPSHOT_EXT)?.parse().ok()?, sealed: false })
}

const PATHS_LOG: &str = ".quire/history/paths.jsonl";

fn folder_for(note: &NotePath) -> String {
    let mut h = FNV_1A_OFFSET_BASIS;
    for b in note.as_str().to_lowercase().bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_1A_PRIME);
    }
    format!(".quire/history/{h:016x}")
}

fn pack_file(note: &NotePath) -> NotePath {
    NotePath::join(&folder_for(note), PACK_NAME)
}

fn unreadable(file: &NotePath, reason: &str) -> VaultError {
    VaultError::Io { path: file.to_string(), source: std::io::Error::new(std::io::ErrorKind::InvalidData, reason) }
}

fn version_of(file: &NotePath, pack: &Pack, at_ms: i64) -> Result<PackedVersion> {
    pack.version(at_ms).ok_or_else(|| VaultError::NotFound(format!("{file} {at_ms}")))?.map_err(|reason| unreadable(file, reason))
}

fn gzip(s: &str) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(s.as_bytes()).expect("compressing into memory cannot fail");
    e.finish().expect("compressing into memory cannot fail")
}

fn gunzip(b: &[u8]) -> std::io::Result<String> {
    let mut out = String::new();
    flate2::read::GzDecoder::new(b).read_to_string(&mut out)?;
    Ok(out)
}

pub fn retained(mut times: Vec<i64>, now: i64) -> Vec<i64> {
    times.sort_unstable_by(|a, b| b.cmp(a));
    let mut keep = Vec::new();
    let mut seen = HashSet::new();
    for t in times {
        let age = now - t;
        let bucket = if age < EVERY_VERSION_FOR {
            (0, t)
        } else if age < HOURLY_VERSIONS_FOR {
            (1, t / HOUR)
        } else if age < DAILY_VERSIONS_FOR {
            (2, t / DAY)
        } else {
            (3, t / WEEK)
        };
        if seen.insert(bucket) {
            keep.push(t);
        }
    }
    keep.truncate(MAX_SNAPSHOTS);
    keep
}

const VERSIONS_AROUND_A_RECORDED_CHANGE_FOR: i64 = 90 * DAY;

struct Version {
    at_ms: i64,
    has_provenance: bool,
}

fn retained_with_what_an_undo_needs(mut versions: Vec<Version>, now: i64) -> Vec<i64> {
    versions.sort_unstable_by_key(|v| v.at_ms);
    let mut keep = retained(versions.iter().map(|v| v.at_ms).collect(), now);
    for (i, version) in versions.iter().enumerate() {
        if version.has_provenance && now - version.at_ms < VERSIONS_AROUND_A_RECORDED_CHANGE_FOR {
            keep.push(version.at_ms);
            if let Some(before) = i.checked_sub(1).and_then(|j| versions.get(j)) {
                keep.push(before.at_ms);
            }
        }
    }
    keep.sort_unstable_by(|a, b| b.cmp(a));
    keep.dedup();
    keep
}

impl Vault {
    pub fn history(&self, note: &NotePath) -> Vec<Snapshot> {
        let pack = self.pack_of(note).unwrap_or_else(|e| {
            self.tell_once(note, || {
                format!(
                    "Quire can't read the older versions of “{}” ({e}). They are left as they are, and new versions are still kept.",
                    note.stem()
                )
            });
            None
        });
        self.versions_in(note, pack)
    }

    fn versions_in(&self, note: &NotePath, pack: Option<Arc<Pack>>) -> Vec<Snapshot> {
        let files = self.storage().list_under(&folder_for(note)).unwrap_or_default();
        let provs: HashMap<i64, NotePath> =
            files.iter().filter_map(|f| Some((f.file_name().strip_suffix(PROV_EXT)?.parse().ok()?, f.clone()))).collect();
        let mut all: Vec<Snapshot> = files
            .into_iter()
            .filter_map(|file| {
                let at_ms = parse_snapshot_name(file.file_name())?.at_ms;
                Some(Snapshot { at_ms, kept_in: KeptIn::OwnFile { file, provenance: provs.get(&at_ms).cloned() } })
            })
            .collect();
        if let Some(pack) = pack {
            let file = pack_file(note);
            let in_pack = |(at_ms, has_provenance)| Snapshot {
                at_ms,
                kept_in: KeptIn::Pack { file: file.clone(), pack: Arc::clone(&pack), has_provenance },
            };
            all.extend(pack.times().map(in_pack));
        }
        let packed_then_plain_then_sealed = |s: &Snapshot| s.own_file().map(|f| f.as_str().ends_with(SEALED_EXT));
        all.sort_by_key(|s| (std::cmp::Reverse(s.at_ms), packed_then_plain_then_sealed(s)));
        all.dedup_by_key(|s| s.at_ms);
        all
    }

    fn pack_of(&self, note: &NotePath) -> Result<Option<Arc<Pack>>> {
        let file = pack_file(note);
        if !self.storage().list_under(&folder_for(note))?.contains(&file) {
            return Ok(None);
        }
        match self.storage().read_bytes(&file) {
            Ok(bytes) => Pack::parse(bytes).map(|p| Some(Arc::new(p))).map_err(|reason| unreadable(&file, reason)),
            Err(VaultError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn read_provenance(&self, s: &Snapshot) -> Option<serde_json::Value> {
        let bytes = match &s.kept_in {
            KeptIn::OwnFile { file, provenance } => match self.storage().read_bytes(provenance.as_ref()?) {
                Err(VaultError::NotFound(_)) => self.packed_since(file, s.at_ms).ok()?.provenance?,
                read => read.ok()?,
            },
            KeptIn::Pack { has_provenance: false, .. } => return None,
            KeptIn::Pack { file, pack, .. } => version_of(file, pack, s.at_ms).ok()?.provenance?,
        };
        serde_json::from_slice(&bytes).ok()
    }

    pub fn read_snapshot(&self, s: &Snapshot) -> Result<String> {
        match &s.kept_in {
            KeptIn::OwnFile { file, .. } => match self.snapshot_gz(file) {
                Err(VaultError::NotFound(_)) => self.packed_since(file, s.at_ms).map(|v| v.text),
                gz => gunzip(&gz?).map_err(|e| VaultError::Io { path: file.to_string(), source: e }),
            },
            KeptIn::Pack { file, pack, .. } => version_of(file, pack, s.at_ms).map(|v| v.text),
        }
    }

    fn packed_since(&self, own_file: &NotePath, at_ms: i64) -> Result<PackedVersion> {
        let pack_file = NotePath::join(own_file.folder(), PACK_NAME);
        let bytes = self.storage().read_bytes(&pack_file)?;
        let pack = Pack::parse(bytes).map_err(|reason| unreadable(&pack_file, reason))?;
        version_of(&pack_file, &pack, at_ms)
    }

    fn snapshot_gz(&self, file: &NotePath) -> Result<Vec<u8>> {
        let bytes = self.storage().read_bytes(file)?;
        if !file.as_str().ends_with(SEALED_EXT) {
            return Ok(bytes);
        }
        let h = crate::lock::format::Header::parse(&bytes).map_err(|e| crate::locked::damaged(file, &e))?;
        let key = self.keys().by_id(h.folder).ok_or_else(|| VaultError::Locked("this note's folder".into()))?;
        let kind = crate::lock::format::Kind::Snapshot;
        key.open(kind, h.folder, &bytes)
            .or_else(|e| self.keys().previous_by_id(h.folder).ok_or(e).and_then(|p| p.open(kind, h.folder, &bytes)))
            .map_err(|e| crate::locked::damaged(file, &e))
    }

    pub(crate) fn reseal_history(
        &self,
        note: &NotePath,
        id: crate::lock::FolderId,
        old: &crate::lock::FolderKey,
        new: &crate::lock::FolderKey,
    ) -> Result<usize> {
        let kind = crate::lock::format::Kind::Snapshot;
        let mut n = 0;
        for f in self.storage().list_under(&folder_for(note))?.into_iter().filter(|f| f.as_str().ends_with(SEALED_EXT)) {
            let data = match self.storage().read_bytes(&f) {
                Ok(d) => d,
                Err(VaultError::NotFound(_)) => continue,
                Err(e) => return Err(e),
            };
            if crate::lock::format::Header::parse(&data).map(|h| h.folder) != Ok(id) || new.open(kind, id, &data).is_ok() {
                continue;
            }
            let gz = old.open(kind, id, &data).map_err(|e| crate::locked::damaged(&f, &e))?;
            let sealed = new.seal(kind, id, &gz).map_err(|e| crate::locked::damaged(&f, &e))?;
            if self.storage().write_bytes_if(&f, &|cur| cur == Some(data.as_slice()), &sealed)? {
                if new.open(kind, id, &self.storage().read_bytes(&f)?).ok().as_deref() != Some(gz.as_slice()) {
                    return Err(VaultError::Damaged { path: f.to_string(), reason: "the copy didn't read back the same".into() });
                }
                n += 1;
            }
        }
        Ok(n)
    }

    fn snapshot_form(&self, note: &NotePath) -> Result<Option<(crate::lock::FolderId, crate::lock::FolderKey)>> {
        match self.locked_folder(note) {
            Some(f) if !f.unlocking => self.key_for_writing(&f.path).map(Some),
            _ => Ok(None),
        }
    }

    fn log_path_before_the_first_file(&self, note: &NotePath) -> Result<()> {
        let folder = folder_for(note);
        if self.storage().list_under(&folder).is_ok_and(|v| v.is_empty()) {
            let line = serde_json::json!({ "dir": folder.rsplit('/').next().unwrap_or_default(), "path": note.as_str() });
            self.storage().append_line(&NotePath::new(PATHS_LOG), &line.to_string())?;
        }
        Ok(())
    }

    fn put_snapshot(&self, note: &NotePath, at: i64, gz: &[u8]) -> Result<NotePath> {
        self.log_path_before_the_first_file(note)?;
        let folder = folder_for(note);
        if let Some((id, key)) = self.snapshot_form(note)? {
            let file = NotePath::new(format!("{folder}/{at}{SEALED_EXT}"));
            let sealed = key.seal(crate::lock::format::Kind::Snapshot, id, gz).map_err(|e| crate::locked::damaged(&file, &e))?;
            self.storage().write_bytes_atomic(&file, &sealed)?;
            return Ok(file);
        }
        let file = NotePath::new(format!("{folder}/{at}{SNAPSHOT_EXT}"));
        self.storage().write_bytes_atomic(&file, gz)?;
        Ok(file)
    }

    pub fn rehome_history(&self, from: &NotePath, to: &NotePath) -> Result<usize> {
        let (a, b) = (folder_for(from), folder_for(to));
        let _one_at_a_time = self.one_history_change_at_a_time();
        let want_sealed = self.snapshot_form(to)?.is_some();
        if a != b && !self.storage().list_under(&a)?.is_empty() {
            self.log_path_before_the_first_file(to)?;
        }
        let mut changed = if want_sealed { self.unpack_sealed(from, to)? } else { 0 };
        for f in self.storage().list_under(&a)? {
            let name = f.file_name().to_string();
            if let Some(SnapshotName { at_ms, sealed }) = parse_snapshot_name(&name) {
                if sealed == want_sealed && a == b {
                    continue;
                }
                let gz = match self.snapshot_gz(&f) {
                    Ok(gz) => gz,
                    Err(VaultError::NotFound(_)) => continue,
                    Err(e) => return Err(e),
                };
                let written = self.put_snapshot(to, at_ms, &gz)?;
                if self.snapshot_gz(&written)? != gz {
                    return Err(VaultError::Damaged { path: written.to_string(), reason: "the copy didn't read back the same".into() });
                }
                if written != f {
                    self.storage().remove(&f)?;
                }
                changed += 1;
            } else if a != b {
                if quire_base::fs::is_leftover(&name) {
                    continue;
                }
                self.move_history_file(&f, &NotePath::join(&b, &name))?;
            }
        }
        Ok(changed)
    }

    fn unpack_sealed(&self, from: &NotePath, to: &NotePath) -> Result<usize> {
        let mut unpacked = HashSet::new();
        while let Some(pack) = self.pack_of(from)? {
            for version in pack.versions().map_err(|reason| unreadable(&pack_file(from), reason))? {
                self.put_back_in_own_files(to, &version)?;
                unpacked.insert(version.at_ms);
            }
            self.remove_unless_changed(&pack_file(from), pack.as_bytes())?;
        }
        Ok(unpacked.len())
    }

    fn put_back_in_own_files(&self, note: &NotePath, version: &PackedVersion) -> Result<()> {
        self.log_path_before_the_first_file(note)?;
        if let Some(provenance) = &version.provenance {
            let file = NotePath::join(&folder_for(note), &format!("{}{PROV_EXT}", version.at_ms));
            self.storage().write_bytes_atomic(&file, provenance)?;
        }
        let written = self.put_snapshot(note, version.at_ms, &gzip(&version.text))?;
        if gunzip(&self.snapshot_gz(&written)?).ok().as_ref() != Some(&version.text) {
            return Err(VaultError::Damaged { path: written.to_string(), reason: "the copy didn't read back the same".into() });
        }
        Ok(())
    }

    fn remove_unless_changed(&self, file: &NotePath, as_read: &[u8]) -> Result<bool> {
        match self.storage().read_bytes(file) {
            Ok(now) if now != as_read => Ok(false),
            Ok(_) => self.storage().remove(file).map(|()| true),
            Err(VaultError::NotFound(_)) => Ok(true),
            Err(e) => Err(e),
        }
    }

    fn move_history_file(&self, from: &NotePath, to: &NotePath) -> Result<()> {
        loop {
            let bytes = match self.storage().read_bytes(from) {
                Ok(b) => b,
                Err(VaultError::NotFound(_)) => return Ok(()),
                Err(e) => return Err(e),
            };
            let moved = if from.file_name() == PACK_NAME { self.with_versions_already_at(to, bytes.clone())? } else { bytes.clone() };
            self.storage().write_bytes_atomic(to, &moved)?;
            if self.remove_unless_changed(from, &bytes)? {
                return Ok(());
            }
        }
    }

    fn with_versions_already_at(&self, to: &NotePath, moving: Vec<u8>) -> Result<Vec<u8>> {
        let there = match self.storage().read_bytes(to) {
            Ok(b) => b,
            Err(VaultError::NotFound(_)) => return Ok(moving),
            Err(e) => return Err(e),
        };
        let versions = |bytes| Pack::parse(bytes).and_then(|p| p.versions()).map_err(|reason| unreadable(to, reason));
        let both = versions(there)?.into_iter().chain(versions(moving)?);
        let by_time: BTreeMap<i64, PackedVersion> = both.map(|v| (v.at_ms, v)).collect();
        history_pack::encode(by_time.into_values().collect()).map_err(crate::io_err(to.to_string()))
    }

    fn paths_log(&self) -> Result<Vec<NotePath>> {
        let text = match self.storage().read(&NotePath::new(PATHS_LOG)) {
            Ok(t) => t,
            Err(VaultError::NotFound(_)) => String::new(),
            Err(e) => return Err(e),
        };
        let lines = text.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok());
        Ok(lines.filter_map(|v| v["path"].as_str().map(NotePath::new)).collect())
    }

    pub fn history_paths_under(&self, folder: &str) -> Result<Vec<NotePath>> {
        let inside = crate::lock::LockedFolder { path: folder.trim_matches('/').to_string(), unlocking: false };
        let mut out: Vec<NotePath> = self
            .paths_log()?
            .into_iter()
            .filter(|p| inside.contains(p.as_str()) && !self.storage().list_under(&folder_for(p)).unwrap_or_default().is_empty())
            .collect();
        out.sort();
        out.dedup();
        Ok(out)
    }

    pub fn snapshot(&self, note: &NotePath, content: &str, now_ms: i64, force: bool) -> Result<bool> {
        self.snapshot_with(note, content, now_ms, force, None)
    }

    pub fn snapshot_with(
        &self,
        note: &NotePath,
        content: &str,
        now_ms: i64,
        force: bool,
        prov: Option<&serde_json::Value>,
    ) -> Result<bool> {
        let _one_at_a_time = self.one_history_change_at_a_time();
        let hist = self.history(note);
        if let Some(newest) = hist.first() {
            if self.read_snapshot(newest).is_ok_and(|c| c == content) {
                return Ok(false);
            }
            let age = now_ms - newest.at_ms;
            let may_be_replaced = !force && prov.is_none() && !newest.has_provenance() && (0..TYPING_BURST).contains(&age);
            if let Some(file) = newest.own_file().filter(|_| may_be_replaced && hist.len() > 1) {
                self.storage().remove(file)?;
            }
        }
        let at = hist.first().map_or(now_ms, |n| now_ms.max(n.at_ms + 1));
        let folder = folder_for(note);
        let file = NotePath::new(format!("{folder}/{at}{SNAPSHOT_EXT}"));
        self.log_path_before_the_first_file(note)?;
        let provenance_would_hold_a_hash_of_a_locked_text = self.locked_folder(note).is_some();
        if let Some(p) = prov.filter(|_| !provenance_would_hold_a_hash_of_a_locked_text) {
            let bytes = serde_json::to_vec(p).map_err(|e| VaultError::Io { path: file.to_string(), source: std::io::Error::other(e) })?;
            self.storage().write_bytes_atomic(&NotePath::new(format!("{folder}/{at}{PROV_EXT}")), &bytes)?;
        }
        self.put_snapshot(note, at, &gzip(content))?;
        if let Err(e) = self.thin_out_and_pack(note, now_ms, LOOSE_FILES_WORTH_PACKING_ON_SAVE) {
            self.history_trouble.lock().unwrap_or_else(PoisonError::into_inner).could_not_thin_out(note, &e);
        }
        Ok(true)
    }

    pub fn take_history_trouble(&self) -> Option<String> {
        self.history_trouble.lock().unwrap_or_else(PoisonError::into_inner).waiting.take()
    }

    pub fn tell_once(&self, about: &NotePath, text: impl FnOnce() -> String) {
        self.history_trouble.lock().unwrap_or_else(PoisonError::into_inner).tell(about, text);
    }

    fn one_history_change_at_a_time(&self) -> MutexGuard<'_, ()> {
        self.history_changes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn thin_out_and_pack(&self, note: &NotePath, now_ms: i64, loose_files_worth_packing: usize) -> Result<()> {
        let pack = self.pack_of(note)?;
        let hist = self.versions_in(note, pack.clone());
        let versions = hist.iter().map(|s| Version { at_ms: s.at_ms, has_provenance: s.has_provenance() }).collect();
        let keep: HashSet<i64> = retained_with_what_an_undo_needs(versions, now_ms).into_iter().collect();
        for s in hist.iter().filter(|s| !keep.contains(&s.at_ms)) {
            if let KeptIn::OwnFile { file, provenance } = &s.kept_in {
                if let Some(p) = provenance {
                    self.storage().remove(p)?;
                }
                self.storage().remove(file)?;
            }
        }
        self.remove_provenance_without_a_snapshot(note)?;
        self.pack_older_versions(note, pack.as_deref(), &keep, now_ms, loose_files_worth_packing)
    }

    fn remove_provenance_without_a_snapshot(&self, note: &NotePath) -> Result<()> {
        let files = self.storage().list_under(&folder_for(note))?;
        let live: HashSet<i64> = files.iter().filter_map(|f| parse_snapshot_name(f.file_name())).map(|s| s.at_ms).collect();
        for f in files {
            let lost_its_snapshot =
                f.file_name().strip_suffix(PROV_EXT).and_then(|t| t.parse::<i64>().ok()).is_some_and(|t| !live.contains(&t));
            if lost_its_snapshot {
                self.storage().remove(&f)?;
            }
        }
        Ok(())
    }

    fn pack_older_versions(&self, note: &NotePath, pack: Option<&Pack>, keep: &HashSet<i64>, now_ms: i64, worth: usize) -> Result<()> {
        if self.locked_folder(note).is_some() {
            return Ok(());
        }
        let loose: Vec<Snapshot> =
            self.versions_in(note, None).into_iter().filter(|s| now_ms - s.at_ms >= PACKED_ONCE_OLDER_THAN).collect();
        let loose_files: usize = loose.iter().map(|s| 1 + usize::from(s.has_provenance())).sum();
        let pack_holds_thinned_out_ones = pack.is_some_and(|p| p.times().any(|(at, _)| !keep.contains(&at)));
        if loose_files < worth && !pack_holds_thinned_out_ones {
            return Ok(());
        }
        let file = pack_file(note);
        let to_add: Vec<PackedVersion> = loose.iter().filter_map(|s| self.version_in_own_file(s)).collect();
        if to_add.is_empty() && !pack_holds_thinned_out_ones {
            return Ok(());
        }
        let already_packed = pack.map_or(Ok(Vec::new()), Pack::versions).map_err(|reason| unreadable(&file, reason))?;
        let mut older: BTreeMap<i64, PackedVersion> = to_add.into_iter().chain(already_packed).map(|v| (v.at_ms, v)).collect();
        older.retain(|at, _| keep.contains(at));
        if older.is_empty() && pack.is_none() {
            return Ok(());
        }
        let bytes = history_pack::encode(older.values().cloned().collect()).map_err(crate::io_err(file.to_string()))?;
        let as_it_was_read = |now: Option<&[u8]>| now == pack.map(Pack::as_bytes);
        if !self.storage().write_bytes_if(&file, &as_it_was_read, &bytes)? {
            return Ok(());
        }
        let written = self.pack_of(note)?.map_or(Ok(Vec::new()), |p| p.versions()).map_err(|reason| unreadable(&file, reason))?;
        if self.locked_folder(note).is_some() {
            return self.leave_the_pack_for_the_locking_to_encrypt(note, &written);
        }
        for s in &loose {
            let KeptIn::OwnFile { file, provenance } = &s.kept_in else { continue };
            let is_safe_in_the_pack = self.version_in_own_file(s).is_some_and(|own| written.contains(&own));
            if is_safe_in_the_pack {
                self.storage().remove(file)?;
                if let Some(p) = provenance {
                    self.storage().remove(p)?;
                }
            }
        }
        Ok(())
    }

    fn leave_the_pack_for_the_locking_to_encrypt(&self, note: &NotePath, packed: &[PackedVersion]) -> Result<()> {
        let files = self.storage().list_under(&folder_for(note))?;
        let sealed: HashSet<i64> =
            files.iter().filter_map(|f| parse_snapshot_name(f.file_name())).filter(|s| s.sealed).map(|s| s.at_ms).collect();
        let locking_was_done_already = packed.iter().all(|v| sealed.contains(&v.at_ms));
        if locking_was_done_already { self.storage().remove(&pack_file(note)) } else { Ok(()) }
    }

    fn version_in_own_file(&self, s: &Snapshot) -> Option<PackedVersion> {
        let KeptIn::OwnFile { file, provenance } = &s.kept_in else { return None };
        if file.as_str().ends_with(SEALED_EXT) {
            return None;
        }
        let text = self.snapshot_gz(file).ok().and_then(|gz| gunzip(&gz).ok())?;
        let provenance = match provenance {
            Some(p) => Some(self.storage().read_bytes(p).ok()?),
            None => None,
        };
        Some(PackedVersion { at_ms: s.at_ms, text, provenance })
    }

    pub fn notes_with_history(&self) -> Result<Vec<NotePath>> {
        let mut notes = self.paths_log()?;
        notes.sort();
        notes.dedup();
        Ok(notes)
    }

    pub fn pack_history(&self, note: &NotePath, now_ms: i64) -> Result<()> {
        let _one_at_a_time = self.one_history_change_at_a_time();
        let pack = self.pack_of(note)?;
        let every_version = self.versions_in(note, pack.clone()).iter().map(|s| s.at_ms).collect();
        self.pack_older_versions(note, pack.as_deref(), &every_version, now_ms, LOOSE_FILES_WORTH_PACKING_WHEN_IDLE)
    }

    pub(crate) fn move_history_or_tell(&self, from: &NotePath, to: &NotePath) {
        if let Err(e) = self.move_history(from, to) {
            self.history_trouble.lock().unwrap_or_else(PoisonError::into_inner).could_not_move(from, to, &e);
        }
    }

    pub fn move_history(&self, from: &NotePath, to: &NotePath) -> Result<()> {
        let (a, b) = (folder_for(from), folder_for(to));
        if a == b {
            return Ok(());
        }
        let _one_at_a_time = self.one_history_change_at_a_time();
        let files = self.storage().list_under(&a)?;
        if !files.is_empty() {
            self.log_path_before_the_first_file(to)?;
        }
        for f in files {
            if quire_base::fs::is_leftover(f.file_name()) {
                continue;
            }
            self.move_history_file(&f, &NotePath::join(&b, f.file_name()))?;
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
pub(crate) struct HistoryTrouble {
    told: HashSet<NotePath>,
    waiting: Option<String>,
}

impl HistoryTrouble {
    fn could_not_thin_out(&mut self, note: &NotePath, e: &VaultError) {
        if self.waiting.is_none() && self.told.insert(note.clone()) {
            self.waiting = Some(format!(
                "Quire couldn't remove old versions of “{}” from its history ({e}). New versions are still kept; \
                 check that the vault's .quire/history folder can be written.",
                note.stem()
            ));
        }
    }

    fn tell(&mut self, about: &NotePath, text: impl FnOnce() -> String) {
        if self.waiting.is_none() && self.told.insert(about.clone()) {
            self.waiting = Some(text());
        }
    }

    fn could_not_move(&mut self, from: &NotePath, to: &NotePath, e: &VaultError) {
        if self.waiting.is_none() && self.told.insert(to.clone()) {
            self.waiting = Some(format!(
                "“{}” was renamed to “{}”, but Quire couldn't move all of its old versions with it ({e}). \
                 Some may still be listed under the old name; check that the vault's .quire/history folder can be written.",
                from.stem(),
                to.stem()
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day_two_of_a_week_no_longer_pinned(now: i64) -> i64 {
        (now - VERSIONS_AROUND_A_RECORDED_CHANGE_FOR - 10 * DAY) / WEEK * WEEK + DAY
    }

    #[test]
    fn saves_in_one_typing_burst_keep_one_version() {
        let v = Vault::in_memory(&[("A.md", "v1")]);
        let a = NotePath::new("A.md");
        let t0 = 1_800_000_000_000;
        assert!(v.snapshot(&a, "v1", t0, false).unwrap());
        assert!(!v.snapshot(&a, "v1", t0 + MINUTE, false).unwrap(), "identical content is skipped");
        assert!(v.snapshot(&a, "v2", t0 + MINUTE, false).unwrap());
        assert!(v.snapshot(&a, "v3", t0 + 2 * MINUTE, false).unwrap());
        let h = v.history(&a);
        assert_eq!(h.len(), 2, "a save inside the burst replaces v2");
        assert_eq!(v.read_snapshot(&h[0]).unwrap(), "v3");
        assert_eq!(v.read_snapshot(&h[1]).unwrap(), "v1");
        assert!(v.snapshot(&a, "v4", t0 + 10 * MINUTE, false).unwrap());
        assert_eq!(v.history(&a).len(), 3, "a pause starts a new version");
        assert!(v.snapshot(&a, "v5", t0 + 10 * MINUTE + 1, true).unwrap());
        assert_eq!(v.history(&a).len(), 4, "a forced snapshot never replaces");
        assert!(v.notes().unwrap().iter().all(|p| !p.as_str().starts_with(".quire")));
    }

    #[test]
    fn an_agent_version_survives_a_human_save_right_after_it() {
        let v = Vault::in_memory(&[("A.md", "v1")]);
        let a = NotePath::new("A.md");
        let t0 = 1_800_000_000_000;
        let prov = serde_json::json!({"format": 1, "actor": {"kind": "agent", "id": "mcp:claude-code"}});
        assert!(v.snapshot(&a, "v1", t0, false).unwrap());
        assert!(v.snapshot(&a, "human edit", t0 + MINUTE, false).unwrap());
        assert!(v.snapshot_with(&a, "agent edit", t0 + MINUTE + 10, true, Some(&prov)).unwrap());
        assert!(v.snapshot(&a, "human again", t0 + MINUTE + 20, false).unwrap());
        assert!(v.snapshot(&a, "human again, more", t0 + MINUTE + 30, false).unwrap());
        let h = v.history(&a);
        let texts: Vec<String> = h.iter().map(|s| v.read_snapshot(s).unwrap()).collect();
        assert_eq!(texts, ["human again, more", "agent edit", "human edit", "v1"]);
        assert_eq!(v.read_provenance(&h[1]), Some(prov.clone()));
        assert!(!h[0].has_provenance() && !h[2].has_provenance());
        assert!(v.snapshot_with(&a, "job edit", t0 + MINUTE + 40, false, Some(&prov)).unwrap());
        assert_eq!(v.history(&a).len(), 5, "one with provenance never replaces a typing save");
    }

    #[test]
    fn provenance_is_pruned_with_its_snapshot_and_orphans_are_removed() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let a = NotePath::new("A.md");
        let now = 1_800_000_000_000;
        let prov = serde_json::json!({"format": 1});
        let old = day_two_of_a_week_no_longer_pinned(now);
        v.snapshot_with(&a, "old 1", old, true, Some(&prov)).unwrap();
        v.snapshot_with(&a, "old 2", old + HOUR, true, Some(&prov)).unwrap();
        let folder = folder_for(&a);
        v.storage().write_bytes_atomic(&NotePath::new(format!("{folder}/123{PROV_EXT}")), b"{}").unwrap();
        v.snapshot(&a, "new", now, true).unwrap();
        let files: Vec<String> = v.storage().list_under(&folder).unwrap().iter().map(|f| f.file_name().to_string()).collect();
        let provs = files.iter().filter(|f| f.ends_with(PROV_EXT)).count();
        assert_eq!(v.history(&a).len(), 2, "{files:?}");
        assert_eq!(provs, 1, "only the kept agent snapshot has provenance: {files:?}");
    }

    #[test]
    fn history_written_by_0_8_reads_the_same() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let a = NotePath::new("A.md");
        let folder = folder_for(&a);
        for (t, body) in [(1_000, "one"), (2_000, "two")] {
            v.storage().write_bytes_atomic(&NotePath::new(format!("{folder}/{t}.md.gz")), &gzip(body)).unwrap();
        }
        let h = v.history(&a);
        assert_eq!(h.iter().map(|s| s.at_ms).collect::<Vec<_>>(), [2_000, 1_000]);
        assert!(h.iter().all(|s| !s.has_provenance()));
        assert_eq!(v.read_snapshot(&h[1]).unwrap(), "one");
    }

    #[test]
    fn retention_thins_old_versions() {
        let now = 1_800_000_000_000;
        let every_ten_minutes_for_60_days: Vec<i64> = (0..60 * DAY / (10 * MINUTE)).map(|i| now - i * 10 * MINUTE).collect();
        let kept = retained(every_ten_minutes_for_60_days, now);
        assert!(kept.len() <= MAX_SNAPSHOTS);
        assert!(kept.iter().filter(|t| now - **t < HOUR).count() >= 6, "recent ones all kept");
        assert!(kept.iter().any(|t| now - t > 40 * DAY), "weekly ones survive");
    }

    #[test]
    fn review_thinning_keeps_the_versions_an_undo_needs() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let a = NotePath::new("A.md");
        let day = 1_800_000_000_000 / DAY * DAY;
        let prov = serde_json::json!({"format": 1, "actor": {"kind": "agent", "id": "mcp:claude-code"}});
        let (before, agent, human) = (day + 14 * HOUR + 4 * MINUTE + 59_000, day + 14 * HOUR + 5 * MINUTE, day + 14 * HOUR + 30 * MINUTE);
        v.snapshot(&a, "before", before, true).unwrap();
        v.snapshot_with(&a, "agent", agent, true, Some(&prov)).unwrap();
        v.snapshot(&a, "human", human, true).unwrap();
        for later in [day + DAY + 10 * HOUR, day + 40 * DAY] {
            v.snapshot(&a, &format!("later {later}"), later, true).unwrap();
            let kept: Vec<i64> = v.history(&a).iter().map(|s| s.at_ms).collect();
            assert!(kept.contains(&before) && kept.contains(&agent), "an undo needs both: {kept:?}");
        }
        v.snapshot(&a, "much later", day + 200 * DAY, true).unwrap();
        let kept: Vec<i64> = v.history(&a).iter().map(|s| s.at_ms).collect();
        assert!(!kept.contains(&before), "thinned once the pinning time is over: {kept:?}");
    }

    #[test]
    fn a_snapshot_from_the_future_is_never_replaced() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let a = NotePath::new("A.md");
        let now = 1_800_000_000_000;
        v.snapshot(&a, "old", now - DAY, true).unwrap();
        v.snapshot(&a, "from a clock a day ahead", now + DAY, true).unwrap();
        for (i, t) in ["one", "two", "three"].iter().enumerate() {
            v.snapshot(&a, t, now + i as i64 * 10 * MINUTE, false).unwrap();
        }
        let texts: Vec<String> = v.history(&a).iter().map(|s| v.read_snapshot(s).unwrap()).collect();
        assert!(texts.contains(&"from a clock a day ahead".to_string()), "{texts:?}");
        assert!(texts.contains(&"one".to_string()) && texts.contains(&"three".to_string()), "{texts:?}");
    }

    const SAVED_MS: i64 = 1_800_000_000_000;

    fn agent_provenance(version: i64) -> serde_json::Value {
        serde_json::json!({"format": 1, "actor": {"kind": "agent", "id": "mcp:claude-code"}, "future_field": version})
    }

    fn save_every_other_by_an_agent(v: &Vault, note: &NotePath, count: i64) {
        for i in 0..count {
            let prov = (i % 2 == 0).then(|| agent_provenance(i));
            v.snapshot_with(note, &format!("version {i}"), SAVED_MS + i * 1_000, true, prov.as_ref()).unwrap();
        }
    }

    fn everything_kept(v: &Vault, note: &NotePath) -> Vec<(i64, String, Option<serde_json::Value>)> {
        v.history(note).iter().map(|s| (s.at_ms, v.read_snapshot(s).unwrap(), v.read_provenance(s))).collect()
    }

    fn files_of(v: &Vault, note: &NotePath) -> Vec<String> {
        v.storage().list_under(&folder_for(note)).unwrap().iter().map(|f| f.file_name().to_string()).collect()
    }

    #[test]
    fn a_note_whose_first_version_has_provenance_is_known_to_have_history() {
        let v = Vault::in_memory(&[]);
        let a = NotePath::new("Journal/A.md");
        v.snapshot_with(&a, "imported", SAVED_MS, true, Some(&agent_provenance(0))).unwrap();
        assert_eq!(v.history_paths_under("Journal").unwrap(), [a], "locking the folder must encrypt it, also once the note is gone");
    }

    #[test]
    fn packing_keeps_every_version_and_who_made_it() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let a = NotePath::new("A.md");
        save_every_other_by_an_agent(&v, &a, 20);
        let before = everything_kept(&v, &a);
        v.pack_history(&a, SAVED_MS + HOUR).unwrap();
        assert!(!files_of(&v, &a).contains(&PACK_NAME.to_string()), "versions of the last day stay as they are");
        v.pack_history(&a, SAVED_MS + 400 * DAY).unwrap();
        assert_eq!(files_of(&v, &a), [PACK_NAME], "and packing thins nothing out, however old");
        assert_eq!(everything_kept(&v, &a), before);
        assert!(!v.snapshot(&a, "version 19", SAVED_MS + 400 * DAY, true).unwrap(), "the newest is still known");
    }

    #[test]
    fn saving_packs_older_versions_and_thins_out_packed_ones() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let a = NotePath::new("A.md");
        save_every_other_by_an_agent(&v, &a, 20);
        let before = everything_kept(&v, &a);
        v.snapshot(&a, "two days later", SAVED_MS + 2 * DAY, true).unwrap();
        assert_eq!(files_of(&v, &a).len(), 2);
        assert_eq!(everything_kept(&v, &a)[1..], before);
        v.snapshot(&a, "much later", SAVED_MS + 200 * DAY, true).unwrap();
        let texts: Vec<String> = everything_kept(&v, &a).into_iter().map(|(_, text, _)| text).collect();
        assert_eq!(texts, ["much later", "two days later"], "the same rules as for versions in their own files");
    }

    #[test]
    fn a_version_listed_before_it_was_packed_can_still_be_read() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let a = NotePath::new("A.md");
        save_every_other_by_an_agent(&v, &a, 3);
        let listed_before = v.history(&a);
        v.pack_history(&a, SAVED_MS + 2 * DAY).unwrap();
        assert_eq!(v.read_snapshot(&listed_before[0]).unwrap(), "version 2");
        assert_eq!(v.read_provenance(&listed_before[0]), Some(agent_provenance(2)));
    }

    #[test]
    fn packed_versions_follow_a_rename_and_join_those_already_there() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let (a, b) = (NotePath::new("A.md"), NotePath::new("B.md"));
        save_every_other_by_an_agent(&v, &a, 4);
        v.snapshot(&b, "b one", SAVED_MS - 5_000, true).unwrap();
        v.snapshot(&b, "b two", SAVED_MS - 4_000, true).unwrap();
        let both: Vec<_> = everything_kept(&v, &a).into_iter().chain(everything_kept(&v, &b)).collect();
        for note in [&a, &b] {
            v.pack_history(note, SAVED_MS + 2 * DAY).unwrap();
        }
        v.move_history(&a, &b).unwrap();
        assert_eq!(everything_kept(&v, &b), both);
        assert_eq!(v.history(&a), []);
    }

    #[test]
    fn a_damaged_pack_is_told_and_never_written_over() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let a = NotePath::new("A.md");
        v.storage().write_bytes_atomic(&pack_file(&a), b"damaged").unwrap();
        save_every_other_by_an_agent(&v, &a, 20);
        v.snapshot(&a, "later", SAVED_MS + 2 * DAY, true).unwrap();
        assert!(v.pack_history(&a, SAVED_MS + 3 * DAY).is_err());
        assert_eq!(v.storage().read_bytes(&pack_file(&a)).unwrap(), b"damaged");
        assert_eq!(v.history(&a).len(), 21, "the versions in their own files stay");
        assert!(v.take_history_trouble().unwrap().contains("can't read the older versions of “A”"));
    }

    #[test]
    fn a_damaged_snapshot_is_left_out_of_the_pack_and_kept() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let a = NotePath::new("A.md");
        save_every_other_by_an_agent(&v, &a, 4);
        let damaged = v.history(&a)[0].own_file().unwrap().clone();
        v.storage().write_bytes_atomic(&damaged, b"not gzip").unwrap();
        v.pack_history(&a, SAVED_MS + 2 * DAY).unwrap();
        assert_eq!(files_of(&v, &a), [damaged.file_name(), PACK_NAME]);
    }

    struct AFolderIsLockedWhileItsPackIsWritten(crate::MemFs, std::sync::atomic::AtomicBool);

    impl crate::Storage for AFolderIsLockedWhileItsPackIsWritten {
        fn list(&self) -> Result<Vec<NotePath>> {
            self.0.list()
        }
        fn read_bytes(&self, p: &NotePath) -> Result<Vec<u8>> {
            self.0.read_bytes(p)
        }
        fn write_bytes_atomic(&self, p: &NotePath, b: &[u8]) -> Result<()> {
            self.0.write_bytes_atomic(p, b)
        }
        fn write_bytes_if(&self, p: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool, b: &[u8]) -> Result<bool> {
            if self.1.load(std::sync::atomic::Ordering::SeqCst) && p.file_name() == PACK_NAME {
                self.0.write_bytes_atomic(&NotePath::new("Journal/quire-lock.json"), b"{}")?;
            }
            self.0.write_bytes_if(p, still, b)
        }
        fn rename(&self, a: &NotePath, b: &NotePath) -> Result<()> {
            self.0.rename(a, b)
        }
        fn trash(&self, p: &NotePath) -> Result<()> {
            self.0.trash(p)
        }
        fn exists(&self, p: &NotePath) -> bool {
            self.0.exists(p)
        }
        fn modified(&self, p: &NotePath) -> Result<std::time::SystemTime> {
            self.0.modified(p)
        }
        fn absolute(&self, _: &NotePath) -> Option<std::path::PathBuf> {
            None
        }
        fn list_under(&self, f: &str) -> Result<Vec<NotePath>> {
            self.0.list_under(f)
        }
        fn remove(&self, p: &NotePath) -> Result<()> {
            self.0.remove(p)
        }
    }

    #[test]
    fn locking_a_folder_while_a_note_in_it_is_packed_loses_no_version() {
        let storage = Arc::new(AFolderIsLockedWhileItsPackIsWritten(crate::MemFs::new(), false.into()));
        let v = Vault::new(Arc::<AFolderIsLockedWhileItsPackIsWritten>::clone(&storage));
        let a = NotePath::new("Journal/A.md");
        save_every_other_by_an_agent(&v, &a, 10);
        v.pack_history(&a, SAVED_MS + 2 * DAY).unwrap();
        for i in 0..3 {
            v.snapshot(&a, &format!("later {i}"), SAVED_MS + 2 * DAY + i * HOUR, true).unwrap();
        }
        let before = everything_kept(&v, &a);
        storage.1.store(true, std::sync::atomic::Ordering::SeqCst);
        v.pack_history(&a, SAVED_MS + 5 * DAY).unwrap();
        assert!(v.locked_folder(&a).is_some());
        assert_eq!(everything_kept(&v, &a), before);
    }

    #[test]
    fn a_save_after_the_clock_was_set_back_replaces_no_packed_version() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let a = NotePath::new("A.md");
        for i in 0..10 {
            v.snapshot(&a, &format!("version {i}"), SAVED_MS + i * HOUR, true).unwrap();
        }
        let newest = SAVED_MS + 9 * HOUR;
        v.pack_history(&a, newest + 2 * DAY).unwrap();
        v.snapshot(&a, "after the clock was put right", newest + MINUTE, false).unwrap();
        assert_eq!(v.history(&a).len(), 11);
    }

    struct NoRemove(crate::MemFs);

    impl crate::Storage for NoRemove {
        fn list(&self) -> Result<Vec<NotePath>> {
            self.0.list()
        }
        fn read_bytes(&self, p: &NotePath) -> Result<Vec<u8>> {
            self.0.read_bytes(p)
        }
        fn write_bytes_atomic(&self, p: &NotePath, b: &[u8]) -> Result<()> {
            self.0.write_bytes_atomic(p, b)
        }
        fn rename(&self, a: &NotePath, b: &NotePath) -> Result<()> {
            self.0.rename(a, b)
        }
        fn trash(&self, p: &NotePath) -> Result<()> {
            self.0.trash(p)
        }
        fn exists(&self, p: &NotePath) -> bool {
            self.0.exists(p)
        }
        fn modified(&self, p: &NotePath) -> Result<std::time::SystemTime> {
            self.0.modified(p)
        }
        fn absolute(&self, _: &NotePath) -> Option<std::path::PathBuf> {
            None
        }
        fn list_under(&self, f: &str) -> Result<Vec<NotePath>> {
            self.0.list_under(f)
        }
        fn remove(&self, p: &NotePath) -> Result<()> {
            Err(VaultError::Io { path: p.to_string(), source: std::io::Error::from(std::io::ErrorKind::PermissionDenied) })
        }
    }

    #[test]
    fn old_versions_that_cant_be_removed_dont_fail_a_snapshot() {
        let v = Vault::new(Arc::new(NoRemove(crate::MemFs::new())));
        let a = NotePath::new("A.md");
        let now = 1_800_000_000_000;
        let old = day_two_of_a_week_no_longer_pinned(now);
        v.snapshot(&a, "old 1", old, true).unwrap();
        v.snapshot(&a, "old 2", old + HOUR, true).unwrap();
        assert!(v.snapshot(&a, "new", now, true).unwrap(), "kept although thinning failed");
        assert_eq!(v.read_snapshot(&v.history(&a)[0]).unwrap(), "new");
        let told = v.take_history_trouble().unwrap();
        assert!(told.contains("couldn't remove old versions of “A”"), "{told}");
        assert!(v.snapshot(&a, "newer", now + HOUR, true).unwrap());
        assert!(v.take_history_trouble().is_none(), "once");
    }

    #[test]
    fn a_second_trouble_waits_its_turn() {
        let mut t = HistoryTrouble::default();
        let (a, ledger) = (NotePath::new("A.md"), NotePath::new(".quire/ledger"));
        t.tell(&a, || "version".into());
        t.tell(&ledger, || "ledger".into());
        assert_eq!(t.waiting.take().as_deref(), Some("version"));
        t.tell(&a, || "version again".into());
        t.tell(&ledger, || "ledger".into());
        assert_eq!(t.waiting.take().as_deref(), Some("ledger"));
        t.tell(&a, || "version again".into());
        t.tell(&ledger, || "ledger again".into());
        assert_eq!(t.waiting.take(), None, "each is told once");
    }

    #[test]
    fn a_rename_whose_history_cant_follow_is_told() {
        let v = Vault::new(Arc::new(NoRemove(crate::MemFs::with_files([("A.md", "x")]))));
        let (a, b) = (NotePath::new("A.md"), NotePath::new("B.md"));
        v.snapshot(&a, "x", 1_800_000_000_000, true).unwrap();
        v.rename_note(&a, "B").unwrap();
        assert!(v.storage().exists(&b) && !v.storage().exists(&a), "the rename stands");
        let told = v.take_history_trouble().unwrap();
        assert!(told.contains("“A” was renamed to “B”") && told.contains("old versions"), "{told}");
        assert!(v.take_history_trouble().is_none(), "once");
    }

    #[test]
    fn history_follows_renames() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let (a, b) = (NotePath::new("A.md"), NotePath::new("B.md"));
        v.snapshot(&a, "x", 1, true).unwrap();
        v.move_history(&a, &b).unwrap();
        assert_eq!(v.history(&a), []);
        assert_eq!(v.history(&b).len(), 1);
    }
}
