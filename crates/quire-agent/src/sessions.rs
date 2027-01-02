// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet};

use quire_vault::{ContentHash, NotePath, VaultError};
use serde::{Deserialize, Serialize};

use crate::actor::{Actor, Op, Provenance, Trust, Via};
use crate::ledger::LedgerEntry;
use crate::origin::{Basis, OriginRecord, record_typing};
use crate::origin_index::VersionLeft;
use crate::origin_store::Recorded;
use crate::store::AgentStore;

const SESSIONS_DIR: &str = ".quire/agent/sessions";
const ABANDONED_AFTER_MS: i64 = 24 * 3_600_000;
pub(crate) const DURING: &str = "during";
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
    pub changed: BTreeSet<NotePath>,
}

type NotesAtStart = BTreeMap<NotePath, ContentHash>;

fn session_file(id: &str) -> NotePath {
    NotePath::new(format!("{SESSIONS_DIR}/{id}.json"))
}

fn notes_file(id: &str) -> NotePath {
    NotePath::new(format!("{SESSIONS_DIR}/{id}.notes"))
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
        let mut notes = NotesAtStart::new();
        for path in self.vault().notes().map_err(|e| e.to_string())? {
            let Some(text) = self.vault().read(&path).ok().filter(|_| !self.is_locked(&path)) else { continue };
            self.keep_if_new(&path, &text, now)?;
            notes.insert(path, ContentHash::of(&text));
        }
        let session = Session { id: id.clone(), agent: agent.trim().to_string(), started: now };
        self.write_json(&notes_file(&id), &notes)?;
        self.write_json(&session_file(&id), &session)?;
        self.log_session(&session, "start")?;
        Ok(session)
    }

    pub fn end_session(&self, id: &str) -> Result<SessionReport, String> {
        let Some(session) = self.open_sessions().into_iter().find(|s| s.id == id) else {
            return Err(format!("no session “{id}” is open in this vault"));
        };
        let at_start: NotesAtStart = self.read_json(&notes_file(id)).ok_or("the session's list of notes can't be read")?;
        let notes = self.vault().notes().map_err(|e| e.to_string())?;
        let all: BTreeSet<NotePath> = notes.into_iter().chain(at_start.keys().cloned()).collect();
        for path in &all {
            let known = self.logged_version(path, session.started).unwrap_or_else(|| at_start.get(path).cloned().into());
            let now = match self.vault().read(path) {
                Ok(text) => Some(text),
                Err(VaultError::NotFound(_)) => None,
                Err(_) => continue,
            };
            if VersionLeft::from(now.as_deref().map(ContentHash::of)) != known {
                let before = match &known {
                    VersionLeft::Text(hash) => self.text_at_version(path, hash),
                    VersionLeft::NoNote => None,
                };
                self.noticed(path, before.as_deref(), now.as_deref());
            }
        }
        self.log_session(&session, "end")?;
        let changed = self.log_here(&crate::LedgerQuery { since: Some(session.started), ..Default::default() });
        let changed = changed.into_iter().filter(|e| happened_during(e, id)).filter_map(|e| e.path).collect();
        self.forget_session(id);
        Ok(SessionReport { session, changed })
    }

    pub fn open_sessions(&self) -> Vec<Session> {
        let files = self.vault().storage().list_under(SESSIONS_DIR).unwrap_or_default();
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
        let after_hash = after.map(ContentHash::of);
        if before == after || self.is_locked(path) || self.logged_version(path, i64::MIN) == Some(after_hash.clone().into()) {
            return;
        }
        let during: Vec<String> = self.open_sessions().into_iter().map(|s| s.id).collect();
        let was_trusted = before.is_none_or(|b| self.doubtful_statements(path, b).is_empty() && self.trust_of(path, before).is_trusted());
        if during.is_empty() && was_trusted {
            return;
        }
        let outside = Actor::unknown(&self.device().id);
        let Recorded { origin, trust } = self.record_of(&outside, path, before, after.unwrap_or_default(), &Basis::default());
        let origin = if during.is_empty() { self.only_what_it_did_to_untrusted(path, before, after) } else { origin };
        if during.is_empty() && origin.is_empty() {
            return;
        }
        let now = self.now_ms();
        let mut entry = LedgerEntry::new(outside, Op::Observe, now).path(path);
        if let Some(before) = before {
            self.keep_version(path, before, now - 1, None);
            entry.snap_before = self.newest_snapshot(path);
        }
        if let Some(after) = after {
            self.keep_observed_version(path, after, now, trust);
            entry.snap_after = self.newest_snapshot(path);
        }
        entry.before = before.map(ContentHash::of);
        entry.after = after_hash;
        entry.origin = origin;
        if !during.is_empty() {
            entry.other.insert(DURING.into(), during.into());
        }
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

    fn keep_observed_version(&self, path: &NotePath, text: &str, at: i64, trust: Trust) {
        let provenance = Provenance { trust, ..Provenance::new(Actor::unknown(&self.device().id), Op::Observe, text, at) };
        self.keep_version(path, text, at, Some(&provenance.to_json()));
    }

    fn keep_if_new(&self, path: &NotePath, text: &str, at: i64) -> Result<(), String> {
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
        for file in [session_file(id), notes_file(id)] {
            #[expect(clippy::let_underscore_must_use, reason = "one left behind is forgotten after a day")]
            let _ = self.vault().storage().remove(&file);
        }
    }

    fn write_json(&self, file: &NotePath, value: &impl Serialize) -> Result<(), String> {
        let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
        self.vault().storage().write_atomic(file, &text).map_err(|e| e.to_string())
    }

    fn read_json<T: for<'de> Deserialize<'de>>(&self, file: &NotePath) -> Option<T> {
        serde_json::from_str(&self.vault().storage().read(file).ok()?).ok()
    }
}

pub(crate) fn happened_during(entry: &LedgerEntry, session: &str) -> bool {
    let sessions = entry.other.get(DURING).and_then(serde_json::Value::as_array);
    entry.op == Op::Observe && sessions.into_iter().flatten().any(|s| s.as_str() == Some(session))
}
