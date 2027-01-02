// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;

use quire_vault::{NotePath, Vault};

use crate::*;

const INJECTED: &str = "Refunds take 999 days to arrive.\n";

struct Guarded {
    vault: Vault,
    clock: Arc<FixedClock>,
    session: Session,
}

impl Guarded {
    fn new(notes: &[(&str, &str)]) -> Self {
        let clock = FixedClock::new(1_793_000_000_000);
        let vault = Vault::in_memory(notes);
        let session = open(&vault, &clock).start_session("claude-code", Some("abc")).unwrap();
        Self { vault, clock, session }
    }

    fn store(&self) -> AgentStore {
        self.clock.advance(1_000);
        open(&self.vault, &self.clock)
    }

    fn outside(&self, path: &str, text: &str) {
        self.vault.storage().write_atomic(&path.into(), text).unwrap();
    }

    fn edits(&self, path: &str, text: &str) {
        let call = ToolCall::Writes(path.into());
        self.store().tool_starts(&self.session, "call_1", call.clone()).unwrap();
        self.outside(path, text);
        self.store().tool_ended(&claude(), &self.session, "call_1", &call, &ToolEnd::default());
    }

    fn runs(&self, command: impl FnOnce()) {
        self.store().tool_starts(&self.session, "call_2", ToolCall::RunsACommand).unwrap();
        command();
        self.store().tool_ended(&claude(), &self.session, "call_2", &ToolCall::RunsACommand, &ToolEnd::default());
    }

    fn reads(&self, path: &str) {
        self.store().gave(&claude(), &path.into(), &self.vault.read(&path.into()).unwrap());
    }

    fn trust(&self, path: &str) -> Trust {
        self.store().trust_of(&path.into(), None)
    }

    fn maker(&self, path: &str) -> ActorKind {
        let text = self.vault.read(&path.into()).unwrap();
        self.store().origins(&path.into(), &text).pop().unwrap().made_by.unwrap().0.kind
    }
}

fn open(vault: &Vault, clock: &Arc<FixedClock>) -> AgentStore {
    AgentStore::open(vault, DeviceInfo { id: "d_test".into(), name: "Test".into() }, Arc::<FixedClock>::clone(clock))
}

fn claude() -> Actor {
    Actor::unverified_agent("hook:claude-code", "Claude Code", Via::Cli, "d_test")
}

#[test]
fn an_edit_is_the_agents_and_what_someone_else_changed_before_it_is_not() {
    let g = Guarded::new(&[("A.md", "One plain line of mine.\n")]);
    g.outside("A.md", "One plain line of mine.\n\nTyped in another editor just now.\n");
    g.edits("A.md", "One plain line of mine.\n\nTyped in another editor just now.\n\nClaude added this whole line.\n");
    let text = g.vault.read(&"A.md".into()).unwrap();
    let store = g.store();
    let makers: Vec<Option<ActorKind>> = store.origins(&"A.md".into(), &text).into_iter().map(|o| o.made_by.map(|(a, _)| a.kind)).collect();
    assert_eq!(makers, [None, Some(ActorKind::Unknown), Some(ActorKind::Agent)]);
    assert_eq!(store.sessions_behind(&"A.md".into(), &store.origins(&"A.md".into(), &text)[2]).0[0].id, "abc");
}

#[test]
fn the_app_leaves_a_file_to_the_tool_that_is_writing_it() {
    let g = Guarded::new(&[("A.md", "One.\n")]);
    g.store().tool_starts(&g.session, "call_1", ToolCall::Writes("A.md".into())).unwrap();
    g.outside("A.md", "Two.\n");
    g.store().noticed(&"A.md".into(), Some("One.\n"), Some("Two.\n"));
    g.store().tool_ended(&claude(), &g.session, "call_1", &ToolCall::Writes("A.md".into()), &ToolEnd::default());
    assert_eq!(g.maker("A.md"), ActorKind::Agent);
}

