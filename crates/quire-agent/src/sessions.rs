// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet};

use quire_vault::{ContentHash, NotePath, VaultError};
use serde::{Deserialize, Serialize};

use crate::actor::{Actor, DAY_MS, Op, Provenance, SourceRef, Trust, Via};
use crate::ledger::LedgerEntry;
use crate::origin::{OriginRecord, record_typing};
use crate::origin_index::VersionLeft;
use crate::origin_store::Recorded;
use crate::session_report::NoteChange;
use crate::store::AgentStore;

pub(crate) const SESSIONS_DIR: &str = ".quire/agent/sessions";
const ABANDONED_AFTER_MS: i64 = DAY_MS;
pub(crate) const DURING: &str = "during";
const BY_COMMAND: &str = "by_command";
const PHASE: &str = "phase";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub agent: String,
    pub started: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionReport {
    pub session: Session,
    pub changes: Vec<NoteChange>,
}

pub(crate) type NotesAtStart = BTreeMap<NotePath, NoteAtStart>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum NoteAtStart {
    Read(ContentHash),
    Unreadable,
}

fn session_file(id: &str) -> NotePath {
    NotePath::new(format!("{SESSIONS_DIR}/{id}.json"))
}

fn notes_file(id: &str) -> NotePath {
    NotePath::new(format!("{SESSIONS_DIR}/{id}.notes"))
}

fn unlisted_note_file(id: &str, note: &NotePath) -> NotePath {
    let file_name_of_note = ContentHash::of(note.as_str()).as_str().replace(':', "-");
    NotePath::new(format!("{SESSIONS_DIR}/{id}.unlisted.{file_name_of_note}"))
}

