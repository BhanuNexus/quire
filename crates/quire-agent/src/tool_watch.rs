// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashSet;
use std::time::{Duration, UNIX_EPOCH};

use quire_vault::NotePath;
use serde::{Deserialize, Serialize};

use crate::actor::{Actor, ActorKind, Op, SourceRef};
use crate::ledger::LedgerEntry;
use crate::origin_index::VersionLeft;
use crate::origin_store::{Given, Recorded};
use crate::sessions::{SESSIONS_DIR, Session};
use crate::store::AgentStore;

const TOOL_FORGOTTEN_AFTER_MS: i64 = 15 * 60_000;
const FILE_TIMES_ARE_THIS_COARSE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCall {
    Writes(NotePath),
    RunsACommand,
}

#[derive(Serialize, Deserialize)]
struct Running {
    call: ToolCall,
    since: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum ReadLine {
    Gave(Box<Given>),
    RecordedUntil { recorded_until: i64 },
}

fn tool_file(session: &str, call_id: &str) -> NotePath {
    let call_id: String = call_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(80).collect();
    NotePath::new(format!("{SESSIONS_DIR}/{session}.tool.{call_id}"))
}

fn reads_file(session: &str) -> NotePath {
    NotePath::new(format!("{SESSIONS_DIR}/{session}.reads"))
}

impl AgentStore {
    pub fn tool_starts(&self, session: &Session, call_id: &str, call: ToolCall) -> Result<(), String> {
        match &call {
            ToolCall::Writes(path) => {
                let at_start = self.notes_at_start(&session.id).unwrap_or_default();
                self.notice_change_since_start(session, &at_start, path);
                if let Some(text) = self.text_now(path).map_err(|e| e.to_string())?.filter(|_| !self.is_locked(path)) {
                    self.keep_if_new(path, &text, self.now_ms())?;
                }
            }
            ToolCall::RunsACommand => self.notice_changes(session),
        }
        self.write_json(&tool_file(&session.id, call_id), &Running { call, since: self.now_ms() })
    }

    pub fn tool_ended(&self, actor: &Actor, session: &Session, call_id: &str, call: &ToolCall) {
        match call {
            ToolCall::Writes(path) => self.log_tool_write(actor, session, path),
            ToolCall::RunsACommand => self.notice_changes(session),
        }
        self.forget_file(&tool_file(&session.id, call_id));
    }

    pub fn turn_ended(&self, session: &Session) {
        let of_session = format!("{}.tool.", session.id);
        let marks = self.session_files().into_iter().filter(|f| f.file_name().starts_with(&of_session));
        let is_write = |f: &NotePath| self.read_json::<Running>(f).is_some_and(|r| matches!(r.call, ToolCall::Writes(_)));
        let (interrupted_writes, commands): (Vec<_>, Vec<_>) = marks.partition(is_write);
        for mark in &interrupted_writes {
            self.forget_file(mark);
        }
        self.notice_changes(session);
        for mark in &commands {
            self.forget_file(mark);
        }
    }

    fn log_tool_write(&self, actor: &Actor, session: &Session, path: &NotePath) {
        let Ok(after) = self.text_now(path) else { return };
        let known = self.known_version(session, &self.notes_at_start(&session.id).unwrap_or_default(), path);
        if self.is_locked(path) || VersionLeft::from(after.as_deref().map(quire_vault::ContentHash::of)) == known {
            return;
        }
        let before = self.text_of(path, &known);
        let sources = self.sources_of_change(actor, &[]);
        let text = after.as_deref().unwrap_or_default();
        let Recorded { origin, trust } = self.record_of(actor, path, before.as_deref(), text, &self.basis(&sources));
        let op = match (&before, &after) {
            (None, _) => Op::Create,
            (_, None) => Op::Delete,
            _ => Op::Write,
        };
        let mut entry = LedgerEntry::new(actor.clone(), op, self.now_ms()).path(path);
        entry.origin = origin;
        entry.happened_during(std::slice::from_ref(session));
        self.log_written_file(entry, before.as_deref(), after.as_deref(), trust, &sources);
    }

