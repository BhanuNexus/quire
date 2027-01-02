// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quire_agent::inbox::InboxItem;
use quire_agent::lint::{Finding, Level, LintInput, LintNote, LintPrefs, lint};
use quire_vault::NotePath;

use crate::jobs::{Budget, Job, JobCx, Needs, Step};

pub const DEBOUNCE: Duration = Duration::from_secs(30);
const NOTES_PER_STEP: usize = 40;
const SHORTEST_WAIT: Duration = Duration::from_millis(250);
const LONGEST_WAIT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct LintShared {
    pub changes: AtomicU64,
    pub now: AtomicBool,
    pub last: Mutex<Option<LintRun>>,
}

#[derive(Debug, Clone)]
pub struct LintRun {
    pub at: Instant,
    pub findings: usize,
    pub notes: usize,
    pub took: Duration,
}

enum Phase {
    Waiting,
    Reading { paths: Vec<NotePath>, notes: Vec<LintNote>, started: Instant },
}

pub struct LintJob {
    shared: Arc<LintShared>,
    seen: u64,
    changed_at: Option<Instant>,
    phase: Phase,
}

impl LintJob {
    pub fn new(shared: Arc<LintShared>) -> Self {
        Self { shared, seen: 0, changed_at: Some(Instant::now()), phase: Phase::Waiting }
    }
}

impl Job for LintJob {
    fn id(&self) -> &'static str {
        "lint"
    }

    fn budget(&self) -> Budget {
        Budget { cpu_ms_per_min: 3_000, max_calls_per_day: 0, needs: Needs::Any }
    }

    fn step(&mut self, cx: &JobCx) -> Step {
        match &mut self.phase {
            Phase::Waiting => {
                let n = self.shared.changes.load(Ordering::Acquire);
                if n != self.seen {
                    self.seen = n;
                    self.changed_at = Some(Instant::now());
                }
                let now = self.shared.now.swap(false, Ordering::AcqRel);
                let due = self.changed_at.is_some_and(|t| t.elapsed() >= DEBOUNCE);
                if !now && !due {
                    let wait = self.changed_at.map_or(LONGEST_WAIT, |t| DEBOUNCE.saturating_sub(t.elapsed()));
                    return Step::Idle(wait.clamp(SHORTEST_WAIT, LONGEST_WAIT));
                }
                self.changed_at = None;
                let paths = cx.index.read().map_or_default(|ix| ix.paths());
                self.phase = Phase::Reading { paths, notes: Vec::new(), started: Instant::now() };
                Step::Continue
            }
            Phase::Reading { paths, notes, started } => {
                if !paths.is_empty() {
                    let take: Vec<NotePath> = paths.drain(..paths.len().min(NOTES_PER_STEP)).collect();
                    let sources: Vec<(NotePath, String)> = cx
                        .index
                        .read()
                        .map_or_default(|ix| take.into_iter().filter_map(|p| Some((p.clone(), ix.source(&p)?.to_string()))).collect());
                    notes.extend(sources.into_iter().map(|(p, t)| LintNote::from_source(p, &t)));
                    return Step::Continue;
                }
                let notes = std::mem::take(notes);
                let started = *started;
                self.phase = Phase::Waiting;
                let Ok(findings) = run_checks(cx, &notes) else {
                    self.changed_at = Some(Instant::now());
                    return Step::Idle(DEBOUNCE);
                };
                sync_inbox(cx, &findings);
                if let Ok(mut l) = self.shared.last.lock() {
                    *l = Some(LintRun { at: Instant::now(), findings: findings.len(), notes: notes.len(), took: started.elapsed() });
                }
                Step::Idle(Duration::from_secs(1))
            }
        }
    }
}

pub fn prefs(vault: &quire_vault::Vault) -> LintPrefs {
    quire_vault::VaultPrefs::load(vault).section::<LintPrefs>("lint")
}

pub fn run_checks(cx: &JobCx, notes: &[LintNote]) -> Result<Vec<Finding>, String> {
    let text_of = |p: &NotePath| cx.index.read().ok()?.source(p).map(str::to_string);
    check_vault(&cx.vault, &cx.agent, notes, &text_of)
}

