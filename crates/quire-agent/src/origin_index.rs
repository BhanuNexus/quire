// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod resting;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use quire_vault::{ContentHash, NotePath};
use serde::{Deserialize, Serialize};

use crate::actor::{Actor, ActorKind, Op, SourceRef, Trust};
use crate::false_claims::{Doubt, FalseClaims};
use crate::ledger::LedgerEntry;
use crate::origin::{How, Link, Made};
use crate::sessions::{ChangedBy, sessions_under_way};
use crate::shared::FROM_SHARED;
use crate::statement::{BULK_PREFIX_BYTES, Statement, StatementId, statements};

pub use resting::RestsBy;
pub(crate) use resting::{Followed, KeptVersions};

pub(crate) const CHECKED: &str = "checked";
pub(crate) const UNDOES: &str = "undoes";
pub(crate) const UNDO_JOB: &str = "job:revert";

type Key = [u8; BULK_PREFIX_BYTES];
type NoteId = usize;

type EntryRef = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementTrust {
    Trusted,
    Checked,
    Untrusted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownSource {
    pub source: SourceRef,
    pub how: Option<How>,
    pub statement: Option<StatementId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementOrigin {
    pub id: StatementId,
    pub range: Range<usize>,
    pub made_by: Option<(Actor, i64)>,
    pub suggested_by: Option<String>,
    pub sources: Vec<KnownSource>,
    pub trust: StatementTrust,
    pub doubt: Option<Doubt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependent {
    pub statement: StatementId,
    pub note: NotePath,
    pub how: Option<How>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReceipt {
    pub note: NotePath,
    pub statements: usize,
    pub(crate) entry: EntryRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CheckedStatement {
    pub s: StatementId,
    pub cleared: BTreeSet<EntryRef>,
}

struct Change {
    actor: Actor,
    suggested_by: Option<String>,
    at: i64,
    reference: EntryRef,
    sources: Vec<SourceRef>,
    untrusted_as_a_whole: bool,
    writer_read_untrusted: bool,
    during: Vec<String>,
    by: ChangedBy,
}

struct Making {
    change: usize,
    note: NoteId,
    id: Option<StatementId>,
    was: Vec<StatementId>,
    links: Vec<Link>,
}

struct NoteRecord {
    path: NotePath,
    known_here: bool,
    made: HashSet<Key>,
    removed_on_record: HashSet<Key>,
}

impl NoteRecord {
    fn note_presence(&mut self, key: Key) {
        self.made.insert(key);
        self.removed_on_record.remove(&key);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VersionLeft {
    Text(ContentHash),
    NoNote,
}

impl From<Option<ContentHash>> for VersionLeft {
    fn from(text: Option<ContentHash>) -> Self {
        text.map_or(Self::NoNote, Self::Text)
    }
}

#[derive(Default)]
pub(crate) struct OriginIndex {
    changes: Vec<Change>,
    makings: Vec<Making>,
    makers: HashMap<Key, Vec<usize>>,
    notes: Vec<NoteRecord>,
    note_at: HashMap<NotePath, NoteId>,
    renamed_from: HashMap<NotePath, NoteId>,
    checks: HashMap<EntryRef, Vec<CheckedStatement>>,
    newest: i64,
    versions: HashMap<NotePath, (i64, VersionLeft)>,
    last_writers: HashMap<NotePath, (Actor, i64)>,
    imported: HashSet<NotePath>,
    pub(crate) false_claims: FalseClaims,
}

pub(crate) fn entry_ref(e: &LedgerEntry) -> EntryRef {
    format!("{}:{}", e.actor.device, e.at)
}

fn came_back(e: &LedgerEntry) -> bool {
    e.op == Op::Revert || e.actor.id == UNDO_JOB || e.from.as_deref() == Some(UNDO_JOB)
}

fn untrusted(s: &SourceRef) -> bool {
    s.trust == Trust::Untrusted
}

impl OriginIndex {
    pub(crate) fn from_entries(entries: &[LedgerEntry]) -> Self {
        let mut index = Self::default();
        for e in entries {
            index.add(e);
        }
        index
    }

    pub(crate) const fn newest(&self) -> i64 {
        self.newest
    }

    pub(crate) fn version_since(&self, path: &NotePath, since: i64) -> Option<VersionLeft> {
        self.versions.get(path).filter(|(at, _)| *at >= since).map(|(_, version)| version.clone())
    }

    pub(crate) fn add(&mut self, e: &LedgerEntry) {
        self.newest = self.newest.max(e.at);
        if e.op == Op::Check {
            self.add_check(e);
            return;
        }
        if e.op == Op::Retract {
            self.false_claims.add(e);
            return;
        }
        let Some(path) = &e.path else { return };
        if matches!(e.op, Op::Propose | Op::Reject | Op::Read | Op::Batch | Op::Session) {
            return;
        }
        self.add_writer(e, path);
        if !e.other.contains_key(FROM_SHARED) {
            self.versions.insert(path.clone(), (e.at, VersionLeft::from(e.after.clone().filter(|_| e.to.is_none()))));
        }
        if e.op == Op::Rename {
            if let Some(to) = &e.to {
                self.versions.insert(to.clone(), (e.at, VersionLeft::from(e.after.clone())));
                let note = self.note_id(path);
                if e.other.contains_key(FROM_SHARED) {
                    self.note_at.entry(to.clone()).or_insert(note);
                } else {
                    self.note_at.remove(path);
                    self.note_at.insert(to.clone(), note);
                    self.renamed_from.insert(path.clone(), note);
                    self.false_claims.note_moved(path, to);
                }
                self.notes[note].path = to.clone();
            }
            return;
        }
        if e.op == Op::Delete {
            if let Some(&note) = self.note_at.get(path) {
                self.notes[note].made.clear();
            }
            return;
        }
        if e.origin.is_empty() {
            return;
        }
        self.add_change(e, path);
    }

    fn path_now(&self, cited: NotePath) -> NotePath {
        let note = self.note_at.get(&cited).or_else(|| self.renamed_from.get(&cited));
        note.map_or(cited, |note| self.notes[*note].path.clone())
    }

    fn add_writer(&mut self, e: &LedgerEntry, path: &NotePath) {
        if e.op == Op::Create && e.actor.kind == ActorKind::Import {
            self.imported.insert(path.clone());
        }
        let now_at = match e.op {
            Op::Write | Op::Create | Op::Delete | Op::Revert | Op::Accept => path,
            Op::Rename => {
                let Some(to) = &e.to else { return };
                self.last_writers.remove(path);
                if self.imported.remove(path) {
                    self.imported.insert(to.clone());
                }
                to
            }
            _ => return,
        };
        self.last_writers.insert(now_at.clone(), (e.actor.clone(), e.at));
    }

    pub(crate) fn last_writer(&self, path: &NotePath) -> Option<&(Actor, i64)> {
        self.last_writers.get(path)
    }

    pub(crate) fn was_imported(&self, path: &NotePath) -> bool {
        self.imported.contains(path)
    }

    fn add_check(&mut self, e: &LedgerEntry) {
        let by_the_person_here = e.actor.kind == ActorKind::Human && !e.actor.unverified && !e.other.contains_key(FROM_SHARED);
        if !by_the_person_here {
            return;
        }
        if let Some(taken_back) = e.other.get(UNDOES).and_then(|v| v.as_str()) {
            self.checks.remove(taken_back);
        } else if let Some(list) = e.other.get(CHECKED).and_then(|v| serde_json::from_value(v.clone()).ok()) {
            self.checks.insert(entry_ref(e), list);
        }
    }

    fn add_change(&mut self, e: &LedgerEntry, path: &NotePath) {
        let note = self.note_id(path);
        for key in e.origin.gone.iter().filter_map(StatementId::bulk_prefix) {
            self.notes[note].removed_on_record.insert(key);
        }
        if came_back(e) {
            let returned = e.origin.made.iter().filter_map(|m| m.id.bulk_prefix()).chain(e.origin.bulk_prefixes());
            for key in returned {
                self.notes[note].note_presence(key);
            }
            if e.origin.made.iter().all(|m| m.was.is_empty()) {
                return;
            }
        } else {
            self.notes[note].known_here |= !e.other.contains_key(FROM_SHARED);
        }
        let change = self.changes.len();
        self.changes.push(Change {
            actor: e.actor.clone(),
            suggested_by: e.from.clone().filter(|_| e.op == Op::Accept),
            at: e.at,
            reference: entry_ref(e),
            sources: e.origin.sources.clone(),
            during: sessions_under_way(e).map(str::to_string).collect(),
            by: ChangedBy::of(e),
            untrusted_as_a_whole: e.origin.trust == Trust::Untrusted,
            writer_read_untrusted: e.origin.sources.iter().any(|s| s.was_read() && untrusted(s)),
        });
        let merged_by_an_undo = |m: &&Made| !came_back(e) || !m.was.is_empty();
        for m in e.origin.made.iter().filter(merged_by_an_undo) {
            if let Some(key) = m.id.bulk_prefix() {
                self.add_making(key, Making { change, note, id: Some(m.id.clone()), was: m.was.clone(), links: m.from.clone() });
            }
        }
        for key in e.origin.bulk_prefixes().into_iter().filter(|_| !came_back(e)) {
            self.add_making(key, Making { change, note, id: None, was: Vec::new(), links: Vec::new() });
        }
    }

    fn add_making(&mut self, key: Key, making: Making) {
        self.notes[making.note].note_presence(key);
        self.makers.entry(key).or_default().push(self.makings.len());
        self.makings.push(making);
    }

    fn note_id(&mut self, path: &NotePath) -> NoteId {
        *self.note_at.entry(path.clone()).or_insert_with(|| {
            self.notes.push(NoteRecord { path: path.clone(), known_here: false, made: HashSet::new(), removed_on_record: HashSet::new() });
            self.notes.len() - 1
        })
    }

    pub(crate) fn knows(&self, path: &NotePath) -> bool {
        self.note_at.get(path).is_some_and(|&n| self.notes[n].known_here)
    }

    pub(crate) fn origins(&self, path: &NotePath, text: &str) -> Vec<StatementOrigin> {
        let note = self.note_at.get(path).copied();
        let found = statements(text);
        let vanished = self.doubt_from_vanished_statements(note, &found);
        found.into_iter().map(|s| self.origin_of(note, s, &vanished)).collect()
    }

    pub(crate) fn reasons_to_check(&self, path: &NotePath, text: &str) -> Vec<(Statement, BTreeSet<EntryRef>)> {
        let note = self.note_at.get(path).copied();
        let found = statements(text);
        let vanished = self.doubt_from_vanished_statements(note, &found);
        found
            .into_iter()
            .map(|s| {
                let reasons = self.reasons(note, &s, &vanished);
                (s, reasons)
            })
            .filter(|(s, reasons)| !reasons.is_empty() && !self.is_cleared(&s.id, reasons))
            .collect()
    }

    fn origin_of(&self, note: Option<NoteId>, s: Statement, vanished: &BTreeSet<EntryRef>) -> StatementOrigin {
        let first = self.makings_of(note, &s.id).min_by_key(|m| self.changes[m.change].at);
        let reasons = self.reasons(note, &s, vanished);
        let trust = if reasons.is_empty() {
            StatementTrust::Trusted
        } else if self.is_cleared(&s.id, &reasons) {
            StatementTrust::Checked
        } else {
            StatementTrust::Untrusted
        };
        StatementOrigin {
            made_by: first.map(|m| (self.changes[m.change].actor.clone(), self.changes[m.change].at)),
            suggested_by: first.and_then(|m| self.changes[m.change].suggested_by.clone()),
            sources: first.map_or_default(|m| self.sources_of(m)),
            id: s.id,
            range: s.range,
            trust,
            doubt: None,
        }
    }

    pub(crate) fn sessions_behind(&self, path: &NotePath, id: &StatementId) -> (Vec<String>, ChangedBy) {
        let note = self.note_at.get(path).copied();
        let first = self.makings_of(note, id).min_by_key(|m| self.changes[m.change].at).map(|m| &self.changes[m.change]);
        first.map_or((Vec::new(), ChangedBy::Anyone), |change| (change.during.clone(), change.by))
    }

    fn sources_of(&self, m: &Making) -> Vec<KnownSource> {
        let all = &self.changes[m.change].sources;
        let linked = m
            .links
            .iter()
            .filter_map(|l| Some(KnownSource { source: all.get(l.source)?.clone(), how: Some(l.how), statement: l.statement.clone() }));
        let read_before = all
            .iter()
            .enumerate()
            .filter(|(i, s)| s.was_read() && m.links.iter().all(|l| l.source != *i))
            .map(|(_, s)| KnownSource { source: s.clone(), how: None, statement: None });
        linked.chain(read_before).collect()
    }

    fn makings_of<'a>(&'a self, note: Option<NoteId>, id: &'a StatementId) -> impl Iterator<Item = &'a Making> + 'a {
        let here = note.map(|n| &self.notes[n].path);
        self.makings_named(id).filter(move |m| Some(m.note) == note || (id.is_known_in_every_note() && !self.was_copied_from(m, here)))
    }

    fn was_copied_from(&self, m: &Making, note: Option<&NotePath>) -> bool {
        self.copied_from(m).any(|s| s.note_path().as_ref() == note)
    }

    fn copied_from<'a>(&'a self, m: &'a Making) -> impl Iterator<Item = &'a SourceRef> + 'a {
        let sources = &self.changes[m.change].sources;
        m.links.iter().filter(|l| l.how == How::Copied).filter_map(|l| sources.get(l.source)).filter(|s| s.note_path().is_some())
    }

    fn makings_named<'a>(&'a self, id: &'a StatementId) -> impl Iterator<Item = &'a Making> + 'a {
        let of_key = id.bulk_prefix().and_then(|k| self.makers.get(&k)).into_iter().flatten().map(|&i| &self.makings[i]);
        of_key.filter(move |m| m.id.as_ref().is_none_or(|full| full == id))
    }

    fn reasons(&self, note: Option<NoteId>, s: &Statement, vanished: &BTreeSet<EntryRef>) -> BTreeSet<EntryRef> {
        let mut makings = self.makings_of(note, &s.id).peekable();
        if makings.peek().is_none() { vanished.clone() } else { self.reasons_behind(makings) }
    }

    fn reasons_behind<'a>(&'a self, makings: impl Iterator<Item = &'a Making>) -> BTreeSet<EntryRef> {
        let mut reasons = BTreeSet::new();
        let mut waiting: Vec<&Making> = makings.collect();
        let mut visited = HashSet::new();
        while let Some(m) = waiting.pop() {
            let change = &self.changes[m.change];
            let from_untrusted = m.links.iter().filter_map(|l| change.sources.get(l.source)).any(untrusted);
            let retold = change.writer_read_untrusted && self.copied_from(m).all(untrusted);
            if change.untrusted_as_a_whole || retold || from_untrusted {
                reasons.insert(change.reference.clone());
            }
            for id in m.was.iter().filter(|id| visited.insert((m.note, *id))) {
                waiting.extend(self.makings_of(Some(m.note), id));
            }
        }
        reasons
    }

    fn is_cleared(&self, id: &StatementId, reasons: &BTreeSet<EntryRef>) -> bool {
        let checks: Vec<&CheckedStatement> = self.checks.values().flatten().filter(|c| c.s == *id).collect();
        !checks.is_empty() && reasons.iter().all(|r| checks.iter().any(|c| c.cleared.contains(r)))
    }

    fn doubt_from_vanished_statements(&self, note: Option<NoteId>, now: &[Statement]) -> BTreeSet<EntryRef> {
        let Some(record) = note.map(|n| &self.notes[n]) else { return BTreeSet::new() };
        let present: HashSet<Key> = now.iter().filter_map(|s| s.id.bulk_prefix()).collect();
        let mut reasons = BTreeSet::new();
        for key in record.made.iter().filter(|k| !present.contains(*k) && !record.removed_on_record.contains(*k)) {
            for m in self.makers.get(key).into_iter().flatten().map(|&i| &self.makings[i]).filter(|m| Some(m.note) == note) {
                let mut of_this = self.reasons_behind(std::iter::once(m));
                if !m.id.as_ref().is_some_and(|id| self.is_cleared(id, &of_this)) {
                    reasons.append(&mut of_this);
                }
            }
        }
        reasons
    }

    pub(crate) fn resting_on(&self, rests: &dyn Fn(&KnownSource) -> bool) -> Vec<Dependent> {
        self.makings
            .iter()
            .filter_map(|m| {
                let source = self.sources_of(m).into_iter().find(|k| rests(k))?;
                Some(Dependent { statement: m.id.clone()?, note: self.notes[m.note].path.clone(), how: source.how })
            })
            .collect()
    }
}
