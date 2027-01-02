// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use quire_vault::{ContentHash, NotePath};
use serde::{Deserialize, Serialize};

use crate::actor::{Actor, ActorKind, HOUR_MS, Op, SourceRef, Trust};
use crate::false_claims::FollowedClaims;
use crate::ledger::{Ledger, LedgerEntry, LedgerQuery, LogStamp};
use crate::origin::{Basis, OriginRecord, record_change, record_return, record_typing, record_whole_note_as_untrusted};
use crate::origin_index::{
    CHECKED, CheckReceipt, CheckedStatement, Dependent, KnownSource, OriginIndex, StatementOrigin, StatementTrust, UNDOES, VersionLeft,
    entry_ref,
};
use crate::statement::{Statement, StatementId, statements};
use crate::store::AgentStore;

const GIVEN_MS: i64 = 12 * HOUR_MS;
const GIVEN_MAX: usize = 64;
const LOOK_AGAIN_AFTER: Duration = Duration::from_millis(50);
const SOURCES_PER_CHANGE: usize = 16;
const VERSIONS_TO_SEARCH: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Given {
    pub source: SourceRef,
    pub at: i64,
    #[serde(skip)]
    pub recorded: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SourcesRead(HashMap<String, Vec<Given>>);

impl SourcesRead {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[must_use]
    pub fn of(&self, actor: &Actor) -> Self {
        Self(self.0.get(&actor.id).map(|read| (actor.id.clone(), read.clone())).into_iter().collect())
    }

    pub fn join(&mut self, other: Self) {
        self.0.extend(other.0);
    }
}

#[derive(Default)]
pub(crate) struct OriginCache {
    here: LogStamp,
    shared: LogStamp,
    bytes_read: HashMap<NotePath, usize>,
    log_grew: bool,
    looked: Option<Instant>,
    index: OriginIndex,
    trust: HashMap<(NotePath, ContentHash), Trust>,
    followed: Option<FollowedClaims>,
}

pub(crate) struct Recorded {
    pub origin: OriginRecord,
    pub trust: Trust,
}

impl AgentStore {
    pub fn gave(&self, actor: &Actor, path: &NotePath, text: &str) -> Trust {
        let trust = self.trust_of(path, Some(text));
        if actor.kind != ActorKind::Agent {
            return trust;
        }
        let now = self.now_ms();
        let version = ContentHash::of(text);
        let logged = self.logs_reads_of(actor);
        if logged {
            let mut entry = LedgerEntry::new(actor.clone(), Op::Read, now).path(path);
            entry.before = Some(version.clone());
            self.record(&entry);
        }
        if trust.is_trusted() && !logged {
            return trust;
        }
        self.remember_giving(actor, SourceRef { version: Some(version), trust, ..SourceRef::note(path) });
        trust
    }

    pub fn gave_web_page(&self, actor: &Actor, url: &str) {
        self.remember_giving(actor, SourceRef { trust: Trust::Untrusted, ..SourceRef::uri(url) });
    }

    fn remember_giving(&self, actor: &Actor, source: SourceRef) {
        let (now, trust, source) = (self.now_ms(), source.trust, source.seen_reading());
        let given = Given { source, at: now, recorded: false };
        self.remember_in_sessions(actor, &given);
        let mut all = self.given();
        let list = all.entry(actor.id.clone()).or_default();
        list.retain(|g| now - g.at < GIVEN_MS && (g.source.uri != given.source.uri || g.source.trust != trust));
        list.push(given);
        let mut extra = list.iter().filter(|g| g.source.trust == trust).count().saturating_sub(GIVEN_MAX);
        list.retain(|g| {
            let too_old = extra > 0 && g.source.trust == trust;
            extra -= usize::from(too_old);
            !too_old
        });
    }

    pub fn read_log(&self, since_ms: i64) -> Vec<LedgerEntry> {
        self.ledger().read_reads(&LedgerQuery { since: Some(since_ms), ..LedgerQuery::default() })
    }

    pub fn erase_read_log(&self) -> usize {
        self.given().values_mut().for_each(|list| list.retain(|g| !g.source.trust.is_trusted()));
        self.ledger().erase_reads()
    }

    pub fn sources_read(&self) -> SourcesRead {
        let mut read = self.given().clone();
        read.retain(|_, list| {
            list.retain(|g| !(g.recorded && g.source.trust.is_trusted()));
            !list.is_empty()
        });
        SourcesRead(read)
    }

    pub fn carry_on_from(&self, earlier: SourcesRead) {
        self.given().extend(earlier.0);
    }

    fn given(&self) -> MutexGuard<'_, HashMap<String, Vec<Given>>> {
        self.given_lock().lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn sources_of_change(&self, writer: &Actor, named: &[SourceRef]) -> Vec<SourceRef> {
        let mut sources: Vec<SourceRef> = named.iter().map(|s| self.with_trust(s)).collect();
        if writer.kind != ActorKind::Agent {
            return sources;
        }
        for g in self.take_given(writer) {
            if let Some(also_named) = sources.iter_mut().find(|s| s.uri == g.source.uri) {
                if also_named.was_read() && !also_named.trust.is_trusted() {
                    continue;
                }
                also_named.version.clone_from(&g.source.version);
                also_named.trust = g.source.trust;
                also_named.other.insert("read".into(), true.into());
            } else {
                sources.push(g.source);
            }
        }
        sources
    }

    fn take_given(&self, writer: &Actor) -> Vec<Given> {
        let now = self.now_ms();
        let mut in_memory = self.given();
        let remembered = in_memory.get_mut(&writer.id).into_iter().flatten();
        let mut all: Vec<Given> = remembered.map(|g| Given { recorded: std::mem::replace(&mut g.recorded, true), ..g.clone() }).collect();
        drop(in_memory);
        all.extend(self.given_in_sessions(writer));
        all.retain(|g| now - g.at < GIVEN_MS && !(g.recorded && g.source.trust.is_trusted()));
        all.sort_by_key(|g| (g.source.trust.is_trusted(), std::cmp::Reverse(g.at)));
        let mut seen = HashSet::new();
        all.retain(|g| seen.insert((g.source.uri.clone(), g.source.trust.is_trusted())));
        all.truncate(SOURCES_PER_CHANGE);
        self.remember_recording(writer, &all);
        all
    }

    fn with_trust(&self, source: &SourceRef) -> SourceRef {
        let mut source = source.clone();
        let from_the_web = ["http://", "https://"].iter().any(|scheme| source.uri.trim().starts_with(scheme));
        if from_the_web {
            source.trust = Trust::Untrusted;
        } else if let Some(path) = source.note_path().filter(|_| source.version.is_none()) {
            let text = self.vault().storage().read(&path).ok();
            source.trust = self.trust_of(&path, text.as_deref());
            source.version = text.as_deref().map(ContentHash::of);
        }
        source
    }

    pub fn untrusted_source(&self, sources: &[SourceRef]) -> Option<String> {
        let first = sources.iter().map(|s| self.with_trust(s)).find(|s| !s.trust.is_trusted())?;
        Some(first.note_path().map_or_else(|| first.uri.trim().to_string(), |p| p.to_string()))
    }

    pub(crate) fn basis(&self, sources: &[SourceRef]) -> Basis {
        let text_of = |s: &SourceRef| self.text_at_version(&s.note_path()?, s.version.as_ref()?);
        Basis::new(sources.iter().map(|s| self.with_trust(s)).map(|s| (s.clone(), text_of(&s))).collect())
    }

    pub(crate) fn text_at_version(&self, path: &NotePath, version: &ContentHash) -> Option<String> {
        let is_it = |t: &String| ContentHash::of(t) == *version;
        let vault = self.vault();
        let older = || vault.history(path).iter().take(VERSIONS_TO_SEARCH).filter_map(|s| vault.read_snapshot(s).ok()).find(is_it);
        vault.storage().read(path).ok().filter(is_it).or_else(older)
    }

    pub(crate) fn record_of(&self, writer: &Actor, path: &NotePath, before: Option<&str>, after: &str, basis: &Basis) -> Recorded {
        if let Some(before) = before {
            self.log_doubt(path, before);
        }
        let doubtful = before.map_or_default(|b| self.doubtful_statements(path, b));
        let mut origin = record_change(before, after, basis, &|s| doubtful.contains(&s.id));
        if writer.kind == ActorKind::Import {
            origin.trust = Trust::Untrusted;
        }
        let stays = statements(after).iter().any(|s| doubtful.contains(&s.id));
        let inherits = origin.made.iter().flat_map(|m| &m.was).any(|id| doubtful.contains(id));
        let trust = if stays || inherits || origin.rests_on_untrusted() { Trust::Untrusted } else { Trust::Trusted };
        Recorded { origin, trust }
    }

    pub(crate) fn record_of_return(&self, path: &NotePath, before: Option<&str>, after: &str, restored: &str) -> OriginRecord {
        let doubtful = before.map_or_default(|b| self.doubtful_statements(path, b));
        record_return(before, after, restored, &|s| doubtful.contains(&s.id))
    }

    pub(crate) fn doubtful_statements(&self, path: &NotePath, text: &str) -> HashSet<StatementId> {
        let origins = self.with_origins(|index| index.origins(path, text));
        origins.into_iter().filter(|o| o.trust != StatementTrust::Trusted).map(|o| o.id).collect()
    }

    pub(crate) fn log_doubt(&self, path: &NotePath, text: &str) {
        let explained = |index: &OriginIndex| index.origins(path, text).iter().any(|o| o.trust != StatementTrust::Trusted);
        if self.is_locked(path) || self.trust_of(path, Some(text)).is_trusted() || self.with_origins(explained) {
            return;
        }
        self.log_untrusted_text(path, text);
    }

    pub(crate) fn is_locked(&self, path: &NotePath) -> bool {
        self.vault().locked_folder(path).is_some()
    }

    pub(crate) fn log_untrusted_text(&self, path: &NotePath, text: &str) {
        let mut entry = LedgerEntry::new(Actor::unknown(&self.device().id), Op::Carry, self.now_ms()).path(path);
        entry.after = Some(ContentHash::of(text));
        entry.origin = record_whole_note_as_untrusted(text);
        self.record(&entry);
    }

    pub fn typed(&self, path: &NotePath, before: &str, after: &str) {
        if before == after || self.is_locked(path) {
            return;
        }
        self.log_doubt(path, before);
        let doubtful = self.doubtful_statements(path, before);
        if doubtful.is_empty() {
            return;
        }
        let origin = record_typing(before, after, &|s: &Statement| doubtful.contains(&s.id));
        if !origin.is_empty() {
            let mut entry = LedgerEntry::new(Actor::human(&self.device().id), Op::Carry, self.now_ms()).path(path);
            entry.before = Some(ContentHash::of(before));
            entry.after = Some(ContentHash::of(after));
            entry.origin = origin;
            self.record(&entry);
        }
    }

    pub fn received_untrusted(&self, from_there: &Actor, path: &NotePath, before: Option<&str>, text: &str) {
        let mut entry = LedgerEntry::new(from_there.clone(), Op::Carry, self.now_ms()).path(path);
        entry.actor.device.clone_from(&self.device().id);
        entry.before = before.map(ContentHash::of);
        entry.after = Some(ContentHash::of(text));
        entry.origin = OriginRecord { trust: Trust::Untrusted, ..record_change(before, text, &Basis::default(), &|_| false) };
        self.record(&entry);
    }

    pub fn origins(&self, path: &NotePath, text: &str) -> Vec<StatementOrigin> {
        let mut origins = self.with_origins(|index| index.origins(path, text));
        for (range, doubt) in self.doubts_in(path, text) {
            if let Some(sentence) = origins.iter_mut().find(|origin| origin.range == range) {
                sentence.doubt = Some(doubt);
            }
        }
        origins
    }

    pub fn resting_on_source(&self, uri: &str) -> Vec<Dependent> {
        self.with_origins(|index| index.resting_on(&|k: &KnownSource| k.source.uri == uri))
    }

    pub fn resting_on_statement(&self, id: &StatementId) -> Vec<Dependent> {
        self.with_origins(|index| index.resting_on(&|k: &KnownSource| k.statement.as_ref() == Some(id)))
    }

    pub fn check_statements(&self, path: &NotePath, text: &str, range: &Range<usize>) -> Result<Option<CheckReceipt>, String> {
        let person = self.the_person()?;
        self.log_doubt(path, text);
        let touches = |s: &Statement| s.range.start < range.end.max(range.start + 1) && range.start < s.range.end;
        let (checked, newest) = self.with_origins(|index| {
            let to_check = index.reasons_to_check(path, text).into_iter().filter(|(s, _)| touches(s));
            (to_check.map(|(s, cleared)| CheckedStatement { s: s.id, cleared }).collect::<Vec<_>>(), index.newest())
        });
        if checked.is_empty() {
            return Ok(None);
        }
        let mut entry = LedgerEntry::new(person, Op::Check, self.now_ms().max(newest.saturating_add(1))).path(path);
        let receipt = CheckReceipt { note: path.clone(), statements: checked.len(), entry: entry_ref(&entry) };
        entry.other.insert(CHECKED.into(), serde_json::to_value(checked).map_err(|e| e.to_string())?);
        self.append_to_log(&entry)?;
        Ok(Some(receipt))
    }

    pub fn take_back_check(&self, receipt: &CheckReceipt) -> Result<(), String> {
        let at = self.now_ms().max(self.with_origins(OriginIndex::newest).saturating_add(1));
        let mut entry = LedgerEntry::new(self.the_person()?, Op::Check, at).path(&receipt.note);
        entry.other.insert(UNDOES.into(), receipt.entry.clone().into());
        self.append_to_log(&entry)
    }

    fn the_person(&self) -> Result<Actor, String> {
        let decider = self.decider();
        if decider.unverified { Err("Only you can check a statement, in the Quire app.".into()) } else { Ok(decider) }
    }

    pub fn logged_trust(&self, path: &NotePath, text: &str) -> Option<Trust> {
        let key = (path.clone(), ContentHash::of(text));
        let mut cache = self.fresh_origins();
        let trust = if let Some(t) = cache.trust.get(&key) {
            *t
        } else {
            let doubtful = cache.index.origins(path, text).iter().any(|o| o.trust == StatementTrust::Untrusted);
            let trust = if doubtful { Trust::Untrusted } else { Trust::Trusted };
            cache.trust.insert(key, trust);
            trust
        };
        (!trust.is_trusted() || cache.index.knows(path)).then_some(trust)
    }

    pub(crate) fn logged_version(&self, path: &NotePath, since: i64) -> Option<VersionLeft> {
        self.with_origins(|index| index.version_since(path, since))
    }

    pub(crate) fn with_origins<R>(&self, ask: impl FnOnce(&OriginIndex) -> R) -> R {
        ask(&self.fresh_origins().index)
    }

    pub(crate) fn remembered_followers(&self, find: impl FnOnce(&OriginIndex) -> FollowedClaims) -> FollowedClaims {
        let mut cache = self.fresh_origins();
        if cache.followed.is_none() {
            cache.followed = Some(find(&cache.index));
        }
        cache.followed.clone().unwrap_or_default()
    }

    fn fresh_origins(&self) -> MutexGuard<'_, OriginCache> {
        let mut cache = self.origins_lock().lock().unwrap_or_else(PoisonError::into_inner);
        if !cache.log_grew && cache.looked.is_some_and(|at| at.elapsed() < LOOK_AGAIN_AFTER) {
            return cache;
        }
        cache.looked = Some(Instant::now());
        let ledger = self.ledger();
        let (here, shared) = (ledger.stamp(), self.shared_log_stamp());
        if !cache.log_grew && cache.here == here && cache.shared == shared {
            return cache;
        }
        if !(cache.shared == shared && cache.read_what_was_added(&ledger, &here, self.now_ms())) {
            *cache = OriginCache { looked: cache.looked, ..OriginCache::default() };
            let mut entries: Vec<LedgerEntry> =
                here.iter().flat_map(|(file, _)| cache.read_rest(&ledger, file).unwrap_or_default()).collect();
            entries.extend(self.shared_log(&LedgerQuery::default()));
            entries.sort_by_key(|e| e.at);
            cache.index = OriginIndex::from_entries(&entries);
        }
        cache.trust.clear();
        cache.followed = None;
        cache.log_grew = false;
        (cache.here, cache.shared) = (here, shared);
        cache
    }

    pub(crate) fn append_to_log(&self, entry: &LedgerEntry) -> Result<(), String> {
        self.ledger().append(entry)?;
        let says_where_text_came_from = entry.op != Op::Read;
        if says_where_text_came_from {
            self.look_at_the_log_again();
        }
        Ok(())
    }

    pub(crate) fn look_at_the_log_again(&self) {
        self.origins_lock().lock().unwrap_or_else(PoisonError::into_inner).log_grew = true;
    }
}

impl OriginCache {
    fn read_what_was_added(&mut self, ledger: &Ledger, here: &LogStamp, now: i64) -> bool {
        let Some(((newest, _), older)) = here.split_last() else { return false };
        let older_unchanged = older.iter().all(|f| self.here.contains(f));
        let none_gone = self.here.iter().all(|(seen, _)| here.iter().any(|(f, _)| f == seen));
        if !older_unchanged || !none_gone {
            return false;
        }
        let Some(added) = self.read_rest(ledger, newest) else { return false };
        let a_clock_was_ahead = self.index.newest() > now;
        let in_order = a_clock_was_ahead || added.iter().all(|e| e.at >= self.index.newest());
        if in_order {
            for e in &added {
                self.index.add(e);
            }
        }
        in_order
    }

    fn read_rest(&mut self, ledger: &Ledger, file: &NotePath) -> Option<Vec<LedgerEntry>> {
        let read = self.bytes_read.entry(file.clone()).or_default();
        let (entries, end) = ledger.read_from(file, *read)?;
        *read = end;
        Some(entries)
    }
}
