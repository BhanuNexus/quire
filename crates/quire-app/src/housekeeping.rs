// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::VecDeque;
use std::time::Duration;

use quire_agent::inbox::InboxItem;
use quire_vault::{LeftoverSweep, NotePath, Vault};

use crate::conversation_files;
use crate::jobs::{Budget, Job, JobCx, Needs, Step};
use crate::workspace::Workspace;

const FIRST_ROUND_AFTER: Duration = Duration::from_secs(10);
const ROUND_EVERY: Duration = Duration::from_hours(6);
const CONVERSATIONS_CHORE: &str = "Deleting old agent conversations";

#[derive(Debug, Clone, Copy)]
enum Chore {
    ExpireSuggestionsAndReadLog,
    DeleteOldConversations,
    SweepLeftoversOfCrashes,
    PackOlderVersions,
}

const ROUND: [Chore; 4] =
    [Chore::ExpireSuggestionsAndReadLog, Chore::DeleteOldConversations, Chore::SweepLeftoversOfCrashes, Chore::PackOlderVersions];

pub(crate) fn vault_opened(ws: &mut Workspace) {
    if let Some(vault) = ws.vault.clone() {
        ws.jobs.add(Box::new(Housekeeping::new(vault)));
    }
}

struct Housekeeping {
    vault: Vault,
    chores: VecDeque<Chore>,
    sweep: Option<LeftoverSweep>,
    notes_to_pack: Vec<NotePath>,
    next_round_in: Duration,
}

impl Housekeeping {
    fn new(vault: Vault) -> Self {
        Self { vault, chores: VecDeque::new(), sweep: None, notes_to_pack: Vec::new(), next_round_in: FIRST_ROUND_AFTER }
    }
}

impl Job for Housekeeping {
    fn id(&self) -> &'static str {
        "housekeeping"
    }

    fn budget(&self) -> Budget {
        Budget { cpu_ms_per_min: 3_000, max_calls_per_day: 0, needs: Needs::Any }
    }

    fn step(&mut self, cx: &JobCx) -> Step {
        if !cx.is_for(&self.vault) {
            return Step::Done;
        }
        if let Some(swept) = self.sweep.as_mut().and_then(LeftoverSweep::sweep_next_folder) {
            crate::dropped::leftover(swept.map(|_| ()));
            return Step::Continue;
        }
        if let Some(note) = self.notes_to_pack.pop() {
            pack_older_versions(cx, &note);
            return Step::Continue;
        }
        let Some(chore) = self.chores.pop_front() else {
            self.chores = ROUND.into();
            return Step::Idle(std::mem::replace(&mut self.next_round_in, ROUND_EVERY));
        };
        match chore {
            Chore::ExpireSuggestionsAndReadLog => {
                cx.agent.expire();
            }
            Chore::DeleteOldConversations => delete_old_conversations(cx),
            Chore::SweepLeftoversOfCrashes => self.sweep = LeftoverSweep::of(&cx.vault),
            Chore::PackOlderVersions => match cx.vault.notes_with_history() {
                Ok(notes) => self.notes_to_pack = notes,
                Err(e) => tell_not_packed(cx, &NotePath::new(".quire/history"), &e),
            },
        }
        Step::Continue
    }
}

fn pack_older_versions(cx: &JobCx, note: &NotePath) {
    if let Err(e) = cx.vault.pack_history(note, cx.agent.now_ms()) {
        tell_not_packed(cx, note, &e);
    }
}

fn tell_not_packed(cx: &JobCx, about: &NotePath, e: &quire_vault::VaultError) {
    cx.vault.tell_once(about, || {
        format!(
            "Quire couldn't pack the older versions of “{}” to save space ({e}). Nothing is lost; \
             check that the vault's .quire/history folder can be written.",
            about.stem()
        )
    });
}

