// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use quire_base::time::now_ms;
use quire_text::merge;

use crate::bases::{ATTACHMENT_FINGERPRINT_0_13, Bases, MemoryBases, Print, Stamp};
use crate::crypto::CryptoError;
use crate::keyring::KeySet;
use crate::protocol::{CHAIN, Content, DeviceId, FileId, PushOutcome, RevId, Revision, Sealing, SpaceId};
use crate::transport::{BATCH_BYTES, BATCH_REVISIONS, BatchOutcome, Fork, Transport, TransportError, request_len};

pub trait LocalStore {
    fn list(&self) -> Result<Vec<String>, String>;
    fn read(&self, path: &str) -> Option<String>;
    fn missing(&self, path: &str) -> bool {
        self.read(path).is_none()
    }
    fn unstorable(&self, path: &str, own: Option<&str>) -> Option<String> {
        let _ = (path, own);
        None
    }
    fn counts_as_delete(&self, path: &str) -> bool {
        let _ = path;
        true
    }
    fn is_settings(&self, path: &str) -> bool {
        let _ = path;
        false
    }
    fn write(&mut self, path: &str, text: &str) -> Result<(), String>;
    fn remove(&mut self, path: &str) -> Result<(), String>;
    fn stamp(&self, path: &str) -> Option<Stamp> {
        let _ = path;
        None
    }
    fn read_stamped(&self, path: &str) -> Option<(String, Option<Stamp>)> {
        self.read(path).map(|t| (t, None))
    }
    fn print(&self, path: &str) -> Option<Print> {
        self.print_stamped(path).map(|(p, _)| p)
    }
    fn print_stamped(&self, path: &str) -> Option<(Print, Option<Stamp>)> {
        self.read_stamped(path).map(|(t, s)| (Print::of(&t), s))
    }
    fn actor(&self, path: &str) -> Option<crate::protocol::ActorRef> {
        let _ = path;
        None
    }
    fn incoming(&mut self, content: &Content) {
        let _ = content;
    }
    fn in_scope(&self, path: &str) -> bool {
        let _ = path;
        true
    }
    fn moved_out(&self, base: &Print, skip: &BTreeSet<String>) -> Option<(String, String)> {
        let _ = (base, skip);
        None
    }
    fn held_back(&self, path: &str) -> bool {
        let _ = path;
        false
    }
}

pub fn is_attachment(path: &str) -> bool {
    let ext = std::path::Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default();
    !["md", "markdown", "txt"].iter().any(|t| ext.eq_ignore_ascii_case(t))
}

pub fn fingerprint(path: &str, text: &str) -> String {
    if is_attachment(path) { format!("{ATTACHMENT_FINGERPRINT_0_13}{}", Print::of(text).to_hex()) } else { text.to_string() }
}

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error("couldn't decrypt a revision: {0}")]
    Crypto(#[from] CryptoError),
    #[error("couldn't write {path}: {error}")]
    Local { path: String, error: String },
    #[error("other devices kept changing the same notes; try again")]
    Busy,
    #[error("couldn't keep sync's record of the last synced text of the notes ({0}); sync tries again")]
    Bases(String),
    #[error("couldn't read the vault's folder ({0}), so sync stopped before sending anything; it goes on once the folder can be read")]
    List(String),
    #[error("{}", many_deletes_text(*count, *earlier, *of))]
    ManyDeletes { count: usize, earlier: usize, of: usize, notes: Vec<(FileId, String)> },
    #[error(
        "{} vault settings files are gone from this device's .quire/shared folder. So that they aren't deleted on your other devices by mistake, sync sent nothing",
        notes.len()
    )]
    SettingsDeletes { notes: Vec<(FileId, String)> },
}

fn many_deletes_text(count: usize, earlier: usize, of: usize) -> String {
    let gone = if earlier == 0 {
        format!("{count} of the {of} notes on this device are gone from its folder")
    } else {
        format!("{count} more of the {of} notes on this device are gone from its folder ({earlier} were deleted in the last hour already)")
    };
    format!("{gone}. So that a folder that went missing doesn't delete them on your other devices, sync sent nothing")
}

pub const DELETE_WINDOW_MS: i64 = 60 * 60 * 1000;

pub const MANY_DELETES: usize = 10;

pub const CHUNK: usize = 5000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tracked {
    pub path: String,
    pub synced_path: String,
    pub head: RevId,
    pub head_seq: u64,
    pub base: Print,
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outside: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub absorbed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<KeptCopy>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub up: Vec<RevId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<Stamp>,
}

