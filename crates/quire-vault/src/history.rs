// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{Read, Write};

use crate::{NotePath, Result, Vault, VaultError};

const THROTTLE_MS: i64 = 2 * 60 * 1000;
const MAX_SNAPSHOTS: usize = 200;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub file: NotePath,
    pub at_ms: i64,
    pub prov_file: Option<NotePath>,
}

const SNAPSHOT_EXT: &str = ".md.gz";
const SEALED_EXT: &str = ".md.gz.qenc";
const PROV_EXT: &str = ".prov.json";

fn snapshot_time(name: &str) -> Option<(i64, bool)> {
    if let Some(t) = name.strip_suffix(SEALED_EXT) {
        return Some((t.parse().ok()?, true));
    }
    Some((name.strip_suffix(SNAPSHOT_EXT)?.parse().ok()?, false))
}

const PATHS_LOG: &str = ".quire/history/paths.jsonl";

fn folder_for(note: &NotePath) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in note.as_str().to_lowercase().bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!(".quire/history/{h:016x}")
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
    let mut seen = std::collections::HashSet::new();
    for t in times {
        let age = now - t;
        let bucket = if age < HOUR {
            (0, t)
        } else if age < DAY {
            (1, t / HOUR)
        } else if age < 30 * DAY {
            (2, t / DAY)
        } else {
            (3, t / (7 * DAY))
        };
        if seen.insert(bucket) {
            keep.push(t);
        }
    }
    keep.truncate(MAX_SNAPSHOTS);
    keep
}

pub(crate) const PINNED_FOR_MS: i64 = 90 * DAY;

pub(crate) fn retained_pinned(mut snaps: Vec<(i64, bool)>, now: i64) -> Vec<i64> {
    snaps.sort_unstable_by_key(|(t, _)| *t);
    let mut keep = retained(snaps.iter().map(|(t, _)| *t).collect(), now);
    for (i, (t, prov)) in snaps.iter().enumerate() {
        if *prov && now - t < PINNED_FOR_MS {
            keep.push(*t);
            if let Some((before, _)) = i.checked_sub(1).and_then(|j| snaps.get(j)) {
                keep.push(*before);
            }
        }
    }
    keep.sort_unstable_by(|a, b| b.cmp(a));
    keep.dedup();
    keep
}

impl Vault {
    pub fn history(&self, note: &NotePath) -> Vec<Snapshot> {
        let files = self.storage().list_under(&folder_for(note)).unwrap_or_default();
        let provs: std::collections::HashMap<i64, NotePath> =
            files.iter().filter_map(|f| Some((f.file_name().strip_suffix(PROV_EXT)?.parse().ok()?, f.clone()))).collect();
        let mut v: Vec<(Snapshot, bool)> = files
            .into_iter()
            .filter_map(|f| {
                let (at_ms, sealed) = snapshot_time(f.file_name())?;
                Some((Snapshot { prov_file: provs.get(&at_ms).cloned(), file: f, at_ms }, sealed))
            })
            .collect();
        v.sort_by_key(|(s, sealed)| (std::cmp::Reverse(s.at_ms), *sealed));
        v.dedup_by_key(|(s, _)| s.at_ms);
        v.into_iter().map(|(s, _)| s).collect()
    }