pub fn check_vault(
    vault: &quire_vault::Vault,
    agent: &quire_agent::AgentStore,
    notes: &[LintNote],
    text_of: &dyn Fn(&NotePath) -> Option<String>,
) -> Result<Vec<Finding>, String> {
    let listing = vault.storage().list().map_err(|e| format!("couldn't list the vault's files: {e}"))?;
    let mut files: Vec<NotePath> = listing.into_iter().filter(|p| !p.is_markdown()).collect();
    let notes_in_locked_folders: Vec<NotePath> = files
        .iter()
        .filter_map(quire_vault::lock::plain_name)
        .filter(|p| p.is_markdown() && vault.locked_folder(p).is_some())
        .map(|p| NotePath::new(p.without_ext()))
        .collect();
    files.extend(notes_in_locked_folders);
    let policy = agent.policy();
    let contracts = agent.contracts();
    let prefs = prefs(vault);
    Ok(lint(&LintInput {
        notes,
        text_of,
        files: &files,
        policy: &policy,
        contracts: &contracts,
        prefs: &prefs,
        daily_folder: &vault.config.daily_folder,
        templates_folder: &vault.config.templates_folder,
    }))
}

fn sync_inbox(cx: &JobCx, findings: &[Finding]) {
    let inbox = cx.agent.inbox();
    let mut live = HashSet::new();
    for f in findings.iter().filter(|f| f.level != Level::Off) {
        let item = f.to_item();
        live.insert(item.fingerprint());
        inbox.upsert(item);
    }
    for s in inbox.stored() {
        if matches!(s.item, InboxItem::Lint { .. }) && !live.contains(&s.fingerprint) {
            crate::dropped::finding(inbox.resolve(&s.fingerprint));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::RwLock;

    use quire_agent::{AgentStore, DeviceInfo, SystemClock};
    use quire_vault::Vault;

    use super::*;

    #[test]
    fn the_job_checks_in_steps_and_keeps_the_inbox_in_step() {
        let v = Vault::in_memory(&[("A.md", "# A\n[[Missing]]\n"), ("B.md", "# B\n[[A]]\n")]);
        let mut ix = quire_index::Index::new();
        for p in v.notes().unwrap() {
            ix.upsert(p.clone(), &v.read(&p).unwrap());
        }
        let agent = AgentStore::open(&v, DeviceInfo { id: "d".into(), name: "D".into() }, Arc::new(SystemClock));
        let cx = JobCx {
            vault: v,
            index: Arc::new(RwLock::new(ix)),
            agent: agent.clone(),
            chat: None,
            user_active: Arc::new(AtomicBool::new(false)),
            cancel: quire_intel::chat::CancelFlag::new(),
        };
        let shared = Arc::new(LintShared::default());
        let mut job = LintJob::new(Arc::clone(&shared));
        assert!(matches!(job.step(&cx), Step::Idle(_)), "waits for quiet first");
        shared.now.store(true, Ordering::Release);
        while matches!(job.step(&cx), Step::Continue) {}
        let stored = agent.inbox().stored();
        assert_eq!(stored.len(), 1);
        assert!(matches!(&stored[0].item, InboxItem::Lint { path, .. } if path.as_str() == "A.md"));
        assert_eq!(shared.last.lock().unwrap().as_ref().unwrap().findings, 1);
        if let Ok(mut ix) = cx.index.write() {
            ix.upsert("A.md".into(), "# A\n[[B]]\n");
        }
        shared.now.store(true, Ordering::Release);
        while matches!(job.step(&cx), Step::Continue) {}
        assert_eq!(agent.inbox().stored(), []);
    }

    #[test]
    fn a_vault_that_cant_be_listed_resolves_no_finding() {
        let (storage, v) = crate::test_storage::Interfering::vault(&[("A.md", "# A\n[[Missing]]\n")]);
        let mut ix = quire_index::Index::new();
        ix.upsert("A.md".into(), "# A\n[[Missing]]\n");
        let agent = AgentStore::open(&v, DeviceInfo { id: "d".into(), name: "D".into() }, Arc::new(SystemClock));
        let cx = JobCx {
            vault: v,
            index: Arc::new(RwLock::new(ix)),
            agent: agent.clone(),
            chat: None,
            user_active: Arc::new(AtomicBool::new(false)),
            cancel: quire_intel::chat::CancelFlag::new(),
        };
        let shared = Arc::new(LintShared::default());
        let mut job = LintJob::new(Arc::clone(&shared));
        let mut check_now = || {
            shared.now.store(true, Ordering::Release);
            while matches!(job.step(&cx), Step::Continue) {}
        };
        check_now();
        let before = agent.inbox().stored();
        assert_ne!(before.len(), 0);
        storage.fail_listings(true);
        assert!(check_vault(&cx.vault, &agent, &[], &|_| None).is_err());
        check_now();
        assert_eq!(agent.inbox().stored(), before, "the check is put off, not run on an empty vault");
    }
}
