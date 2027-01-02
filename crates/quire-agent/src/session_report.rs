// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, HashSet};

use quire_vault::{ContentHash, NotePath};

use crate::actor::{ActorKind, Op};
use crate::ledger::{LedgerEntry, LedgerQuery};
use crate::origin_index::StatementOrigin;
use crate::sessions::{ChangedBy, SESSIONS_DIR, Session, is_change_during, sessions_under_way};
use crate::statement::statements;
use crate::store::AgentStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Created,
    Edited,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteChange {
    pub note: NotePath,
    pub kind: ChangeKind,
    pub by: ChangedBy,
    pub removed_of_yours: Vec<String>,
}

fn told_file(session: &str) -> NotePath {
    NotePath::new(format!("{SESSIONS_DIR}/{session}.told"))
}

impl AgentStore {
    pub fn session_changes(&self, session: &Session) -> Vec<NoteChange> {
        let mut before: BTreeMap<NotePath, (Option<ContentHash>, ChangedBy)> = BTreeMap::new();
        for e in self.entries_during(session) {
            let by = ChangedBy::of(&e);
            let mut changed = |note: NotePath, hash: Option<ContentHash>| {
                let first = before.entry(note).or_insert_with(|| (hash.clone(), by));
                if by > ChangedBy::Anyone && first.1 == ChangedBy::Anyone {
                    first.0 = hash;
                }
                first.1 = first.1.max(by);
            };
            if let Some(to) = e.to {
                changed(to, None);
            }
            if let Some(path) = e.path {
                changed(path, e.before);
            }
        }
        let after: BTreeMap<NotePath, Option<String>> = before.keys().map(|p| (p.clone(), self.text_now(p).ok().flatten())).collect();
        let still_somewhere: HashSet<_> = after.values().flatten().flat_map(|t| statements(t)).map(|s| s.id).collect();
        let changes = before.into_iter().filter_map(|(note, (hash, by))| {
            let now = after.get(&note)?.as_deref();
            let kind = match (&hash, now) {
                (None, None) => return None,
                (Some(hash), Some(now)) if ContentHash::of(now) == *hash => return None,
                (None, Some(_)) => ChangeKind::Created,
                (Some(_), None) => ChangeKind::Deleted,
                (Some(_), Some(_)) => ChangeKind::Edited,
            };
            let was = hash.and_then(|h| self.text_at_version(&note, &h)).unwrap_or_default();
            let removed = self
                .with_origins(|index| index.origins(&note, &was))
                .into_iter()
                .filter(|o| !still_somewhere.contains(&o.id) && self.may_be_yours(&note, o));
            let removed_of_yours = removed.map(|o| was[o.range].to_string()).collect();
            Some(NoteChange { note, kind, by, removed_of_yours })
        });
        changes.collect()
    }

    fn entries_during(&self, session: &Session) -> impl Iterator<Item = LedgerEntry> {
        let since_it_started = LedgerQuery { since: Some(session.started), ..LedgerQuery::default() };
        let id = session.id.clone();
        self.log_here(&since_it_started).into_iter().filter(move |e| is_change_during(e, &id))
    }

    pub fn changed_since_last_told(&self, session: &Session) -> bool {
        let file = told_file(&session.id);
        let told = self.read_json::<Option<i64>>(&file).flatten();
        let newest = self.entries_during(session).filter(|e| ChangedBy::of(e) > ChangedBy::Anyone).map(|e| e.at).max();
        let is_news = newest > told;
        if is_news && let Err(e) = self.write_json(&file, &newest) {
            self.vault().tell_once(&file, || format!("Quire couldn't note what it told you about this session: {e}"));
        }
        is_news
    }

    pub fn last_session_with_changes(&self) -> Option<Session> {
        self.newest_sessions().into_iter().find(|s| self.entries_during(s).any(|e| ChangedBy::of(&e) > ChangedBy::Anyone))
    }

    pub fn logged_session(&self, id: &str) -> Option<Session> {
        self.newest_sessions().into_iter().find(|s| s.id == id)
    }

    pub fn newest_sessions(&self) -> Vec<Session> {
        let as_session =
            |e: &LedgerEntry| Some(Session { id: sessions_under_way(e).next()?.to_string(), agent: e.actor.label.clone(), started: e.at });
        let starts = |e: &LedgerEntry| e.op == Op::Session && e.other.get("phase").and_then(|p| p.as_str()) == Some("start");
        let mut first_starts: Vec<Session> = Vec::new();
        for session in self.log_here(&LedgerQuery::default()).iter().filter(|e| starts(e)).filter_map(as_session) {
            if !first_starts.iter().any(|s| s.id == session.id) {
                first_starts.push(session);
            }
        }
        first_starts.reverse();
        first_starts
    }

    pub fn sessions_behind(&self, path: &NotePath, statement: &StatementOrigin) -> (Vec<Session>, ChangedBy) {
        let (ids, by) = self.with_origins(|index| index.sessions_behind(path, &statement.id));
        (ids.iter().filter_map(|id| self.logged_session(id)).collect(), by)
    }

    fn may_be_yours(&self, path: &NotePath, statement: &StatementOrigin) -> bool {
        statement.made_by.as_ref().is_none_or(|(actor, _)| match actor.kind {
            ActorKind::Human => true,
            ActorKind::Unknown => self.with_origins(|index| index.sessions_behind(path, &statement.id)).1 == ChangedBy::Anyone,
            _ => false,
        })
    }
}
