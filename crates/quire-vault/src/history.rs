// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{Read, Write};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub file: NotePath,
    pub at_ms: i64,
    pub prov_file: Option<NotePath>,
}

const SNAPSHOT_EXT: &str = ".md.gz";
const SEALED_EXT: &str = ".md.gz.qenc";
const PROV_EXT: &str = ".prov.json";
const WRITE_IN_FLIGHT_PREFIX: &str = ".tmp";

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
        let files = self.storage().list_under(&folder_for(note)).unwrap_or_default();
        let provs: std::collections::HashMap<i64, NotePath> =
            files.iter().filter_map(|f| Some((f.file_name().strip_suffix(PROV_EXT)?.parse().ok()?, f.clone()))).collect();
        let mut plain_before_sealed: Vec<(Snapshot, bool)> = files
            .into_iter()
            .filter_map(|f| {
                let SnapshotName { at_ms, sealed } = parse_snapshot_name(f.file_name())?;
                Some((Snapshot { prov_file: provs.get(&at_ms).cloned(), file: f, at_ms }, sealed))
            })
            .collect();
        plain_before_sealed.sort_by_key(|(s, sealed)| (std::cmp::Reverse(s.at_ms), *sealed));
        plain_before_sealed.dedup_by_key(|(s, _)| s.at_ms);
        plain_before_sealed.into_iter().map(|(s, _)| s).collect()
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
                if name.starts_with(WRITE_IN_FLIGHT_PREFIX) {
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
            let replaces_the_newest = !force && prov.is_none() && newest.prov_file.is_none() && (0..TYPING_BURST).contains(&age);
            if replaces_the_newest && hist.len() > 1 {
                self.storage().remove(&newest.file)?;
            }
        }
        let at = hist.first().map_or(now_ms, |n| now_ms.max(n.at_ms + 1));
        let folder = folder_for(note);
        let file = NotePath::new(format!("{folder}/{at}{SNAPSHOT_EXT}"));
        let provenance_would_hold_a_hash_of_a_locked_text = self.locked_folder(note).is_some();
        if let Some(p) = prov.filter(|_| !provenance_would_hold_a_hash_of_a_locked_text) {
            let bytes = serde_json::to_vec(p).map_err(|e| VaultError::Io { path: file.to_string(), source: std::io::Error::other(e) })?;
            self.storage().write_bytes_atomic(&NotePath::new(format!("{folder}/{at}{PROV_EXT}")), &bytes)?;
        }
        self.put_snapshot(note, at, &gzip(content))?;
        if let Err(e) = self.prune_history(note, now_ms) {
            self.history_trouble.lock().unwrap_or_else(std::sync::PoisonError::into_inner).could_not_thin_out(note, &e);
        }
        Ok(true)
    }

    pub fn take_history_trouble(&self) -> Option<String> {
        self.history_trouble.lock().unwrap_or_else(std::sync::PoisonError::into_inner).waiting.take()
    }

    pub fn tell_once(&self, about: &NotePath, text: impl FnOnce() -> String) {
        self.history_trouble.lock().unwrap_or_else(std::sync::PoisonError::into_inner).tell(about, text);
    }

    fn prune_history(&self, note: &NotePath, now_ms: i64) -> Result<()> {
        let hist = self.history(note);
        let keep: std::collections::HashSet<i64> = retained_with_what_an_undo_needs(
            hist.iter().map(|s| Version { at_ms: s.at_ms, has_provenance: s.prov_file.is_some() }).collect(),
            now_ms,
        )
        .into_iter()
        .collect();
        for s in hist.iter().filter(|s| !keep.contains(&s.at_ms)) {
            if let Some(p) = &s.prov_file {
                self.storage().remove(p)?;
            }
            self.storage().remove(&s.file)?;
        }
        let live: std::collections::HashSet<i64> = hist.iter().map(|s| s.at_ms).filter(|t| keep.contains(t)).collect();
        for f in self.storage().list_under(&folder_for(note))? {
            let lost_its_snapshot =
                f.file_name().strip_suffix(PROV_EXT).and_then(|t| t.parse::<i64>().ok()).is_some_and(|t| !live.contains(&t));
            if lost_its_snapshot {
                self.storage().remove(&f)?;
            }
        }
        Ok(())
    }

    pub(crate) fn move_history_or_tell(&self, from: &NotePath, to: &NotePath) {
        if let Err(e) = self.move_history(from, to) {
            self.history_trouble.lock().unwrap_or_else(std::sync::PoisonError::into_inner).could_not_move(from, to, &e);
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
            if f.file_name().starts_with(WRITE_IN_FLIGHT_PREFIX) {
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
pub(crate) struct HistoryTrouble {
    told: std::collections::HashSet<NotePath>,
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
        assert!(h[0].prov_file.is_none() && h[2].prov_file.is_none());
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
        assert!(h.iter().all(|s| s.prov_file.is_none()));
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