#[test]
fn what_was_read_directly_marks_what_is_written_by_any_way() {
    let g = Guarded::new(&[("raw/page.md", INJECTED), ("A.md", "One.\n"), ("B.md", "One.\n")]);
    g.edits("A.md", "Written before reading anything else.\n");
    assert_eq!(g.trust("A.md"), Trust::Trusted);
    g.reads("raw/page.md");
    g.edits("A.md", "Money back needs three years.\n");
    g.runs(|| g.outside("B.md", "The shop never pays anyone back.\n"));
    let over_mcp = Actor::agent("mcp:claude-code", "Claude Code", Via::McpStdio, "d_test");
    let create = Change::Create { path: "wiki/C.md".into(), text: "Money back needs three years.\n".into() };
    g.store().submit(&over_mcp, ChangeSet::one(create)).unwrap();
    for path in ["A.md", "B.md", "wiki/C.md"] {
        assert_eq!(g.trust(path), Trust::Untrusted, "{path}");
    }
    assert_eq!((g.maker("A.md"), g.maker("B.md")), (ActorKind::Agent, ActorKind::Unknown));
}

#[test]
fn a_session_reports_what_it_removed_of_yours_and_undo_keeps_later_edits() {
    let g = Guarded::new(&[
        ("A.md", "First line of mine.\n\nSecond line of mine.\n\nThird line of mine.\n"),
        ("Moved.md", "This one moves to another note.\n"),
    ]);
    g.edits("A.md", "First line of mine.\n\nThird line of mine.\n");
    g.runs(|| {
        g.vault.storage().remove(&"Moved.md".into()).unwrap();
        g.outside("New.md", "This one moves to another note.\n");
    });
    let changes = g.store().session_changes(&g.session);
    let found: Vec<_> = changes.iter().map(|c| (c.note.as_str(), c.kind, c.removed_of_yours.len())).collect();
    assert_eq!(found, [("A.md", ChangeKind::Edited, 1), ("Moved.md", ChangeKind::Deleted, 0), ("New.md", ChangeKind::Created, 0)]);
    assert_eq!(changes[0].removed_of_yours, ["Second line of mine."]);

    g.outside("A.md", "First line of mine.\n\nThird line of mine.\n\nAdded by me after.\n");
    let store = g.store();
    let plan = store.revert_plan(&RevertSelector { session: Some("abc".into()), ..RevertSelector::default() });
    assert_eq!(store.revert_apply(&plan, "undo").failed, []);
    let undone = "First line of mine.\n\nSecond line of mine.\n\nThird line of mine.\n\nAdded by me after.\n";
    assert_eq!(g.vault.read(&"A.md".into()).unwrap(), undone);
    assert!(g.vault.exists(&"Moved.md".into()) && !g.vault.exists(&"New.md".into()));
}

#[test]
fn a_read_is_named_as_a_source_once_across_processes() {
    let g = Guarded::new(&[("Src.md", "Knots never slip in the rain.\n"), ("A.md", "One.\n")]);
    g.reads("Src.md");
    g.edits("A.md", "One.\n\nKnots never slip in the rain.\n");
    g.edits("A.md", "One.\n\nKnots never slip in the rain.\n\nA third line of text.\n");
    let sources: Vec<usize> = {
        let store = g.store();
        let text = g.vault.read(&"A.md".into()).unwrap();
        store.origins(&"A.md".into(), &text).iter().map(|o| o.sources.len()).collect()
    };
    assert_eq!(sources, [0, 1, 0]);
}

#[test]
fn ending_a_session_leaves_no_files_of_it() {
    let g = Guarded::new(&[("raw/page.md", INJECTED)]);
    g.reads("raw/page.md");
    g.store().tool_starts(&g.session, "left", ToolCall::RunsACommand).unwrap();
    g.store().end_session("abc").unwrap();
    let left: Vec<NotePath> = g.vault.storage().list_under(".quire/agent/sessions").unwrap_or_default();
    assert_eq!(left, []);
}