fn ancestors_of(r: &Revision) -> Vec<RevId> {
    r.parents.first().into_iter().chain(r.chain.iter()).take(CHAIN).cloned().collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptCopy {
    pub path: String,
    pub base: Print,
}

impl Tracked {
    pub const fn held(&self) -> bool {
        !self.outside
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    pub cursor: u64,
    pub files: BTreeMap<FileId, Tracked>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub left: BTreeMap<String, LeftCopy>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skipped: BTreeMap<FileId, Skipped>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deletes_sent: Vec<DeleteMark>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteMark {
    pub at: i64,
    pub held: usize,
    pub sent: usize,
}

pub const MAX_DELETE_MARKS: usize = 64;

pub const MANY_SETTINGS_DELETES: usize = 1;

const fn within_hour(m: &DeleteMark, now: i64) -> bool {
    let clock_was_set_back = m.at > now;
    clock_was_set_back || now - m.at < DELETE_WINDOW_MS
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub path: String,
    pub rev: RevId,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftCopy {
    pub file: FileId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<Print>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub pulled: usize,
    pub pushed: usize,
    pub merged: Vec<String>,
    pub conflict_copies: Vec<String>,
    pub kept_over_delete: Vec<String>,
    pub held_back: Vec<String>,
    pub skipped: Vec<(String, String)>,
    pub notices: Vec<String>,
    pub left: usize,
}

impl Report {
    pub fn add(&mut self, other: Self) {
        let Self { pulled, pushed, merged, conflict_copies, kept_over_delete, held_back, skipped, notices, left } = other;
        self.pulled += pulled;
        self.pushed += pushed;
        self.merged.extend(merged);
        self.conflict_copies.extend(conflict_copies);
        self.kept_over_delete.extend(kept_over_delete);
        self.held_back.extend(held_back);
        self.skipped.extend(skipped);
        self.notices.extend(notices);
        self.left += left;
    }

    pub const fn changed_anything(&self) -> bool {
        self.pulled > 0 || self.pushed > 0
    }

    pub const fn more_to_send(&self) -> bool {
        self.left > 0 && self.pushed > 0
    }

    pub const fn has_news(&self) -> bool {
        !self.conflict_copies.is_empty() || !self.kept_over_delete.is_empty() || !self.skipped.is_empty() || !self.notices.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub rev: RevId,
    pub seq: u64,
    pub at: i64,
    pub device: String,
    pub path: String,
    pub deleted: bool,
    pub text: String,
}

pub struct Engine {
    pub space: SpaceId,
    pub device: DeviceId,
    pub device_name: String,
    keys: KeySet,
    pub state: SyncState,
    pub allowed_deletes: BTreeSet<FileId>,
    bases: Box<dyn Bases>,
    chunk: usize,
    sent_in_pass: usize,
    own_seqs: BTreeSet<u64>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine").field("space", &self.space).field("device", &self.device).finish_non_exhaustive()
    }
}

const MAX_ROUNDS: usize = 16;

fn backoff(round: usize) {
    const FIRST_MS: u64 = 5;
    const DOUBLINGS: usize = 7;
    let cap = FIRST_MS << round.min(DOUBLINGS);
    let jitter = crate::crypto::random_bytes::<2>().map_or(0, |b| u64::from(u16::from_le_bytes(b)));
    std::thread::sleep(std::time::Duration::from_millis(cap / 2 + jitter % (cap / 2 + 1)));
}

impl Engine {
    pub fn new(space: SpaceId, device: DeviceId, device_name: impl Into<String>, keys: impl Into<KeySet>, state: SyncState) -> Self {
        Self {
            space,
            device,
            device_name: device_name.into(),
            keys: keys.into(),
            state,
            allowed_deletes: BTreeSet::new(),
            bases: Box::new(MemoryBases::default()),
            chunk: CHUNK,
            sent_in_pass: 0,
            own_seqs: BTreeSet::new(),
        }
    }

    #[must_use]
    pub const fn with_chunk(mut self, n: usize) -> Self {
        self.chunk = if n == 0 { 1 } else { n };
        self
    }

    #[must_use]
    pub fn with_bases(mut self, bases: Box<dyn Bases>) -> Self {
        self.bases = bases;
        self
    }

    pub fn bases(&self) -> &dyn Bases {
        &*self.bases
    }

    pub fn bases_mut(&mut self) -> &mut dyn Bases {
        &mut *self.bases
    }

    pub fn take_bases(&mut self) -> Box<dyn Bases> {
        std::mem::replace(&mut self.bases, Box::new(MemoryBases::default()))
    }

    fn remember(&mut self, path: &str, text: &str) -> Result<Print, SyncError> {
        let p = Print::of(text);
        if !is_attachment(path) {
            self.bases.put(p, text).map_err(SyncError::Bases)?;
        }
        Ok(p)
    }

    fn base_text(&self, p: &Print) -> Result<Option<String>, SyncError> {
        self.bases.get(p).map_err(SyncError::Bases)
    }

    pub fn set_keys(&mut self, keys: KeySet) {
        self.keys = keys;
    }

    pub const fn keys(&self) -> &KeySet {
        &self.keys
    }

    fn open(&self, server: &dyn Transport, r: &Revision) -> Result<Content, CryptoError> {
        Content::open_set(&self.keys, &self.space, r, server.sealing() != Sealing::Plain)
    }

    pub fn sync(&mut self, local: &mut dyn LocalStore, server: &dyn Transport, today: &str) -> Result<Report, SyncError> {
        local.list().map_err(SyncError::List)?;
        server.begin_pass();
        self.sent_in_pass = 0;
        self.own_seqs.clear();
        self.rescope(&*local);
        let res = self.clear_left(local, server).and_then(|()| self.rounds(local, server, today));
        for t in self.state.files.values_mut() {
            if !local.in_scope(&t.path) {
                t.outside = true;
            }
        }
        if res.is_ok() {
            self.state.left.retain(|p, _| !local.in_scope(p));
        }
        res
    }

    fn rounds(&mut self, local: &mut dyn LocalStore, server: &dyn Transport, today: &str) -> Result<Report, SyncError> {
        let mut report = Report::default();
        for round in 0..MAX_ROUNDS {
            if round > 0 {
                backoff(round);
            }
            self.pull(local, server, today, &mut report)?;
            if self.push(&*local, server, &mut report)? {
                return Ok(report);
            }
        }
        Err(SyncError::Busy)
    }

    fn rescope(&mut self, local: &dyn LocalStore) {
        let mut widened = false;
        for (id, t) in &mut self.state.files {
            let rejoin = t.outside && t.kept.as_ref().is_some_and(|k| local.in_scope(&k.path) && local.read(&k.path).is_some());
            if let Some(k) = t.kept.clone().filter(|_| rejoin) {
                t.path = k.path;
                t.base = k.base;
                t.disk = None;
                t.deleted = false;
                t.outside = false;
                widened = true;
            } else if !t.outside && t.kept.is_some() {
                widened = true;
            } else if !local.in_scope(&t.path) {
                if !t.outside && !t.deleted && !is_attachment(&t.path) {
                    t.kept = Some(KeptCopy { path: t.path.clone(), base: t.base });
                }
                t.outside = true;
            } else if t.outside {
                if t.deleted {
                    t.outside = false;
                    let base = t.kept.take().filter(|k| k.path == t.path).map(|k| k.base);
                    self.state.left.insert(t.path.clone(), LeftCopy { file: id.clone(), base });
                } else {
                    widened = true;
                }
            }
        }
        if widened {
            self.state.cursor = 0;
        }
    }

    fn clear_left(&mut self, local: &mut dyn LocalStore, server: &dyn Transport) -> Result<(), SyncError> {
        let due: Vec<(String, FileId)> =
            self.state.left.iter().filter(|(p, _)| local.in_scope(p)).map(|(p, l)| (p.clone(), l.file.clone())).collect();
        for (path, file) in due {
            let a_note_lives_there = self.state.files.iter().any(|(id, t)| !t.deleted && t.path == path && (t.held() || *id == file));
            if a_note_lives_there || local.read(&path).is_none() {
                self.state.left.remove(&path);
            } else if self.is_version_of(local, server, &path, &file) {
                remove(local, &path)?;
                self.state.left.remove(&path);
            }
        }
        Ok(())
    }

    fn arriving(
        &mut self,
        local: &mut dyn LocalStore,
        server: &dyn Transport,
        path: &str,
        file: &FileId,
        c: &Content,
        report: &mut Report,
    ) -> Result<String, SyncError> {
        if let Some(m) = self.merge_left(&*local, path, file, &c.text)? {
            report.merged.push(path.to_string());
            return Ok(m);
        }
        if local.read(path).is_some_and(|h| h != c.text) && !self.is_version_of(&*local, server, path, file) {
            self.protect_unsynced(local, path, &c.text)?;
        }
        Ok(c.text.clone())
    }

    fn merge_left(&mut self, local: &dyn LocalStore, path: &str, file: &FileId, incoming: &str) -> Result<Option<String>, SyncError> {
        let Some(base) = self.state.left.get(path).filter(|l| l.file == *file && !is_attachment(path)).and_then(|l| l.base) else {
            return Ok(None);
        };
        let Some(base) = self.base_text(&base)? else { return Ok(None) };
        let Some(mine) = local.read(path) else { return Ok(None) };
        let m = merge::merge3(&base, &mine, incoming);
        Ok(m.is_clean().then(|| {
            self.state.left.remove(path);
            m.text
        }))
    }

    fn is_version_of(&self, local: &dyn LocalStore, server: &dyn Transport, path: &str, file: &FileId) -> bool {
        let Some(here) = local.read(path).filter(|h| !h.trim().is_empty()) else { return false };
        let print = Print::of(&here);
        if self.state.files.get(file).is_some_and(|t| !t.deleted && t.base == print) {
            return true;
        }
        server.history(file).is_ok_and(|revs| revs.iter().any(|r| self.open(server, r).is_ok_and(|c| !c.deleted && c.text == here)))
    }

    fn waiting(local: &dyn LocalStore, t: &Tracked) -> bool {
        t.outside && local.in_scope(&t.path)
    }

    const fn rejoining(t: &Tracked) -> bool {
        !t.outside && t.kept.is_some()
    }

    fn pull(&mut self, local: &mut dyn LocalStore, server: &dyn Transport, today: &str, report: &mut Report) -> Result<(), SyncError> {
        let revs = server.pull(self.state.cursor)?;
        let mut latest: std::collections::HashMap<&FileId, usize> = std::collections::HashMap::new();
        for (i, r) in revs.iter().enumerate() {
            if self.state.files.get(&r.file).is_none_or(|t| Self::waiting(&*local, t) || Self::rejoining(t)) {
                latest.insert(&r.file, i);
            }
        }
        let latest: std::collections::HashMap<FileId, usize> = latest.into_iter().map(|(f, i)| (f.clone(), i)).collect();
        let mut opened: std::collections::HashMap<usize, Content> = std::collections::HashMap::new();
        let with_earlier_revisions: BTreeSet<&FileId> =
            revs.iter().enumerate().filter(|(i, r)| latest.get(&r.file).is_some_and(|l| l != i)).map(|(_, r)| &r.file).collect();
        for (i, r) in revs.iter().enumerate() {
            if with_earlier_revisions.contains(&r.file) {
                opened.insert(i, self.open(server, r)?);
            }
        }
        let mut old_copies: Vec<(String, Print)> = Vec::new();
        #[expect(clippy::iter_over_hash_type, reason = "sorted below")]
        for (i, c) in &opened {
            let last = &opened[&latest[&revs[*i].file]];
            if latest[&revs[*i].file] != *i && !c.deleted && (last.deleted || last.path != c.path) && local.in_scope(&c.path) {
                old_copies.push((c.path.clone(), Print::of(&c.text)));
            }
        }
        old_copies.sort();
        old_copies.dedup();
        for (path, print) in old_copies {
            let lives = self.state.files.values().any(|t| !t.deleted && t.held() && t.path == path);
            if !lives
                && local.unstorable(&path, None).is_none()
                && local.read(&path).is_some_and(|h| !h.trim().is_empty() && Print::of(&h) == print)
            {
                remove(local, &path)?;
            }
        }
        for (i, r) in revs.into_iter().enumerate() {
            let wanted = match self.state.files.get(&r.file) {
                None => latest.get(&r.file) == Some(&i),
                Some(t) if Self::waiting(&*local, t) || Self::rejoining(t) => {
                    latest.get(&r.file) == Some(&i) && (t.head == r.rev || t.head_seq < r.seq)
                }
                Some(t) => t.head_seq < r.seq && t.head != r.rev,
            };
            if wanted {
                let c = match opened.remove(&i) {
                    Some(c) => c,
                    None => self.open(server, &r)?,
                };
                self.apply_or_skip(local, server, &r, &c, today, report)?;
            }
            self.state.cursor = self.state.cursor.max(r.seq);
        }
        self.retry_skipped(local, server, today, report)
    }

    fn apply_or_skip(
        &mut self,
        local: &mut dyn LocalStore,
        server: &dyn Transport,
        r: &Revision,
        c: &Content,
        today: &str,
        report: &mut Report,
    ) -> Result<(), SyncError> {
        let own = self.state.files.get(&r.file).filter(|t| !t.deleted && t.held()).map(|t| t.path.clone());
        if !c.deleted
            && local.in_scope(&c.path)
            && let Some(why) = local.unstorable(&c.path, own.as_deref())
        {
            self.skip(r, c, why, report);
            return Ok(());
        }
        match self.apply(local, server, r, c, today, report) {
            Ok(()) => {}
            Err(e @ SyncError::Local { .. }) => {
                let why = local
                    .unstorable(&c.path, own.as_deref())
                    .or_else(|| own.as_deref().filter(|o| *o != c.path).and_then(|o| local.unstorable(o, Some(o))));
                let Some(why) = why else { return Err(e) };
                self.skip(r, c, why, report);
                return Ok(());
            }
            Err(e) => return Err(e),
        }
        self.state.skipped.remove(&r.file);
        report.pulled += 1;
        Ok(())
    }

    fn skip(&mut self, r: &Revision, c: &Content, why: String, report: &mut Report) {
        let told = self.state.skipped.get(&r.file).is_some_and(|s| s.path == c.path && s.why == why);
        if !told {
            report.skipped.push((c.path.clone(), why.clone()));
        }
        self.state.skipped.insert(r.file.clone(), Skipped { path: c.path.clone(), rev: r.rev.clone(), why });
    }

    fn retry_skipped(
        &mut self,
        local: &mut dyn LocalStore,
        server: &dyn Transport,
        today: &str,
        report: &mut Report,
    ) -> Result<(), SyncError> {
        let due: Vec<(FileId, Skipped)> = self
            .state
            .skipped
            .iter()
            .filter(|(id, s)| {
                let own = self.state.files.get(*id).filter(|t| !t.deleted && t.held()).map(|t| t.path.as_str());
                !local.in_scope(&s.path) || local.unstorable(&s.path, own).is_none()
            })
            .map(|(id, s)| (id.clone(), s.clone()))
            .collect();
        for (file, s) in due {
            if !local.in_scope(&s.path) {
                self.state.skipped.remove(&file);
                continue;
            }
            let Some(r) = server.history(&file).ok().and_then(|h| h.into_iter().find(|r| r.rev == s.rev)) else { continue };
            let c = self.open(server, &r)?;
            self.apply_or_skip(local, server, &r, &c, today, report)?;
        }
        Ok(())
    }

    fn apply(
        &mut self,
        local: &mut dyn LocalStore,
        server: &dyn Transport,
        r: &Revision,
        c: &Content,
        today: &str,
        report: &mut Report,
    ) -> Result<(), SyncError> {
        local.incoming(c);
        let fetched_into_a_grown_selection = self.state.files.get(&r.file).filter(|t| Self::waiting(&*local, t)).map(|t| t.kept.clone());
        let t = match (fetched_into_a_grown_selection, self.state.files.get(&r.file)) {
            (Some(kept), _) => return self.apply_unseen(local, server, r, c, kept, report),
            (None, None) => return self.apply_unseen(local, server, r, c, None, report),
            (None, Some(t)) => t.clone(),
        };
        let ancestor = self.ancestor(server, r, &t)?;
        if !local.in_scope(&t.path) {
            return self.apply_outside_selection(local, server, r, c, &t, report);
        }
        let path_is_another_notes_now = t.deleted && self.held_by_other(&t.path, &r.file);
        let here = if path_is_another_notes_now { None } else { local.read(&t.path) };
        let same_text_already = here.as_deref().is_some_and(|h| h == c.text);
        if ancestor.text == AncestorText::Unknown && !c.deleted && local.in_scope(&c.path) && same_text_already {
            return self.track_at(r, c, &t.path, None);
        }
        let changed_here = match (&here, ancestor.deleted) {
            (None, was_deleted) => !was_deleted,
            (Some(_), true) => true,
            (Some(text), false) => Print::of(text) != ancestor.print,
        };
        if !c.deleted && !local.in_scope(&c.path) {
            let mine = here.as_deref().filter(|_| changed_here);
            return self.apply_moved_out_of_selection(local, server, r, c, &t, mine, &ancestor, report);
        }
        if !changed_here {
            return self.apply_over_unchanged(local, r, c, &t, here.is_some());
        }
        match (here, c.deleted) {
            (Some(_edited_here), true) => {
                report.kept_over_delete.push(t.path.clone());
                self.track_keep_local(r, &t.path, true)
            }
            (None, false) => {
                let to = self.claim_path(local, &c.path, &r.file)?;
                self.protect_unsynced(local, &to, &c.text)?;
                write(local, &to, &c.text)?;
                report.kept_over_delete.push(to.clone());
                let disk = stamp_written(&*local, &to);
                self.track_at(r, c, &to, disk)
            }
            (None, true) => self.track_at(r, c, &t.path, None),
            (Some(mine), false) => self.apply_edited_on_both_sides(local, r, c, &t, &mine, &ancestor, today, report),
        }
    }

    fn ancestor(&self, server: &dyn Transport, r: &Revision, t: &Tracked) -> Result<Ancestor, SyncError> {
        let builds_on_ours = r.parents.first() == Some(&t.head) || Self::rejoining(t);
        let fork = if builds_on_ours { Fork::Builds } else { server.fork(&r.file, &t.head, r) };
        Ok(match fork {
            Fork::Builds => Ancestor { print: t.base, deleted: t.deleted, text: AncestorText::LastSynced },
            Fork::Base(shared) => {
                let shared = self.open(server, &shared)?;
                Ancestor { print: Print::of(&shared.text), deleted: shared.deleted, text: AncestorText::Shared(shared.text) }
            }
            Fork::Unknown => Ancestor { print: Print::of(""), deleted: true, text: AncestorText::Unknown },
        })
    }

    fn merged(&self, t: &Tracked, ancestor: &Ancestor, mine: &str, theirs: &str) -> Result<Option<String>, SyncError> {
        if ancestor.deleted || is_attachment(&t.path) {
            return Ok(None);
        }
        let base = match &ancestor.text {
            AncestorText::Unknown => None,
            AncestorText::Shared(text) => Some(text.clone()),
            AncestorText::LastSynced => self.base_text(&ancestor.print)?,
        };
        Ok(base.map(|base| merge::merge3(&base, mine, theirs)).filter(merge::MergeResult::is_clean).map(|m| m.text))
    }

    fn apply_unseen(
        &mut self,
        local: &mut dyn LocalStore,
        server: &dyn Transport,
        r: &Revision,
        c: &Content,
        kept: Option<KeptCopy>,
        report: &mut Report,
    ) -> Result<(), SyncError> {
        let (path, disk) = if !c.deleted && local.in_scope(&c.path) {
            if self.same_note_as_holder(local, r, c)? {
                return Ok(());
            }
            let path = self.claim_path(local, &c.path, &r.file)?;
            let disk = self.write_arriving(local, server, &path, r, c, report)?;
            (path, disk)
        } else {
            (c.path.clone(), None)
        };
        self.track_at(r, c, &path, disk)?;
        let still_out_of_reach = !local.in_scope(&path);
        if let Some(kept) = kept.filter(|_| still_out_of_reach)
            && let Some(t) = self.state.files.get_mut(&r.file)
        {
            t.kept = Some(kept);
        }
        Ok(())
    }

    fn write_arriving(
        &mut self,
        local: &mut dyn LocalStore,
        server: &dyn Transport,
        path: &str,
        r: &Revision,
        c: &Content,
        report: &mut Report,
    ) -> Result<Option<Stamp>, SyncError> {
        let text = self.arriving(local, server, path, &r.file, c, report)?;
        write(local, path, &text)?;
        Ok(if text == c.text { stamp_written(&*local, path) } else { None })
    }

    fn apply_outside_selection(
        &mut self,
        local: &mut dyn LocalStore,
        server: &dyn Transport,
        r: &Revision,
        c: &Content,
        t: &Tracked,
        report: &mut Report,
    ) -> Result<(), SyncError> {
        if c.path != t.path {
            let base = t.kept.as_ref().filter(|k| k.path == t.path).map(|k| k.base);
            self.state.left.insert(t.path.clone(), LeftCopy { file: r.file.clone(), base });
        }
        let kept = t.kept.clone();
        let moved_into_selection = !c.deleted && local.in_scope(&c.path);
        if moved_into_selection {
            let to = self.claim_path(local, &c.path, &r.file)?;
            if let Some(k) = kept {
                self.state.left.insert(k.path, LeftCopy { file: r.file.clone(), base: Some(k.base) });
            }
            let disk = self.write_arriving(local, server, &to, r, c, report)?;
            return self.track_at(r, c, &to, disk);
        }
        self.track_at(r, c, &c.path, None)?;
        if let Some(t) = self.state.files.get_mut(&r.file) {
            t.outside = true;
            t.kept = kept;
        }
        Ok(())
    }

    #[expect(clippy::too_many_arguments, reason = "one case of `apply`, with what it worked out")]
    fn apply_moved_out_of_selection(
        &mut self,
        local: &mut dyn LocalStore,
        server: &dyn Transport,
        r: &Revision,
        c: &Content,
        t: &Tracked,
        changed_here: Option<&str>,
        ancestor: &Ancestor,
        report: &mut Report,
    ) -> Result<(), SyncError> {
        if let Some(mine) = changed_here {
            if let Some(merged) = self.merged(t, ancestor, mine, &c.text)? {
                let content = unsealed(c.path.clone(), merged, local.actor(&t.path));
                let sent_before_another_change = self.push_one(server, &r.file, Some(&r.rev), &content, None, report)?;
                if sent_before_another_change {
                    remove(local, &t.path)?;
                    report.merged.push(c.path.clone());
                }
                return Ok(());
            }
            report.conflict_copies.push(t.path.clone());
        } else {
            remove(local, &t.path)?;
        }
        self.track_at(r, c, &c.path, None)
    }

    fn apply_over_unchanged(
        &mut self,
        local: &mut dyn LocalStore,
        r: &Revision,
        c: &Content,
        t: &Tracked,
        is_here: bool,
    ) -> Result<(), SyncError> {
        let to = if c.deleted { t.path.clone() } else { self.claim_path(local, &c.path, &r.file)? };
        if (t.path != to || c.deleted) && is_here {
            remove(local, &t.path)?;
        }
        let disk = if c.deleted {
            None
        } else {
            self.protect_unsynced(local, &to, &c.text)?;
            write(local, &to, &c.text)?;
            stamp_written(&*local, &to)
        };
        self.track_at(r, c, &to, disk)
    }

    #[expect(clippy::too_many_arguments, reason = "one case of `apply`, with what it worked out")]
    fn apply_edited_on_both_sides(
        &mut self,
        local: &mut dyn LocalStore,
        r: &Revision,
        c: &Content,
        t: &Tracked,
        mine: &str,
        ancestor: &Ancestor,
        today: &str,
        report: &mut Report,
    ) -> Result<(), SyncError> {
        let to = self.claim_path(local, &c.path, &r.file)?;
        if t.path != to {
            remove(local, &t.path)?;
            self.protect_unsynced(local, &to, mine)?;
        }
        let merged = self.merged(t, ancestor, mine, &c.text)?.filter(|_| !is_attachment(&to));
        let mut disk = None;
        if let Some(merged) = merged {
            write(local, &to, &merged)?;
            report.merged.push(to.clone());
        } else if ancestor.ours_lost_the_tie() {
            write(local, &to, &c.text)?;
            disk = stamp_written(&*local, &to);
            let ours_beside_it = self.conflict_copy_path(local, &to, &self.device_name, today);
            write(local, &ours_beside_it, mine)?;
            report.conflict_copies.push(ours_beside_it);
        } else {
            write(local, &to, mine)?;
            let theirs_beside_it = self.conflict_copy_path(local, &to, &c.from, today);
            write(local, &theirs_beside_it, &c.text)?;
            report.conflict_copies.push(theirs_beside_it);
        }
        self.track_at(r, c, &to, disk)
    }

    pub fn history(&self, server: &dyn Transport, path: &str) -> Result<Vec<Version>, SyncError> {
        let Some((file, _)) = self.state.files.iter().find(|(_, t)| t.path == path || t.synced_path == path) else {
            return Ok(Vec::new());
        };
        let mut out: Vec<Version> = server
            .history(file)?
            .into_iter()
            .map(|r| {
                let c = self.open(server, &r)?;
                Ok(Version { rev: r.rev, seq: r.seq, at: c.at, device: c.from, path: c.path, deleted: c.deleted, text: c.text })
            })
            .collect::<Result<_, CryptoError>>()?;
        out.sort_by(|a, b| (a.seq, a.at).cmp(&(b.seq, b.at)).then_with(|| a.rev.cmp(&b.rev)));
        Ok(out)
    }

    fn is_tracked_path(&self, path: &str) -> bool {
        self.state.files.values().any(|t| !t.deleted && t.path == path)
    }

    fn held_by_other(&self, path: &str, file: &FileId) -> bool {
        self.state.files.iter().any(|(id, t)| id != file && !t.deleted && t.held() && t.path == path)
    }

    fn same_note_as_holder(&mut self, local: &dyn LocalStore, r: &Revision, c: &Content) -> Result<bool, SyncError> {
        let Some(holder) =
            self.state.files.iter().find(|(id, t)| **id != r.file && !t.deleted && t.held() && t.path == c.path).map(|(id, _)| id.clone())
        else {
            return Ok(false);
        };
        if local.read(&c.path).is_none_or(|x| x != c.text) {
            return Ok(false);
        }
        self.track_at(r, c, &c.path, None)?;
        let loser = if r.file < holder { holder } else { r.file.clone() };
        if let Some(t) = self.state.files.get_mut(&loser) {
            t.deleted = true;
            t.absorbed = true;
        }
        Ok(true)
    }

    fn claim_path(&mut self, local: &mut dyn LocalStore, wanted: &str, file: &FileId) -> Result<String, SyncError> {
        let holder =
            self.state.files.iter().find(|(id, t)| *id != file && !t.deleted && t.held() && t.path == wanted).map(|(id, _)| id.clone());
        let Some(holder) = holder.filter(|h| file < h) else { return Ok(self.free_path(local, wanted, file)) };
        let aside = self.free_name_beside(&*local, wanted, "moved");
        if let Some(text) = local.read(wanted) {
            write(local, &aside, &text)?;
            remove(local, wanted)?;
        }
        if let Some(t) = self.state.files.get_mut(&holder) {
            t.path = aside;
        }
        Ok(wanted.to_string())
    }

    fn free_name_beside(&self, local: &dyn LocalStore, path: &str, when_all_numbers_are_taken: &str) -> String {
        numbered_names(path).find(|p| local.read(p).is_none() && !self.is_tracked_path(p)).unwrap_or_else(|| {
            let (stem, ext) = split_ext(path);
            format!("{stem} ({when_all_numbers_are_taken}){ext}")
        })
    }

    fn free_path(&self, local: &dyn LocalStore, wanted: &str, file: &FileId) -> String {
        let taken = |p: &str| self.state.files.iter().any(|(id, t)| id != file && !t.deleted && t.path == p);
        if !taken(wanted) {
            return wanted.to_string();
        }
        numbered_names(wanted).find(|p| !taken(p) && local.read(p).is_none()).unwrap_or_else(|| wanted.to_string())
    }

    fn protect_unsynced(&self, local: &mut dyn LocalStore, path: &str, text: &str) -> Result<(), SyncError> {
        let tracked = self.state.files.values().any(|t| t.path == path && t.held());
        let Some(existing) = local.read(path).filter(|e| e != text && !tracked) else { return Ok(()) };
        let aside = self.free_name_beside(&*local, path, "unsynced");
        write(local, &aside, &existing)
    }

    fn track_at(&mut self, r: &Revision, c: &Content, path: &str, disk: Option<Stamp>) -> Result<(), SyncError> {
        let base = self.remember(&c.path, &c.text)?;
        self.state.files.insert(
            r.file.clone(),
            Tracked {
                path: path.to_string(),
                synced_path: c.path.clone(),
                head: r.rev.clone(),
                head_seq: r.seq,
                base,
                deleted: c.deleted,
                outside: false,
                absorbed: false,
                kept: None,
                up: ancestors_of(r),
                disk,
            },
        );
        Ok(())
    }

    fn track_keep_local(&mut self, r: &Revision, path: &str, deleted: bool) -> Result<(), SyncError> {
        let base = self.remember(path, "")?;
        self.state.files.insert(
            r.file.clone(),
            Tracked {
                path: path.to_string(),
                synced_path: path.to_string(),
                head: r.rev.clone(),
                head_seq: r.seq,
                base,
                deleted,
                outside: false,
                absorbed: false,
                kept: None,
                up: ancestors_of(r),
                disk: None,
            },
        );
        Ok(())
    }

    fn conflict_copy_path(&self, local: &dyn LocalStore, path: &str, from: &str, today: &str) -> String {
        let (stem, ext) = split_ext(path);
        let from = if from.trim().is_empty() { "another device" } else { from.trim() };
        let device: String = from
            .chars()
            .map(|c| if c.is_control() || ['/', '\\', ':', '*', '?', '"', '<', '>', '|'].contains(&c) { '-' } else { c })
            .collect();
        let mut n = 1;
        loop {
            let suffix = if n == 1 { String::new() } else { format!(" {n}") };
            let p = format!("{stem} (conflict from {device} {today}{suffix}){ext}");
            if local.read(&p).is_none() && !self.is_tracked_path(&p) {
                return p;
            }
            n += 1;
        }
    }

    fn push(&mut self, local: &dyn LocalStore, server: &dyn Transport, report: &mut Report) -> Result<bool, SyncError> {
        let present: BTreeSet<String> = local.list().map_err(SyncError::List)?.into_iter().collect();
        let mut untracked: Vec<String> = {
            let tracked: std::collections::HashSet<&str> = self.state.files.values().map(|t| t.path.as_str()).collect();
            present.iter().filter(|p| !tracked.contains(p.as_str())).cloned().collect()
        };
        let mut live_paths: Option<BTreeSet<String>> = None;
        let mut known_paths: Option<BTreeSet<String>> = None;

        let mut plan: Vec<(FileId, RevId, Content, Option<Stamp>)> = Vec::new();
        let room = self.chunk.saturating_sub(self.sent_in_pass);
        let (mut changes_kept, mut deferred) = (0usize, 0usize);
        let mut held = 0usize;
        let mut counted: Vec<(FileId, String)> = Vec::new();
        let mut settings: Vec<(FileId, String)> = Vec::new();
        let ids: Vec<FileId> = self.state.files.keys().cloned().collect();
        for id in ids {
            let t = &self.state.files[&id];
            let newer_revision_not_stored_here = self.state.skipped.contains_key(&id);
            if t.outside || !local.in_scope(&t.path) || Self::rejoining(t) || newer_revision_not_stored_here {
                continue;
            }
            let listed = present.contains(&t.path);
            if !t.absorbed && !t.deleted {
                held += 1;
                let unchanged = t.disk.is_some() && t.path == t.synced_path && listed && local.stamp(&t.path) == t.disk;
                if unchanged {
                    continue;
                }
            }
            let t = t.clone();
            if t.absorbed {
                plan.push((id, t.head, tombstone(t.path), None));
                continue;
            }
            let here = if !listed {
                None
            } else if is_attachment(&t.path) {
                local.print_stamped(&t.path).map(|(p, s)| (p, s, None))
            } else {
                local.read_stamped(&t.path).map(|(x, s)| (Print::of(&x), s, Some(x)))
            };
            let full = |p: &str, x: Option<String>, s: Option<Stamp>| x.map(|x| (x, s)).or_else(|| local.read_stamped(p));
            let path_is_a_live_notes = t.deleted
                && here.is_some()
                && live_paths
                    .get_or_insert_with(|| self.state.files.values().filter(|t| !t.deleted).map(|t| t.path.clone()).collect())
                    .contains(&t.path);
            let (content, stamp) = match (here, t.deleted) {
                (Some(_), true) if path_is_a_live_notes => continue,
                (Some((_, s, x)), true) => {
                    let Some((x, s)) = full(&t.path, x, s) else { continue };
                    (unsealed(t.path.clone(), x, local.actor(&t.path)), s)
                }
                (Some((p, s, x)), false) if p != t.base || t.path != t.synced_path => {
                    let Some((x, s)) = full(&t.path, x, s) else { continue };
                    (unsealed(t.path.clone(), x, local.actor(&t.path)), s)
                }
                (Some((_, s, _)), false) => {
                    if s.is_some()
                        && let Some(t) = self.state.files.get_mut(&id)
                    {
                        t.disk = s;
                    }
                    continue;
                }
                (None, true) => continue,
                (None, false) if local.held_back(&t.path) => {
                    report.held_back.push(t.path);
                    continue;
                }
                (None, false) => {
                    if let Some(i) = untracked.iter().position(|p| local.print(p) == Some(t.base)) {
                        let to = untracked.remove(i);
                        let Some((text, s)) = local.read_stamped(&to) else { continue };
                        (unsealed(to.clone(), text, local.actor(&to)), s)
                    } else if let Some((to, text)) = (t.base != Print::of(""))
                        .then(|| {
                            let known = known_paths.get_or_insert_with(|| self.state.files.values().map(|t| t.path.clone()).collect());
                            local.moved_out(&t.base, known).filter(|(to, text)| !known.contains(to) && !text.trim().is_empty())
                        })
                        .flatten()
                    {
                        known_paths.get_or_insert_with(BTreeSet::new).insert(to.clone());
                        (unsealed(to, text, None), None)
                    } else if let Some(why) = local.unstorable(&t.path, Some(&t.path)) {
                        report.skipped.push((t.path.clone(), why.clone()));
                        self.state.skipped.insert(id.clone(), Skipped { path: t.path.clone(), rev: t.head.clone(), why });
                        continue;
                    } else if local.missing(&t.path) {
                        if local.counts_as_delete(&t.path) {
                            counted.push((id.clone(), t.path.clone()));
                        } else if local.is_settings(&t.path) {
                            settings.push((id.clone(), t.path.clone()));
                        }
                        (tombstone(t.path.clone()), None)
                    } else {
                        continue;
                    }
                }
            };
            if !content.deleted {
                if changes_kept >= room {
                    deferred += 1;
                    continue;
                }
                changes_kept += 1;
            }
            plan.push((id, t.head, content, stamp));
        }
        if settings.len() > MANY_SETTINGS_DELETES && !settings.iter().all(|(id, _)| self.allowed_deletes.contains(id)) {
            return Err(SyncError::SettingsDeletes { notes: settings });
        }

        let counting: BTreeSet<FileId> = counted.iter().map(|(id, _)| id.clone()).collect();
        let mark = if counted.is_empty() { None } else { self.count_deletes(counted, held, now_ms())? };
        let mut jobs: Vec<Job> = Vec::new();
        let (deletes, changes): (Vec<_>, Vec<_>) = plan.into_iter().partition(|(_, _, c, _)| c.deleted);
        for (id, head, content, stamp) in deletes.into_iter().chain(changes) {
            let counted = counting.contains(&id);
            jobs.push(Job::Planned(Box::new(Planned { id, parent: Some(head), content, stamp, counted })));
        }
        jobs.extend(untracked.into_iter().map(Job::New));
        let done = self.send(local, server, jobs, room, mark, report)?;
        report.left += deferred;
        Ok(done)
    }

    fn count_deletes(&mut self, notes: Vec<(FileId, String)>, held: usize, now: i64) -> Result<Option<usize>, SyncError> {
        self.state.deletes_sent.retain(|m| within_hour(m, now));
        let earlier: usize = self.state.deletes_sent.iter().map(|m| m.sent).sum();
        let of = self.state.deletes_sent.iter().map(|m| m.held).fold(held, usize::max);
        let total = earlier + notes.len();
        let looks_like_a_vanished_folder = total > MANY_DELETES && total * 2 > of;
        if looks_like_a_vanished_folder {
            let person_allowed_them_all = notes.iter().all(|(id, _)| self.allowed_deletes.contains(id));
            if !person_allowed_them_all {
                return Err(SyncError::ManyDeletes { count: notes.len(), earlier, of, notes });
            }
            self.state.deletes_sent.clear();
            return Ok(None);
        }
        if self.state.deletes_sent.len() >= MAX_DELETE_MARKS {
            let (a, b) = (self.state.deletes_sent.remove(0), self.state.deletes_sent[0]);
            self.state.deletes_sent[0] = DeleteMark { at: a.at.max(b.at), held: a.held.max(b.held), sent: a.sent + b.sent };
        }
        self.state.deletes_sent.push(DeleteMark { at: now, held, sent: 0 });
        Ok(Some(self.state.deletes_sent.len() - 1))
    }

    fn send(
        &mut self,
        local: &dyn LocalStore,
        server: &dyn Transport,
        jobs: Vec<Job>,
        mut room: usize,
        mark: Option<usize>,
        report: &mut Report,
    ) -> Result<bool, SyncError> {
        let mut jobs = jobs.into_iter().peekable();
        report.left = 0;
        let mut built_not_sent: std::collections::VecDeque<Item> = std::collections::VecDeque::new();
        let mut conflict = false;
        loop {
            let how = server.sealing();
            let mut batch: Vec<Item> = Vec::new();
            let mut bytes = 0;
            while batch.len() < BATCH_REVISIONS {
                let item = match built_not_sent.pop_front() {
                    Some(i) if i.how != how => self.reseal(how, &i)?,
                    Some(i) => i,
                    None => {
                        if room == 0 && jobs.peek().is_some_and(|j| !j.is_delete()) {
                            break;
                        }
                        let Some(job) = jobs.next() else { break };
                        let delete = job.is_delete();
                        let Some(i) = self.build(local, how, job)? else { continue };
                        if !delete {
                            room -= 1;
                        }
                        i
                    }
                };
                let size = request_len(&item.r);
                if size > BATCH_BYTES {
                    conflict |= !self.send_alone(local, server, how, item, mark, report)?;
                    continue;
                }
                if !batch.is_empty() && bytes + size > BATCH_BYTES {
                    built_not_sent.push_front(item);
                    break;
                }
                bytes += size;
                batch.push(item);
            }
            if batch.is_empty() {
                report.left = jobs.filter(|j| !j.is_delete()).count();
                return Ok(!conflict);
            }
            let sent = batch.len();
            let (revs, rest): (Vec<Revision>, Vec<Built>) = batch.into_iter().map(Item::lend).unzip();
            let reply = server.push_batch(&revs);
            let short = reply.outcomes.len() < sent && reply.error.is_none();
            for ((r, rest), outcome) in revs.into_iter().zip(rest).zip(reply.outcomes) {
                let item = rest.with(r);
                match outcome {
                    BatchOutcome::Accepted { seq } => self.accepted(local, server, &item, seq, mark, report)?,
                    BatchOutcome::Conflict => conflict = true,
                    BatchOutcome::LostParent if !item.r.parents.is_empty() => {
                        built_not_sent.push_back(self.as_first(how, item)?);
                    }
                    BatchOutcome::LostParent => {
                        return Err(SyncError::Transport(TransportError::Refused(crate::transport::LOST_PARENT.into())));
                    }
                }
            }
            if let Some(e) = reply.error {
                return Err(e.into());
            }
            if short {
                return Err(SyncError::Transport(TransportError::Refused("the server answered fewer revisions than it was sent".into())));
            }
        }
    }

    fn build(&self, local: &dyn LocalStore, how: Sealing, job: Job) -> Result<Option<Item>, SyncError> {
        let (id, parent, content, stamp, counted) = match job {
            Job::Planned(p) => {
                let Planned { id, parent, content, stamp, counted } = *p;
                (id, parent, content, stamp, counted)
            }
            Job::New(path) => {
                let Some((text, stamp)) = local.read_stamped(&path) else { return Ok(None) };
                let actor = local.actor(&path);
                let content = unsealed(path, text, actor);
                (FileId::random()?, None, content, stamp, false)
            }
        };
        self.seal(how, &id, parent.as_ref(), &content).map(|(r, content)| Some(Item { r, content, stamp, counted, how }))
    }

    fn seal(&self, how: Sealing, file: &FileId, parent: Option<&RevId>, content: &Content) -> Result<(Revision, Content), SyncError> {
        let at =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
        let content = Content { from: self.device_name.clone(), at, ..content.clone() };
        let chain = match (how, parent) {
            (Sealing::Epoch, Some(_)) => self.state.files.get(file).map_or_default(|t| t.up.iter().take(CHAIN).cloned().collect()),
            _ => Vec::new(),
        };
        let mut r = Revision {
            file: file.clone(),
            rev: RevId::random()?,
            parents: parent.into_iter().cloned().collect(),
            seq: 0,
            device: self.device.clone(),
            sealed: Vec::new(),
            chain,
        };
        r.sealed = content.seal_as(how, &self.keys, &self.space, &r)?;
        Ok((r, content))
    }

    fn as_first(&self, how: Sealing, mut item: Item) -> Result<Item, SyncError> {
        item.r.parents.clear();
        item.r.chain.clear();
        item.r.sealed = item.content.seal_as(how, &self.keys, &self.space, &item.r)?;
        item.how = how;
        Ok(item)
    }

    fn reseal(&self, how: Sealing, item: &Item) -> Result<Item, SyncError> {
        let (r, content) = self.seal(how, &item.r.file, item.r.parents.first(), &item.content)?;
        Ok(Item { r, content, how, stamp: item.stamp, counted: item.counted })
    }

    fn send_alone(
        &mut self,
        local: &dyn LocalStore,
        server: &dyn Transport,
        how: Sealing,
        item: Item,
        mark: Option<usize>,
        report: &mut Report,
    ) -> Result<bool, SyncError> {
        let (pushed, item) = match server.push(&item.r) {
            Err(TransportError::Refused(why)) if why.contains(crate::transport::LOST_PARENT) && !item.r.parents.is_empty() => {
                let item = self.as_first(how, item)?;
                (server.push(&item.r)?, item)
            }
            other => (other?, item),
        };
        match pushed {
            PushOutcome::Accepted { seq } => {
                self.accepted(local, server, &item, seq, mark, report)?;
                Ok(true)
            }
            PushOutcome::Conflict { .. } => Ok(false),
        }
    }

    fn accepted(
        &mut self,
        local: &dyn LocalStore,
        server: &dyn Transport,
        item: &Item,
        seq: u64,
        mark: Option<usize>,
        report: &mut Report,
    ) -> Result<(), SyncError> {
        let content = &item.content;
        self.track_pushed(&item.r, content, seq, item.stamp)?;
        report.pushed += 1;
        if !content.deleted {
            self.sent_in_pass += 1;
        }
        if item.counted
            && let Some(m) = mark.and_then(|i| self.state.deletes_sent.get_mut(i))
        {
            m.sent += 1;
        }
        if !content.deleted
            && !local.in_scope(&content.path)
            && !is_attachment(&content.path)
            && let Some(t) = self.state.files.get_mut(&item.r.file)
        {
            t.kept = Some(KeptCopy { path: content.path.clone(), base: Print::of(&content.text) });
        }
        if server.own_seqs_skippable() {
            self.own_seqs.insert(seq);
            let cursor = self.state.cursor;
            self.own_seqs.retain(|s| *s > cursor);
            while self.own_seqs.remove(&(self.state.cursor + 1)) {
                self.state.cursor += 1;
            }
        }
        Ok(())
    }

    fn track_pushed(&mut self, r: &Revision, content: &Content, seq: u64, disk: Option<Stamp>) -> Result<(), SyncError> {
        let base = self.remember(&content.path, &content.text)?;
        let disk = disk.filter(|_| !content.deleted);
        self.state.files.insert(
            r.file.clone(),
            Tracked {
                path: content.path.clone(),
                synced_path: content.path.clone(),
                head: r.rev.clone(),
                head_seq: seq,
                base,
                deleted: content.deleted,
                outside: false,
                absorbed: false,
                kept: None,
                up: ancestors_of(r),
                disk,
            },
        );
        Ok(())
    }

    fn push_one(
        &mut self,
        server: &dyn Transport,
        file: &FileId,
        parent: Option<&RevId>,
        content: &Content,
        disk: Option<Stamp>,
        report: &mut Report,
    ) -> Result<bool, SyncError> {
        let how = server.sealing();
        let (mut r, content) = self.seal(how, file, parent, content)?;
        let pushed = match server.push(&r) {
            Err(TransportError::Refused(why)) if why.contains(crate::transport::LOST_PARENT) && !r.parents.is_empty() => {
                r.parents.clear();
                r.chain.clear();
                r.sealed = content.seal_as(how, &self.keys, &self.space, &r)?;
                server.push(&r)?
            }
            other => other?,
        };
        match pushed {
            PushOutcome::Accepted { seq } => {
                self.track_pushed(&r, &content, seq, disk)?;
                report.pushed += 1;
                Ok(true)
            }
            PushOutcome::Conflict { .. } => Ok(false),
        }
    }
}

struct Ancestor {
    print: Print,
    deleted: bool,
    text: AncestorText,
}

#[derive(PartialEq, Eq)]
enum AncestorText {
    LastSynced,
    Shared(String),
    Unknown,
}

impl Ancestor {
    fn ours_lost_the_tie(&self) -> bool {
        self.text != AncestorText::LastSynced
    }
}

const fn unsealed(path: String, text: String, actor: Option<crate::protocol::ActorRef>) -> Content {
    Content { path, text, actor, deleted: false, from: String::new(), at: 0 }
}

const fn tombstone(path: String) -> Content {
    Content { path, text: String::new(), actor: None, deleted: true, from: String::new(), at: 0 }
}

fn numbered_names(path: &str) -> impl Iterator<Item = String> + '_ {
    let (stem, ext) = split_ext(path);
    (2..10_000).map(move |n| format!("{stem} ({n}){ext}"))
}

enum Job {
    Planned(Box<Planned>),
    New(String),
}

struct Planned {
    id: FileId,
    parent: Option<RevId>,
    content: Content,
    stamp: Option<Stamp>,
    counted: bool,
}

impl Job {
    fn is_delete(&self) -> bool {
        matches!(self, Self::Planned(p) if p.content.deleted)
    }
}

struct Built {
    content: Content,
    stamp: Option<Stamp>,
    counted: bool,
    how: Sealing,
}

impl Built {
    fn with(self, r: Revision) -> Item {
        Item { r, content: self.content, stamp: self.stamp, counted: self.counted, how: self.how }
    }
}

impl Item {
    fn lend(self) -> (Revision, Built) {
        (self.r, Built { content: self.content, stamp: self.stamp, counted: self.counted, how: self.how })
    }
}

struct Item {
    r: Revision,
    content: Content,
    stamp: Option<Stamp>,
    counted: bool,
    how: Sealing,
}

fn split_ext(path: &str) -> (&str, &str) {
    for two in [".md.qenc", ".markdown.qenc", ".txt.qenc"] {
        if path.len() > two.len() && path.get(path.len() - two.len()..).is_some_and(|e| e.eq_ignore_ascii_case(two)) {
            return path.split_at(path.len() - two.len());
        }
    }
    match path.rfind('.') {
        Some(i) if i > path.rfind('/').map_or(0, |s| s + 1) => (&path[..i], &path[i..]),
        _ => (path, ""),
    }
}

fn stamp_written(local: &dyn LocalStore, path: &str) -> Option<Stamp> {
    local.in_scope(path).then(|| local.stamp(path)).flatten()
}

fn write(local: &mut dyn LocalStore, path: &str, text: &str) -> Result<(), SyncError> {
    local.write(path, text).map_err(|error| SyncError::Local { path: path.to_string(), error })
}

fn remove(local: &mut dyn LocalStore, path: &str) -> Result<(), SyncError> {
    if local.read(path).is_none() {
        return Ok(());
    }
    local.remove(path).map_err(|error| SyncError::Local { path: path.to_string(), error })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryStore(pub BTreeMap<String, String>);

impl LocalStore for MemoryStore {
    fn list(&self) -> Result<Vec<String>, String> {
        Ok(self.0.keys().cloned().collect())
    }
    fn read(&self, path: &str) -> Option<String> {
        self.0.get(path).cloned()
    }
    fn write(&mut self, path: &str, text: &str) -> Result<(), String> {
        self.0.insert(path.to_string(), text.to_string());
        Ok(())
    }
    fn remove(&mut self, path: &str) -> Result<(), String> {
        self.0.remove(path);
        Ok(())
    }
}
