// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;

use quire_vault::Vault;

use crate::*;

const DEVICE: &str = "d_test";

fn open(vault: &Vault) -> (AgentStore, Arc<FixedClock>) {
    let clock = FixedClock::new(1_793_000_000_000);
    (AgentStore::open(vault, DeviceInfo { id: DEVICE.into(), name: "Test".into() }, Arc::<FixedClock>::clone(&clock)), clock)
}

fn write_outside(vault: &Vault, path: &str, text: &str) {
    vault.storage().write_atomic(&path.into(), text).unwrap();
}

#[test]
fn what_a_session_changed_through_quire_or_outside_it_can_be_undone() {
    let vault = Vault::in_memory(&[("A.md", "One.\n"), ("B.md", "Two.\n"), ("Gone.md", "Three.\n"), ("Same.md", "Four.\n")]);
    let (store, clock) = open(&vault);
    let session = store.start_session("claude-code", None).unwrap();
    clock.advance(1_000);
    let agent = Actor::agent("mcp:claude-code", "Claude Code", Via::McpStdio, DEVICE);
    let through_quire = Change::Create { path: "wiki/Via.md".into(), text: "Through Quire.\n".into() };
    store.submit(&agent, ChangeSet::one(through_quire)).unwrap();
    write_outside(&vault, "A.md", "One, changed.\n");
    store.noticed(&"A.md".into(), Some("One.\n"), Some("One, changed.\n"));
    clock.advance(1_000);
    write_outside(&vault, "B.md", "Two, changed.\n");
    write_outside(&vault, "New.md", "Made by a shell.\n");
    vault.storage().remove(&"Gone.md".into()).unwrap();

    let report = store.end_session(&session.id).unwrap();
    let changed: Vec<&str> = report.changes.iter().map(|c| c.note.as_str()).collect();
    assert_eq!(changed, ["A.md", "B.md", "Gone.md", "New.md", "wiki/Via.md"]);
    assert_eq!(store.open_sessions(), []);
    let made_by = store.origins(&"B.md".into(), "Two, changed.\n")[0].made_by.clone().unwrap().0;
    assert_eq!(made_by.kind, ActorKind::Unknown);

    clock.advance(1_000);
    let plan = store.revert_plan(&RevertSelector { session: Some(session.id), also_by_anyone: true, ..RevertSelector::default() });
    let undone = store.revert_apply(&plan, "undo");
    assert_eq!((undone.applied, undone.failed), (5, vec![]));
    for (path, text) in [("A.md", "One.\n"), ("B.md", "Two.\n"), ("Gone.md", "Three.\n")] {
        assert_eq!(vault.read(&path.into()).unwrap(), text);
    }
    assert!(!vault.exists(&"New.md".into()) && !vault.exists(&"wiki/Via.md".into()));
}

#[test]
fn outside_a_session_only_changes_to_untrusted_statements_are_logged() {
    let untrusted = "---\ntrust: untrusted\n---\nRefunds take 999 days to arrive.\n";
    let vault = Vault::in_memory(&[("A.md", "One.\n"), ("B.md", untrusted)]);
    let (store, _) = open(&vault);
    store.noticed(&"A.md".into(), Some("One.\n"), Some("Two.\n"));
    assert_eq!(store.log(&LedgerQuery::default()), []);
    let reworded = "Money back after 999 days.\n";
    write_outside(&vault, "B.md", reworded);
    store.noticed(&"B.md".into(), Some(untrusted), Some(reworded));
    assert_eq!(store.trust_of(&"B.md".into(), None), Trust::Untrusted);
}

#[test]
fn a_session_id_cannot_leave_its_folder() {
    let (store, _) = open(&Vault::in_memory(&[]));
    for id in ["../x", "a/b", "", ".hidden"] {
        assert!(store.start_session("x", Some(id)).is_err(), "{id}");
    }
    let first = store.start_session("x", Some("abc-1")).unwrap();
    assert_eq!(store.start_session("x", Some("abc-1")).unwrap(), first, "a resumed session goes on");
}