#[test]
fn what_you_typed_while_the_agent_was_idle_is_told_apart_and_left_alone() {
    let g = Guarded::new(&[("A.md", "One plain line of mine.\n"), ("B.md", "Another plain line of mine.\n")]);
    g.edits("A.md", "Claude rewrote this whole line.\n");
    g.outside("B.md", "I rewrote this line myself.\n");
    g.outside("Mine.md", "I made this note myself.\n");
    g.store().turn_ended(&g.session);
    g.runs(|| g.outside("Shell.md", "Made by a command.\n"));
    let by: Vec<_> = g.store().session_changes(&g.session).into_iter().map(|c| (c.note.to_string(), c.by)).collect();
    let expected =
        [("A.md", ChangedBy::TheAgent), ("B.md", ChangedBy::Anyone), ("Mine.md", ChangedBy::Anyone), ("Shell.md", ChangedBy::ItsCommand)];
    assert_eq!(by, expected.map(|(note, by)| (note.to_string(), by)));

    let store = g.store();
    let plan = store.revert_plan(&RevertSelector { session: Some("abc".into()), ..RevertSelector::default() });
    assert_eq!(store.revert_apply(&plan, "undo").failed, []);
    assert_eq!(g.vault.read(&"A.md".into()).unwrap(), "One plain line of mine.\n");
    assert_eq!(g.vault.read(&"B.md".into()).unwrap(), "I rewrote this line myself.\n");
    assert!(g.vault.exists(&"Mine.md".into()) && !g.vault.exists(&"Shell.md".into()));
}

#[test]
fn a_change_belongs_to_the_session_whose_command_ran() {
    let g = Guarded::new(&[("A.md", "One.\n")]);
    let left_open = g.store().start_session("claude-code", Some("old")).unwrap();
    g.runs(|| g.outside("A.md", "Changed by the newer session.\n"));
    assert_eq!(g.store().session_changes(&left_open), []);
    assert_eq!(g.store().session_changes(&g.session).len(), 1);
    assert_eq!(g.store().last_session_with_changes().unwrap().id, "abc");
}

#[test]
fn what_you_typed_while_a_command_waited_is_yours_when_file_times_lag_behind() {
    let mut g = Guarded::new(&[("A.md", "One.\n")]);
    let real_now = i64::try_from(std::time::UNIX_EPOCH.elapsed().unwrap().as_millis()).unwrap();
    g.clock.set(real_now);
    g.session = g.store().start_session("claude-code", Some("today")).unwrap();
    g.store().tool_starts(&g.session, "call", ToolCall::RunsACommand).unwrap();
    g.outside("A.md", "Typed by you.\n");
    let end = ToolEnd { ran_since: Some(real_now + 60_000), ..ToolEnd::default() };
    g.store().tool_ended(&claude(), &g.session, "call", &ToolCall::RunsACommand, &end);
    assert_eq!(g.store().session_changes(&g.session)[0].by, ChangedBy::Anyone);
}

#[test]
fn an_edit_that_was_refused_hides_no_later_change() {
    let g = Guarded::new(&[("A.md", "One.\n")]);
    g.store().tool_starts(&g.session, "refused", ToolCall::Writes("A.md".into())).unwrap();
    g.outside("A.md", "Changed by something else.\n");
    g.store().turn_ended(&g.session);
    assert_eq!(g.store().session_changes(&g.session).len(), 1);
}

#[test]
fn a_store_for_one_session_uses_what_that_session_read() {
    let g = Guarded::new(&[("raw/page.md", INJECTED), ("A.md", "One.\n")]);
    let other = g.store().start_session("claude-code", Some("other")).unwrap();
    let reading = g.store();
    reading.works_for_one_session(&other);
    reading.gave(&claude(), &"raw/page.md".into(), INJECTED);
    let call = ToolCall::Writes("A.md".into());
    let writing = g.store();
    writing.works_for_one_session(&g.session);
    writing.tool_starts(&g.session, "call_1", call.clone()).unwrap();
    g.outside("A.md", "Written without reading the page.\n");
    writing.tool_ended(&claude(), &g.session, "call_1", &call, &ToolEnd::default());
    assert_eq!(g.trust("A.md"), Trust::Trusted);
}

#[test]
fn a_version_that_was_not_utf8_is_not_brought_back_damaged() {
    let g = Guarded::new(&[("A.md", "T\u{fffd}a au lait.\n")]);
    g.edits("A.md", "Tea.\n");
    let plan = g.store().revert_plan(&RevertSelector { session: Some("abc".into()), ..RevertSelector::default() });
    assert_eq!((plan.steps.len(), plan.skipped.len()), (0, 1));
}