    pub fn read_provenance(&self, s: &Snapshot) -> Option<serde_json::Value> {
        let bytes = self.storage().read_bytes(s.prov_file.as_ref()?).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn read_snapshot(&self, s: &Snapshot) -> Result<String> {
        let bytes = self.snapshot_gz(&s.file)?;
        gunzip(&bytes).map_err(|e| VaultError::Io { path: s.file.to_string(), source: e })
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

    fn put_snapshot(&self, note: &NotePath, at: i64, gz: &[u8]) -> Result<NotePath> {
        let folder = folder_for(note);
        if self.storage().list_under(&folder).is_ok_and(|v| v.is_empty()) {
            let line = serde_json::json!({ "dir": folder.rsplit('/').next().unwrap_or_default(), "path": note.as_str() });
            self.storage().append_line(&NotePath::new(PATHS_LOG), &line.to_string())?;
        }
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
        let want_sealed = self.snapshot_form(to)?.is_some();
        let mut changed = 0;
        for f in self.storage().list_under(&a)? {
            let name = f.file_name().to_string();
            if let Some((at, sealed)) = snapshot_time(&name) {
                if sealed == want_sealed && a == b {
                    continue;
                }
                let gz = match self.snapshot_gz(&f) {
                    Ok(gz) => gz,
                    Err(VaultError::NotFound(_)) => continue,
                    Err(e) => return Err(e),
                };
                let written = self.put_snapshot(to, at, &gz)?;
                if self.snapshot_gz(&written)? != gz {
                    return Err(VaultError::Damaged { path: written.to_string(), reason: "the copy didn't read back the same".into() });
                }
                if written != f {
                    self.storage().remove(&f)?;
                }
                changed += 1;
            } else if a != b {
                if name.starts_with(".tmp") {
                    continue;
                }
                let bytes = match self.storage().read_bytes(&f) {
                    Ok(b) => b,
                    Err(VaultError::NotFound(_)) => continue,
                    Err(e) => return Err(e),
                };
                self.storage().write_bytes_atomic(&NotePath::join(&b, &name), &bytes)?;
                self.storage().remove(&f)?;
            }
        }
        Ok(changed)
    }

    pub fn history_paths_under(&self, folder: &str) -> Result<Vec<NotePath>> {
        let inside = crate::lock::LockedFolder { path: folder.trim_matches('/').to_string(), unlocking: false };
        let text = match self.storage().read(&NotePath::new(PATHS_LOG)) {
            Ok(t) => t,
            Err(VaultError::NotFound(_)) => String::new(),
            Err(e) => return Err(e),
        };
        let mut out: Vec<NotePath> = text
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter_map(|v| v["path"].as_str().map(NotePath::new))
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
        let hist = self.history(note);
        if let Some(newest) = hist.first() {
            if self.read_snapshot(newest).is_ok_and(|c| c == content) {
                return Ok(false);
            }
            let age = now_ms - newest.at_ms;
            let same_burst = !force && prov.is_none() && newest.prov_file.is_none() && (0..THROTTLE_MS).contains(&age);
            if same_burst && hist.len() > 1 {
                self.storage().remove(&newest.file)?;
            }
        }
        let at = hist.first().map_or(now_ms, |n| now_ms.max(n.at_ms + 1));
        let folder = folder_for(note);
        let file = NotePath::new(format!("{folder}/{at}{SNAPSHOT_EXT}"));
        let prov = if self.locked_folder(note).is_some() { None } else { prov };
        if let Some(p) = prov {
            let bytes = serde_json::to_vec(p).map_err(|e| VaultError::Io { path: file.to_string(), source: std::io::Error::other(e) })?;
            self.storage().write_bytes_atomic(&NotePath::new(format!("{folder}/{at}{PROV_EXT}")), &bytes)?;
        }
        self.put_snapshot(note, at, &gzip(content))?;
        if let Err(e) = self.prune_history(note, now_ms) {
            self.pruning.lock().unwrap_or_else(std::sync::PoisonError::into_inner).note(note, &e);
        }
        Ok(true)
    }

    pub fn take_history_trouble(&self) -> Option<String> {
        self.pruning.lock().unwrap_or_else(std::sync::PoisonError::into_inner).untold.take()
    }

    pub fn tell_once(&self, about: &NotePath, text: impl FnOnce() -> String) {
        self.pruning.lock().unwrap_or_else(std::sync::PoisonError::into_inner).tell(about, text);
    }

    fn prune_history(&self, note: &NotePath, now_ms: i64) -> Result<()> {
        let hist = self.history(note);
        let keep: std::collections::HashSet<i64> =
            retained_pinned(hist.iter().map(|s| (s.at_ms, s.prov_file.is_some())).collect(), now_ms).into_iter().collect();
        for s in hist.iter().filter(|s| !keep.contains(&s.at_ms)) {
            if let Some(p) = &s.prov_file {
                self.storage().remove(p)?;
            }
            self.storage().remove(&s.file)?;
        }
        let live: std::collections::HashSet<i64> = hist.iter().map(|s| s.at_ms).filter(|t| keep.contains(t)).collect();
        for f in self.storage().list_under(&folder_for(note))? {
            let orphan = f.file_name().strip_suffix(PROV_EXT).and_then(|t| t.parse::<i64>().ok()).is_some_and(|t| !live.contains(&t));
            if orphan {
                self.storage().remove(&f)?;
            }
        }
        Ok(())
    }

    pub(crate) fn move_history_or_tell(&self, from: &NotePath, to: &NotePath) {
        if let Err(e) = self.move_history(from, to) {
            self.pruning.lock().unwrap_or_else(std::sync::PoisonError::into_inner).moving(from, to, &e);
        }
    }

    pub fn move_history(&self, from: &NotePath, to: &NotePath) -> Result<()> {
        let (a, b) = (folder_for(from), folder_for(to));
        if a == b {
            return Ok(());
        }
        let files = self.storage().list_under(&a)?;
        if !files.is_empty() && self.storage().list_under(&b).is_ok_and(|v| v.is_empty()) {
            let line = serde_json::json!({ "dir": b.rsplit('/').next().unwrap_or_default(), "path": to.as_str() });
            self.storage().append_line(&NotePath::new(PATHS_LOG), &line.to_string())?;
        }
        for f in files {
            if f.file_name().starts_with(".tmp") {
                continue;
            }
            let bytes = match self.storage().read_bytes(&f) {
                Ok(b) => b,
                Err(VaultError::NotFound(_)) => continue,
                Err(e) => return Err(e),
            };
            self.storage().write_bytes_atomic(&NotePath::join(&b, f.file_name()), &bytes)?;
            self.storage().remove(&f)?;
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
pub(crate) struct PruneTrouble {
    told: std::collections::HashSet<NotePath>,
    untold: Option<String>,
}

impl PruneTrouble {
    fn note(&mut self, note: &NotePath, e: &VaultError) {
        if self.untold.is_none() && self.told.insert(note.clone()) {
            self.untold = Some(format!(
                "Quire couldn't remove old versions of “{}” from its history ({e}). New versions are still kept; \
                 check that the vault's .quire/history folder can be written.",
                note.stem()
            ));
        }
    }

    fn tell(&mut self, about: &NotePath, text: impl FnOnce() -> String) {
        if self.untold.is_none() && self.told.insert(about.clone()) {
            self.untold = Some(text());
        }
    }

    fn moving(&mut self, from: &NotePath, to: &NotePath, e: &VaultError) {
        if self.untold.is_none() && self.told.insert(to.clone()) {
            self.untold = Some(format!(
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

    const MIN: i64 = 60_000;

    #[test]
    fn snapshots_throttle_dedupe_and_restore() {
        let v = Vault::in_memory(&[("A.md", "v1")]);
        let a = NotePath::new("A.md");
        let t0 = 1_800_000_000_000;
        assert!(v.snapshot(&a, "v1", t0, false).unwrap());
        assert!(!v.snapshot(&a, "v1", t0 + MIN, false).unwrap(), "identical content is skipped");
        assert!(v.snapshot(&a, "v2", t0 + MIN, false).unwrap());
        assert!(v.snapshot(&a, "v3", t0 + 2 * MIN, false).unwrap());
        let h = v.history(&a);
        assert_eq!(h.len(), 2);
        assert_eq!(v.read_snapshot(&h[0]).unwrap(), "v3");
        assert_eq!(v.read_snapshot(&h[1]).unwrap(), "v1");
        assert!(v.snapshot(&a, "v4", t0 + 10 * MIN, false).unwrap());
        assert_eq!(v.history(&a).len(), 3);
        assert!(v.snapshot(&a, "v5", t0 + 10 * MIN + 1, true).unwrap());
        assert_eq!(v.history(&a).len(), 4);
        assert!(v.notes().unwrap().iter().all(|p| !p.as_str().starts_with(".quire")));
    }

    #[test]
    fn an_agent_version_survives_a_human_save_right_after_it() {
        let v = Vault::in_memory(&[("A.md", "v1")]);
        let a = NotePath::new("A.md");
        let t0 = 1_800_000_000_000;
        let prov = serde_json::json!({"format": 1, "actor": {"kind": "agent", "id": "mcp:claude-code"}});
        assert!(v.snapshot(&a, "v1", t0, false).unwrap());
        assert!(v.snapshot(&a, "human edit", t0 + MIN, false).unwrap());
        assert!(v.snapshot_with(&a, "agent edit", t0 + MIN + 10, true, Some(&prov)).unwrap());
        assert!(v.snapshot(&a, "human again", t0 + MIN + 20, false).unwrap());
        assert!(v.snapshot(&a, "human again, more", t0 + MIN + 30, false).unwrap());
        let h = v.history(&a);
        let texts: Vec<String> = h.iter().map(|s| v.read_snapshot(s).unwrap()).collect();
        assert_eq!(texts, ["human again, more", "agent edit", "human edit", "v1"]);
        assert_eq!(v.read_provenance(&h[1]), Some(prov.clone()));
        assert!(h[0].prov_file.is_none() && h[2].prov_file.is_none());
        assert!(v.snapshot_with(&a, "job edit", t0 + MIN + 40, false, Some(&prov)).unwrap());
        assert_eq!(v.history(&a).len(), 5);
    }

    #[test]
    fn provenance_is_pruned_with_its_snapshot_and_orphans_are_removed() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let a = NotePath::new("A.md");
        let now = 1_800_000_000_000;
        let prov = serde_json::json!({"format": 1});
        let old = (now - 100 * DAY) / (7 * DAY) * (7 * DAY) + DAY;
        v.snapshot_with(&a, "old 1", old, true, Some(&prov)).unwrap();
        v.snapshot_with(&a, "old 2", old + HOUR, true, Some(&prov)).unwrap();
        let folder = folder_for(&a);
        v.storage().write_bytes_atomic(&NotePath::new(format!("{folder}/123.prov.json")), b"{}").unwrap();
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
        assert!(h.iter().all(|s| s.prov_file.is_none()));
        assert_eq!(v.read_snapshot(&h[1]).unwrap(), "one");
    }

    #[test]
    fn retention_thins_old_versions() {
        let now = 1_800_000_000_000;
        let times: Vec<i64> = (0..60 * 24 * 6).map(|i| now - i * 10 * MIN).collect();
        let kept = retained(times, now);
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
        let (before, agent, human) = (day + 14 * HOUR + 4 * MIN + 59_000, day + 14 * HOUR + 5 * MIN, day + 14 * HOUR + 30 * MIN);
        v.snapshot(&a, "before", before, true).unwrap();
        v.snapshot_with(&a, "agent", agent, true, Some(&prov)).unwrap();
        v.snapshot(&a, "human", human, true).unwrap();
        for later in [day + DAY + 10 * HOUR, day + 40 * DAY] {
            v.snapshot(&a, &format!("later {later}"), later, true).unwrap();
            let kept: Vec<i64> = v.history(&a).iter().map(|s| s.at_ms).collect();
            assert!(kept.contains(&before) && kept.contains(&agent), "{kept:?}");
        }
        v.snapshot(&a, "much later", day + 200 * DAY, true).unwrap();
        let kept: Vec<i64> = v.history(&a).iter().map(|s| s.at_ms).collect();
        assert!(!kept.contains(&before), "{kept:?}");
    }

    #[test]
    fn a_snapshot_from_the_future_is_never_replaced() {
        let v = Vault::in_memory(&[("A.md", "x")]);
        let a = NotePath::new("A.md");
        let now = 1_800_000_000_000;
        v.snapshot(&a, "old", now - DAY, true).unwrap();
        v.snapshot(&a, "from a clock a day ahead", now + DAY, true).unwrap();
        for (i, t) in ["one", "two", "three"].iter().enumerate() {
            v.snapshot(&a, t, now + i as i64 * 10 * MIN, false).unwrap();
        }
        let texts: Vec<String> = v.history(&a).iter().map(|s| v.read_snapshot(s).unwrap()).collect();
        assert!(texts.contains(&"from a clock a day ahead".to_string()), "{texts:?}");
        assert!(texts.contains(&"one".to_string()) && texts.contains(&"three".to_string()), "{texts:?}");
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
        let v = Vault::new(std::sync::Arc::new(NoRemove(crate::MemFs::new())));
        let a = NotePath::new("A.md");
        let now = 1_800_000_000_000;
        let old = (now - 100 * DAY) / (7 * DAY) * (7 * DAY) + DAY;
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
        let mut t = PruneTrouble::default();
        let (a, ledger) = (NotePath::new("A.md"), NotePath::new(".quire/ledger"));
        t.tell(&a, || "version".into());
        t.tell(&ledger, || "ledger".into());
        assert_eq!(t.untold.take().as_deref(), Some("version"));
        t.tell(&a, || "version again".into());
        t.tell(&ledger, || "ledger".into());
        assert_eq!(t.untold.take().as_deref(), Some("ledger"));
        t.tell(&a, || "version again".into());
        t.tell(&ledger, || "ledger again".into());
        assert_eq!(t.untold.take(), None, "each is told once");
    }

    #[test]
    fn a_rename_whose_history_cant_follow_is_told() {
        let v = Vault::new(std::sync::Arc::new(NoRemove(crate::MemFs::with_files([("A.md", "x")]))));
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