    fn notice_changes(&self, session: &Session) {
        let at_start = self.notes_at_start(&session.id).unwrap_or_default();
        let Ok(notes) = self.vault().notes() else { return };
        let started = UNIX_EPOCH + Duration::from_millis(session.started.unsigned_abs());
        let touched = |path: &NotePath| {
            let is_new = !at_start.contains_key(path);
            is_new || self.vault().storage().modified(path).is_ok_and(|at| at + FILE_TIMES_ARE_THIS_COARSE >= started)
        };
        for path in notes.iter().filter(|p| touched(p)) {
            self.notice_change_since_start(session, &at_start, path);
        }
        let here: HashSet<&NotePath> = notes.iter().collect();
        for path in at_start.keys().filter(|p| !here.contains(p)) {
            self.notice_change_since_start(session, &at_start, path);
        }
    }

    fn running_tools(&self) -> Vec<(String, ToolCall)> {
        let running = |file: NotePath| {
            let (session, _) = file.file_name().split_once(".tool.")?;
            let tool = self.read_json::<Running>(&file)?;
            (self.now_ms() - tool.since < TOOL_FORGOTTEN_AFTER_MS).then(|| (session.to_string(), tool.call))
        };
        self.session_files().into_iter().filter_map(running).collect()
    }

    pub(crate) fn is_being_written_by_a_tool(&self, path: &NotePath) -> bool {
        self.running_tools().iter().any(|(_, call)| matches!(call, ToolCall::Writes(p) if p == path))
    }

    pub(crate) fn sessions_running_a_command(&self) -> Vec<Session> {
        let running: HashSet<String> =
            self.running_tools().into_iter().filter(|(_, call)| *call == ToolCall::RunsACommand).map(|(session, _)| session).collect();
        if running.is_empty() {
            return Vec::new();
        }
        self.open_sessions().into_iter().filter(|s| running.contains(&s.id)).collect()
    }

    pub(crate) fn untrusted_read_by(&self, sessions: &[Session]) -> Vec<SourceRef> {
        let untrusted = |g: &Given| !g.source.trust.is_trusted();
        sessions.iter().flat_map(|s| self.given_in(s)).filter(untrusted).map(|g| g.source).collect()
    }

    pub(crate) fn sessions_of(&self, actor: &Actor) -> Vec<Session> {
        if actor.kind != ActorKind::Agent {
            return Vec::new();
        }
        if let Some(session) = self.only_session() {
            return vec![session.clone()];
        }
        let name = actor.policy_key().rsplit(':').next().unwrap_or_default();
        self.open_sessions().into_iter().filter(|s| s.agent == name).collect()
    }

    pub(crate) fn remember_in_sessions(&self, actor: &Actor, given: &Given) {
        for session in self.sessions_of(actor) {
            let same = |g: &Given| g.source == given.source && !g.recorded;
            if !self.given_in(&session).iter().any(same) {
                self.add_read_line(&session, &ReadLine::Gave(Box::new(given.clone())));
            }
        }
    }

    pub(crate) fn remember_recording(&self, actor: &Actor, recorded: &[Given]) {
        if recorded.iter().any(|g| g.source.trust.is_trusted()) {
            for session in self.sessions_of(actor) {
                self.add_read_line(&session, &ReadLine::RecordedUntil { recorded_until: self.now_ms() });
            }
        }
    }

    pub(crate) fn given_in_sessions(&self, actor: &Actor) -> Vec<Given> {
        self.sessions_of(actor).iter().flat_map(|s| self.given_in(s)).collect()
    }

    fn given_in(&self, session: &Session) -> Vec<Given> {
        let text = self.vault().storage().read(&reads_file(&session.id)).unwrap_or_default();
        let mut all: Vec<Given> = Vec::new();
        for line in text.lines().filter_map(|l| serde_json::from_str(l).ok()) {
            match line {
                ReadLine::Gave(given) => all.push(*given),
                ReadLine::RecordedUntil { recorded_until } => {
                    for g in all.iter_mut().filter(|g| g.at <= recorded_until) {
                        g.recorded = true;
                    }
                }
            }
        }
        all
    }

    fn add_read_line(&self, session: &Session, line: &ReadLine) {
        let added = serde_json::to_string(line)
            .map_err(|e| e.to_string())
            .and_then(|line| self.vault().storage().append_line(&reads_file(&session.id), &line).map_err(|e| e.to_string()));
        if let Err(e) = added {
            self.vault().tell_once(&reads_file(&session.id), || {
                format!("Quire couldn't note what an agent read ({e}), so what it writes next may miss its untrusted mark.")
            });
        }
    }
}