fn is_session_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl AgentStore {
    pub fn start_session(&self, agent: &str, id: Option<&str>) -> Result<Session, String> {
        let id = id.map_or_else(|| crate::ids::random_id("s_", 12), str::to_string);
        if !is_session_id(&id) {
            return Err(format!("“{id}” can't name a session: use letters, digits, - and _ (at most 64)"));
        }
        if let Some(open) = self.open_sessions().into_iter().find(|s| s.id == id) {
            return Ok(open);
        }
        let now = self.now_ms();
        let notes = self.versions_of_every_note()?;
        let session = Session { id: id.clone(), agent: agent.trim().to_string(), started: now };
        self.write_json(&notes_file(&id), &notes)?;
        self.write_json(&session_file(&id), &session)?;
        self.log_session(&session, "start")?;
        Ok(session)
    }

    fn versions_of_every_note(&self) -> Result<NotesAtStart, String> {
        let now = self.now_ms();
        let mut notes = NotesAtStart::new();
        for path in self.vault().notes().map_err(|e| e.to_string())? {
            match self.text_now(&path) {
                Ok(Some(text)) if !self.is_locked(&path) => {
                    self.keep_if_new(&path, &text, now)?;
                    notes.insert(path, NoteAtStart::Read(ContentHash::of(&text)));
                }
                Ok(None) => {}
                Ok(Some(_)) | Err(_) => drop(notes.insert(path, NoteAtStart::Unreadable)),
            }
        }
        Ok(notes)
    }

    pub fn keep_every_note(&self) -> Result<usize, String> {
        self.versions_of_every_note().map(|notes| notes.values().filter(|n| **n != NoteAtStart::Unreadable).count())
    }

    pub fn end_session(&self, id: &str) -> Result<SessionReport, String> {
        let Some(session) = self.open_sessions().into_iter().find(|s| s.id == id) else {
            return Err(format!("no session “{id}” is open in this vault"));
        };
        self.forget_running_tools(&session);
        let at_start = self.notes_at_start(id)?;
        let notes = self.vault().notes().map_err(|e| e.to_string())?;
        let all: BTreeSet<NotePath> = notes.into_iter().chain(at_start.keys().cloned()).collect();
        for path in &all {
            self.notice_change_since_start(&session, &at_start, path, &[]);
        }
        self.log_session(&session, "end")?;
        let changes = self.session_changes(&session);
        self.forget_session(id);
        Ok(SessionReport { session, changes })
    }

    pub(crate) fn notes_at_start(&self, id: &str) -> Result<NotesAtStart, String> {
        let file = notes_file(id);
        let list = match self.vault().storage().read(&file) {
            Ok(text) => serde_json::from_str::<NotesAtStart>(&text).ok(),
            Err(VaultError::NotFound(_)) => None,
            Err(e) => return Err(format!("the session's list of notes can't be read: {e}")),
        };
        let Some(mut notes) = list else {
            let notes_from_now_on = self.versions_of_every_note()?;
            self.write_json(&file, &notes_from_now_on)?;
            return Ok(notes_from_now_on);
        };
        if self.take_up_notes_readable_by_now(&mut notes) {
            self.write_json(&file, &notes)?;
        }
        Ok(notes)
    }

    pub(crate) fn remember_if_the_vault_doesnt_list_it(
        &self,
        session: &Session,
        at_start: &NotesAtStart,
        path: &NotePath,
    ) -> Result<(), String> {
        let file = unlisted_note_file(&session.id, path);
        let is_known = at_start.contains_key(path)
            || self.logged_version(path, session.started).is_some()
            || self.vault().storage().exists(&file)
            || self.vault().notes().map_err(|e| e.to_string())?.contains(path);
        if is_known || self.is_locked(path) {
            return Ok(());
        }
        let Some(text) = self.text_now(path).map_err(|e| e.to_string())? else { return Ok(()) };
        self.keep_if_new(path, &text, self.now_ms())?;
        self.write_json(&file, &ContentHash::of(&text))
    }

    fn take_up_notes_readable_by_now(&self, notes: &mut NotesAtStart) -> bool {
        let now = self.now_ms();
        let mut took_one_up = false;
        for (path, note) in notes.iter_mut().filter(|(_, note)| **note == NoteAtStart::Unreadable) {
            let Some(text) = self.text_now(path).ok().flatten().filter(|_| !self.is_locked(path)) else { continue };
            if self.keep_if_new(path, &text, now).is_ok() {
                *note = NoteAtStart::Read(ContentHash::of(&text));
                took_one_up = true;
            }
        }
        took_one_up
    }

    pub(crate) fn notice_change_since_start(
        &self,
        session: &Session,
        at_start: &NotesAtStart,
        path: &NotePath,
        by_commands_of: &[Session],
    ) {
        let Ok(now) = self.text_now(path) else { return };
        let Some(known) = self.known_version(session, at_start, path) else { return };
        if VersionLeft::from(now.as_deref().map(ContentHash::of)) != known {
            let before = self.text_of(path, &known);
            if by_commands_of.is_empty() {
                self.noticed(path, before.as_deref(), now.as_deref());
            } else {
                self.log_noticed(path, before.as_deref(), now.as_deref(), by_commands_of);
            }
        }
    }

    pub(crate) fn known_version(&self, session: &Session, at_start: &NotesAtStart, path: &NotePath) -> Option<VersionLeft> {
        self.logged_version(path, session.started).or_else(|| match at_start.get(path) {
            Some(NoteAtStart::Read(hash)) => Some(VersionLeft::Text(hash.clone())),
            Some(NoteAtStart::Unreadable) => None,
            None => Some(self.read_json::<ContentHash>(&unlisted_note_file(&session.id, path)).into()),
        })
    }

    pub(crate) fn text_of(&self, path: &NotePath, version: &VersionLeft) -> Option<String> {
        match version {
            VersionLeft::Text(hash) => self.text_at_version(path, hash),
            VersionLeft::NoNote => None,
        }
    }

    pub(crate) fn text_now(&self, path: &NotePath) -> Result<Option<String>, VaultError> {
        match self.vault().read(path) {
            Ok(text) => Ok(Some(text)),
            Err(VaultError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn open_sessions(&self) -> Vec<Session> {
        let files = self.session_files();
        let sessions = files
            .iter()
            .filter(|f| f.as_str().rsplit_once('.').is_some_and(|(_, kind)| kind == "json"))
            .filter_map(|f| self.read_json::<Session>(f));
        let (open, abandoned): (Vec<_>, Vec<_>) =
            sessions.filter(|s| is_session_id(&s.id)).partition(|s| self.now_ms() - s.started < ABANDONED_AFTER_MS);
        for s in &abandoned {
            self.forget_session(&s.id);
        }
        open
    }

    pub fn noticed(&self, path: &NotePath, before: Option<&str>, after: Option<&str>) {
        let told_when_the_tool_ends = self.is_being_written_by_a_tool(path) || !self.sessions_running_a_command().is_empty();
        if !told_when_the_tool_ends {
            self.log_noticed(path, before, after, &[]);
        }
    }

    pub(crate) fn log_noticed(&self, path: &NotePath, before: Option<&str>, after: Option<&str>, by_commands_of: &[Session]) {
        let after_hash = after.map(ContentHash::of);
        let already_logged = self.logged_version(path, i64::MIN) == Some(after_hash.into());
        if before == after || self.is_locked(path) || already_logged {
            return;
        }
        let by_command = !by_commands_of.is_empty();
        let during = if by_command { by_commands_of.to_vec() } else { self.open_sessions() };
        let was_trusted = before.is_none_or(|b| self.doubtful_statements(path, b).is_empty() && self.trust_of(path, before).is_trusted());
        if during.is_empty() && was_trusted {
            return;
        }
        let sources = if by_command { self.untrusted_read_by(&during) } else { Vec::new() };
        let outside = Actor::unknown(&self.device().id);
        let Recorded { origin, trust } = self.record_of(&outside, path, before, after.unwrap_or_default(), &self.basis(&sources));
        let origin = if during.is_empty() { self.only_what_it_did_to_untrusted(path, before, after) } else { origin };
        if during.is_empty() && origin.is_empty() {
            return;
        }
        let mut entry = LedgerEntry::new(outside, Op::Observe, self.now_ms()).path(path);
        entry.origin = origin;
        entry.happened_during(&during);
        if by_command {
            entry.other.insert(BY_COMMAND.into(), true.into());
        }
        self.log_written_file(entry, before, after, trust, &sources);
    }

    pub(crate) fn log_written_file(
        &self,
        mut entry: LedgerEntry,
        before: Option<&str>,
        after: Option<&str>,
        trust: Trust,
        sources: &[SourceRef],
    ) {
        let (Some(path), now) = (entry.path.clone(), entry.at) else { return };
        if let Some(before) = before {
            self.keep_version(&path, before, now - 1, None);
            entry.snap_before = self.newest_snapshot(&path);
        }
        if let Some(after) = after {
            let written = Provenance::new(entry.actor.clone(), entry.op, after, now);
            let written = Provenance { trust, sources: sources.to_vec(), ..written };
            self.keep_version(&path, after, now, Some(&written.to_json()));
            entry.snap_after = self.newest_snapshot(&path);
        }
        entry.before = before.map(ContentHash::of);
        entry.after = after.map(ContentHash::of);
        self.record(&entry);
    }

    pub fn noticed_since_last_version(&self, path: &NotePath, after: Option<&str>) {
        let newest = self.vault().history(path).into_iter().next();
        let before = newest.and_then(|s| self.vault().read_snapshot(&s).ok());
        self.noticed(path, before.as_deref(), after);
    }

    fn only_what_it_did_to_untrusted(&self, path: &NotePath, before: Option<&str>, after: Option<&str>) -> OriginRecord {
        let Some(before) = before else { return OriginRecord::default() };
        let doubtful = self.doubtful_statements(path, before);
        record_typing(before, after.unwrap_or_default(), &|s| doubtful.contains(&s.id))
    }

    pub(crate) fn keep_if_new(&self, path: &NotePath, text: &str, at: i64) -> Result<(), String> {
        let newest = self.vault().history(path).into_iter().next().and_then(|s| self.vault().read_snapshot(&s).ok());
        if newest.as_deref() != Some(text) {
            self.vault().snapshot(path, text, at, true).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn log_session(&self, session: &Session, phase: &str) -> Result<(), String> {
        let actor = Actor::unverified_agent(&format!("shell:{}", session.agent), session.agent.clone(), Via::Cli, &self.device().id);
        let mut entry = LedgerEntry::new(actor, Op::Session, self.now_ms());
        entry.other.insert(DURING.into(), vec![session.id.clone()].into());
        entry.other.insert(PHASE.into(), phase.into());
        self.append_to_log(&entry)
    }

    fn forget_session(&self, id: &str) {
        let of_session = |file: &NotePath| file.file_name().split_once('.').is_some_and(|(session, _)| session == id);
        for file in self.session_files().into_iter().filter(of_session) {
            self.forget_file(&file);
        }
    }

    pub(crate) fn session_files(&self) -> Vec<NotePath> {
        self.vault().storage().list_under(SESSIONS_DIR).unwrap_or_default()
    }

    pub(crate) fn forget_file(&self, file: &NotePath) {
        #[expect(clippy::let_underscore_must_use, reason = "one left behind is forgotten after a day")]
        let _ = self.vault().storage().remove(file);
    }

    pub(crate) fn write_json(&self, file: &NotePath, value: &impl Serialize) -> Result<(), String> {
        let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
        self.vault().storage().write_atomic(file, &text).map_err(|e| e.to_string())
    }

    pub(crate) fn read_json<T: for<'de> Deserialize<'de>>(&self, file: &NotePath) -> Option<T> {
        serde_json::from_str(&self.vault().storage().read(file).ok()?).ok()
    }
}

impl LedgerEntry {
    pub(crate) fn happened_during(&mut self, sessions: &[Session]) {
        if !sessions.is_empty() {
            self.other.insert(DURING.into(), sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().into());
        }
    }
}

pub(crate) fn sessions_under_way(entry: &LedgerEntry) -> impl Iterator<Item = &str> {
    entry.other.get(DURING).and_then(serde_json::Value::as_array).into_iter().flatten().filter_map(serde_json::Value::as_str)
}

pub(crate) fn is_change_during(entry: &LedgerEntry, session: &str) -> bool {
    entry.op != Op::Session && sessions_under_way(entry).any(|s| s == session)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChangedBy {
    Anyone,
    ItsCommand,
    TheAgent,
}

impl ChangedBy {
    pub(crate) fn of(entry: &LedgerEntry) -> Self {
        match entry.op {
            Op::Observe if entry.other.contains_key(BY_COMMAND) => Self::ItsCommand,
            Op::Observe => Self::Anyone,
            _ => Self::TheAgent,
        }
    }
}