fn delete_old_conversations(cx: &JobCx) {
    let Some(folder) = cx.vault.storage().absolute(&NotePath::new(conversation_files::FOLDER)) else { return };
    let failed = |message| InboxItem::JobFailed { job: CONVERSATIONS_CHORE.into(), message };
    match conversation_files::delete_expired(&folder, cx.agent.now_ms()) {
        Ok(_) => crate::dropped::finding(cx.agent.inbox().resolve(&failed(String::new()).fingerprint())),
        Err(e) => {
            cx.agent.inbox().upsert(failed(e.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use quire_agent::{Actor, AgentStore, Change, ChangeSet, DeviceInfo, EXPIRE_AFTER_MS, FixedClock, Via};

    use super::*;

    const WRITTEN_MS: i64 = 1_793_000_000_000;

    fn context(vault: &Vault, now_ms: i64) -> JobCx {
        let agent = AgentStore::open(vault, DeviceInfo { id: "d".into(), name: "D".into() }, FixedClock::new(now_ms));
        JobCx {
            vault: vault.without_keys(),
            index: quire_index::IndexService::spawn().handle(),
            agent,
            chat: None,
            user_active: Arc::default(),
            cancel: quire_intel::chat::CancelFlag::new(),
        }
    }

    fn run_one_round(job: &mut Housekeeping, cx: &JobCx) -> Duration {
        loop {
            match job.step(cx) {
                Step::Continue => {}
                Step::Idle(wait) => return wait,
                Step::Done => panic!("housekeeping goes on for as long as its vault is open"),
            }
        }
    }

    #[test]
    fn old_suggestions_and_conversations_go_without_anyone_opening_their_lists() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = Vault::open_local(tmp.path()).unwrap();
        vault.write(&"A.md".into(), "a\n").unwrap();
        let then = context(&vault, WRITTEN_MS);
        let agent = Actor::agent("mcp:x", "X", Via::McpStdio, "d");
        then.agent.submit(&agent, ChangeSet::one(Change::Edit { path: "A.md".into(), new_text: "b\n".into() })).unwrap();
        let conversation = tmp.path().join(conversation_files::FOLDER).join("c_1.json");
        std::fs::create_dir_all(conversation.parent().unwrap()).unwrap();
        std::fs::write(&conversation, format!(r#"{{"format":1,"updated":{WRITTEN_MS}}}"#)).unwrap();

        let mut job = Housekeeping::new(vault.clone());
        assert_eq!(run_one_round(&mut job, &then), FIRST_ROUND_AFTER);
        assert_eq!(run_one_round(&mut job, &then), ROUND_EVERY);
        assert!(conversation.exists() && then.agent.archived_proposals().is_empty(), "nothing is old yet");

        let later = context(&vault, WRITTEN_MS + EXPIRE_AFTER_MS + 1);
        run_one_round(&mut job, &later);
        assert!(!conversation.exists());
        assert_eq!(later.agent.archived_proposals().len(), 1);
    }

    #[test]
    fn what_a_crash_left_of_a_note_is_gone_after_one_round() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = Vault::open_local(tmp.path()).unwrap();
        vault.write(&"Work/A.md".into(), "a\n").unwrap();
        let left = tmp.path().join("Work/.A.md.0123456789abcdef.tmp");
        std::fs::write(&left, "half").unwrap();
        let two_days_ago = std::time::SystemTime::now() - Duration::from_hours(48);
        std::fs::File::options().write(true).open(&left).unwrap().set_modified(two_days_ago).unwrap();
        let cx = context(&vault, WRITTEN_MS);
        let mut job = Housekeeping::new(vault);
        run_one_round(&mut job, &cx);
        run_one_round(&mut job, &cx);
        assert!(!left.exists() && tmp.path().join("Work/A.md").exists());
    }

    #[test]
    fn older_versions_of_a_note_nobody_edits_any_more_are_packed() {
        let vault = Vault::in_memory(&[("A.md", "a\n")]);
        let note = NotePath::new("A.md");
        for at in [1, 2, 3] {
            vault.snapshot(&note, &format!("version {at}"), at, true).unwrap();
        }
        let cx = context(&vault, WRITTEN_MS);
        let mut job = Housekeeping::new(vault.clone());
        run_one_round(&mut job, &cx);
        run_one_round(&mut job, &cx);
        let history = vault.history(&note);
        assert!(history.len() == 3 && history.iter().all(quire_vault::Snapshot::is_packed));
    }

    #[test]
    fn a_conversation_that_cant_be_deleted_is_listed_in_the_inbox_until_it_can() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = Vault::open_local(tmp.path()).unwrap();
        let cx = context(&vault, WRITTEN_MS);
        let a_folder_where_a_file_should_be = tmp.path().join(conversation_files::FOLDER).join("c_1.json");
        std::fs::create_dir_all(&a_folder_where_a_file_should_be).unwrap();
        delete_old_conversations(&cx);
        assert!(matches!(&cx.agent.inbox().stored()[0].item, InboxItem::JobFailed { job, .. } if job == CONVERSATIONS_CHORE));
        std::fs::remove_dir(&a_folder_where_a_file_should_be).unwrap();
        delete_old_conversations(&cx);
        assert_eq!(cx.agent.inbox().stored().len(), 0);
    }

    #[test]
    fn housekeeping_ends_when_another_vault_is_open() {
        let mut job = Housekeeping::new(Vault::in_memory(&[]));
        assert_eq!(job.step(&context(&Vault::in_memory(&[]), WRITTEN_MS)), Step::Done);
    }

    #[test]
    fn every_opened_vault_gets_housekeeping() {
        let mut ws = Workspace::new(crate::Settings::default());
        ws.attach_vault(Vault::in_memory(&[]));
        assert!(ws.jobs.statuses().iter().any(|s| s.id == "housekeeping"));
    }
}
