// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashSet;
use std::path::Path;
use std::time::UNIX_EPOCH;

use quire_vault::NotePath;
use serde::{Deserialize, Serialize};

use crate::actor::{Actor, ActorKind, Op, SourceRef};
use crate::ledger::LedgerEntry;
use crate::origin_index::VersionLeft;
use crate::origin_store::{Given, Recorded};
use crate::sessions::{NotesAtStart, SESSIONS_DIR, Session};
use crate::store::AgentStore;

const TOOL_FORGOTTEN_AFTER_MS: i64 = 15 * 60_000;
const FILE_TIMES_ARE_THIS_COARSE_MS: i64 = 2_000;
const HOOKS_START_THIS_LATE_MS: i64 = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCall {
    Writes(NotePath),
    RunsACommand,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolEnd {
    pub failed: bool,
    pub ran_since: Option<i64>,
    pub note_before: Option<String>,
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

#[cfg(unix)]
fn moved_or_written_at(file: &Path) -> Option<i64> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(file).ok()?;
    Some(meta.ctime() * 1_000 + meta.ctime_nsec() / 1_000_000)
}

#[cfg(not(unix))]
const fn moved_or_written_at(_: &Path) -> Option<i64> {
    None
}

impl AgentStore {
    pub fn tool_starts(&self, session: &Session, call_id: &str, call: ToolCall) -> Result<(), String> {
        let noticed = match &call {
            ToolCall::Writes(path) => {
                let at_start = self.notes_at_start(&session.id);
                if let Ok(at_start) = &at_start {
                    self.remember_if_the_vault_doesnt_list_it(session, at_start, path)?;
                    self.notice_change_since_start(session, at_start, path, &[]);
                }
                if let Some(text) = self.text_now(path).map_err(|e| e.to_string())?.filter(|_| !self.is_locked(path)) {
                    self.keep_if_new(path, &text, self.now_ms())?;
                }
                at_start.map(drop)
            }
            ToolCall::RunsACommand => {
                self.notes_at_start(&session.id).map(|at_start| self.notice_changes(session, &at_start, |_| Vec::new()))
            }
        };
        self.write_json(&tool_file(&session.id, call_id), &Running { call, since: self.now_ms() })?;
        noticed
    }

    pub fn tool_ended(&self, actor: &Actor, session: &Session, call_id: &str, call: &ToolCall, end: &ToolEnd) {
        let mark = tool_file(&session.id, call_id);
        match call {
            ToolCall::Writes(path) if end.failed => {
                self.forget_file(&mark);
                let Some(at_start) = self.notes_at_start_or_tell(session) else { return };
                self.notice_change_since_start(session, &at_start, path, &[]);
            }
            ToolCall::Writes(path) => {
                if let Some(before) = &end.note_before {
                    self.log_typed_before_the_tool_ran(session, path, before);
                }
                self.log_tool_write(actor, session, path);
            }
            ToolCall::RunsACommand => {
                let marked_at = self.read_json::<Running>(&mark).map(|r| r.since);
                let running = self.sessions_running_a_command();
                self.forget_file(&mark);
                let Some(at_start) = self.notes_at_start_or_tell(session) else { return };
                self.notice_changes(session, &at_start, |path| {
                    let waited = marked_at.zip(end.ran_since);
                    let typed_while_it_waited = waited.zip(self.changed_at(path)).is_some_and(|((marked_at, ran_since), changed_at)| {
                        marked_at - FILE_TIMES_ARE_THIS_COARSE_MS <= changed_at && changed_at < ran_since - HOOKS_START_THIS_LATE_MS
                    });
                    if typed_while_it_waited { Vec::new() } else { running.clone() }
                });
            }
        }
        self.forget_file(&mark);
    }

    pub fn turn_ended(&self, session: &Session) {
        self.forget_running_tools(session);
        if let Some(at_start) = self.notes_at_start_or_tell(session) {
            self.notice_changes(session, &at_start, |_| Vec::new());
        }
    }

    pub(crate) fn forget_running_tools(&self, session: &Session) {
        let of_session = format!("{}.tool.", session.id);
        for mark in self.session_files().into_iter().filter(|f| f.file_name().starts_with(&of_session)) {
            self.forget_file(&mark);
        }
    }

    fn changed_at(&self, path: &NotePath) -> Option<i64> {
        let storage = self.vault().storage();
        let written = storage.modified(path).ok()?.duration_since(UNIX_EPOCH).ok()?;
        let written = i64::try_from(written.as_millis()).ok()?;
        Some(written.max(storage.absolute(path).and_then(|file| moved_or_written_at(&file)).unwrap_or(written)))
    }

    fn version_known_in(&self, session: &Session, path: &NotePath) -> Option<VersionLeft> {
        self.known_version(session, &self.notes_at_start_or_tell(session)?, path)
    }

    fn notes_at_start_or_tell(&self, session: &Session) -> Option<NotesAtStart> {
        let notes = self.notes_at_start(&session.id);
        if let Err(e) = &notes {
            self.vault().tell_once(&NotePath::new(SESSIONS_DIR), || {
                format!("Quire can't tell what this session changes in your notes ({e}), so its report and undo may miss changes.")
            });
        }
        notes.ok()
    }

    fn log_typed_before_the_tool_ran(&self, session: &Session, path: &NotePath, before: &str) {
        let Some(known) = self.version_known_in(session, path) else { return };
        let Some(known) = self.text_of(path, &known) else { return };
        let before = if known.contains("\r\n") { before.replace("\r\n", "\n").replace('\n', "\r\n") } else { before.to_string() };
        self.log_noticed(path, Some(&known), Some(&before), &[]);
    }

    fn log_tool_write(&self, actor: &Actor, session: &Session, path: &NotePath) {
        let Ok(after) = self.text_now(path) else { return };
        let Some(known) = self.version_known_in(session, path) else { return };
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

    fn notice_changes(&self, session: &Session, at_start: &NotesAtStart, by_commands_of: impl Fn(&NotePath) -> Vec<Session>) {
        let Ok(notes) = self.vault().notes() else { return };
        let touched = |path: &NotePath| {
            let is_new = !at_start.contains_key(path);
            is_new || self.changed_at(path).is_some_and(|at| at + FILE_TIMES_ARE_THIS_COARSE_MS >= session.started)
        };
        let here: HashSet<&NotePath> = notes.iter().collect();
        let gone = at_start.keys().filter(|p| !here.contains(p));
        for path in notes.iter().filter(|p| touched(p)).chain(gone) {
            self.notice_change_since_start(session, at_start, path, &by_commands_of(path));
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
