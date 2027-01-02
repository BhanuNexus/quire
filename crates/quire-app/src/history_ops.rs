// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crossbeam_channel::{Sender, bounded, unbounded};
use quire_text::{EditKind, Selection, Transaction};
use quire_vault::{NotePath, Snapshot, Vault};
use similar::{ChangeTag, TextDiff};

use crate::workspace::{NoticeLevel, Workspace};

pub use quire_base::time::now_ms;

enum Job {
    Keep { vault: Vault, path: NotePath, text: String, at: i64, force: bool, prov: Option<serde_json::Value> },
    KeepOriginal { vault: Vault, path: NotePath, text: String, at: i64 },
    LogChange { path: NotePath, log: Box<dyn FnOnce() + Send> },
    Flush(Sender<()>),
}

#[derive(Debug)]
pub(crate) struct HistoryWriter {
    tx: Sender<Job>,
    failure: Arc<Mutex<Failure>>,
}

#[derive(Debug, Default)]
struct Failure {
    failing_since_last_kept: bool,
    untold: Option<String>,
}

impl Failure {
    fn note(&mut self, path: &NotePath, outcome: std::thread::Result<Result<(), String>>) {
        let error = match outcome {
            Ok(Ok(())) => {
                self.failing_since_last_kept = false;
                return;
            }
            Ok(Err(e)) => e,
            Err(_) => "it stopped unexpectedly".to_string(),
        };
        if !self.failing_since_last_kept {
            self.failing_since_last_kept = true;
            self.untold = Some(format!(
                "Quire couldn't keep a version of “{}” in its history: {error}. Notes are still saved; version history may miss \
                 changes until this is fixed (check that the vault folder can be written and the disk isn't full).",
                path.stem()
            ));
        }
    }
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("history job")
    }
}

fn catch_panic(keep: impl FnOnce() -> quire_vault::Result<bool>) -> std::thread::Result<Result<(), String>> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| keep().map(|_| ()).map_err(|e| e.to_string())))
}

const LONGEST_FLUSH_WAIT: Duration = Duration::from_secs(10);

impl HistoryWriter {
    pub(crate) fn spawn() -> Self {
        let (tx, rx) = unbounded::<Job>();
        let failure = Arc::new(Mutex::new(Failure::default()));
        let failed = Arc::clone(&failure);
        std::thread::Builder::new()
            .name("quire-history".into())
            .spawn(move || {
                for job in rx {
                    match job {
                        Job::Keep { vault, path, text, at, force, prov } => {
                            let kept = catch_panic(|| vault.snapshot_with(&path, &text, at, force, prov.as_ref()));
                            failed.lock().unwrap_or_else(PoisonError::into_inner).note(&path, kept);
                        }
                        Job::KeepOriginal { vault, path, text, at } => {
                            let kept = catch_panic(|| {
                                if vault.history(&path).is_empty() { vault.snapshot(&path, &text, at, true) } else { Ok(false) }
                            });
                            failed.lock().unwrap_or_else(PoisonError::into_inner).note(&path, kept);
                        }
                        Job::LogChange { path, log } => {
                            if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(log)) {
                                failed.lock().unwrap_or_else(PoisonError::into_inner).note(&path, Err(panic));
                            }
                        }
                        Job::Flush(done) => {
                            crate::dropped::unheard(done.send(()));
                        }
                    }
                }
            })
            .expect("spawn history writer");
        Self { tx, failure }
    }

    pub(crate) fn take_failure(&self) -> Option<String> {
        self.failure.lock().unwrap_or_else(PoisonError::into_inner).untold.take()
    }

    pub(crate) fn keep(&self, vault: &Vault, path: &NotePath, text: &str, at: i64, force: bool) {
        self.keep_with(vault, path, text, at, force, None);
    }

    pub(crate) fn keep_with(&self, vault: &Vault, path: &NotePath, text: &str, at: i64, force: bool, prov: Option<serde_json::Value>) {
        self.send(path, Job::Keep { vault: vault.clone(), path: path.clone(), text: text.to_string(), at, force, prov });
    }

    pub(crate) fn keep_first(&self, vault: &Vault, path: &NotePath, text: &str, at: i64) {
        self.send(path, Job::KeepOriginal { vault: vault.clone(), path: path.clone(), text: text.to_string(), at });
    }

    fn send(&self, path: &NotePath, job: Job) {
        if self.tx.send(job).is_err() {
            let ended = Ok(Err("its thread ended; start Quire again".to_string()));
            self.failure.lock().unwrap_or_else(PoisonError::into_inner).note(path, ended);
        }
    }

    pub(crate) fn then_log(&self, path: &NotePath, log: impl FnOnce() + Send + 'static) {
        self.send(path, Job::LogChange { path: path.clone(), log: Box::new(log) });
    }

    pub(crate) fn flush(&self) {
        let (done, wait) = bounded(1);
        if self.tx.send(Job::Flush(done)).is_ok() {
            #[expect(clippy::let_underscore_must_use, reason = "after the wait the writer carries on, and tells what it can't keep")]
            let _ = wait.recv_timeout(LONGEST_FLUSH_WAIT);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Same,
    Added,
    Removed,
    Gap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

pub(crate) fn keep_or_tell(vault: &Vault, path: &NotePath, text: &str, at: i64, prov: Option<&serde_json::Value>) {
    if let Err(e) = vault.snapshot_with(path, text, at, true, prov) {
        vault.tell_once(path, || {
            format!("“{}” was saved, but this version and who changed it couldn't be kept in its history: {e}.", path.stem())
        });
    }
}

pub(crate) fn tick(ws: &mut Workspace, _now: std::time::Instant) -> bool {
    let pruning = ws.vault.as_ref().and_then(Vault::take_history_trouble);
    let listing = ws.vault.as_ref().and_then(|v| v.storage().take_listing_notice());
    let index = ws.index.take_listing_failure().map(|why| {
        format!(
            "Couldn't list the notes in this vault, so search and links may miss some: {why}. Check its folder, then open the vault again."
        )
    });
    let session = crate::session::take_unreadable();
    let told: Vec<String> = ws.history.take_failure().into_iter().chain(pruning).chain(listing).chain(index).chain(session).collect();
    for text in &told {
        ws.notify(NoticeLevel::Warn, text.clone());
    }
    !told.is_empty()
}

pub fn diff(old: &str, new: &str, context: usize) -> Vec<DiffLine> {
    let d = TextDiff::from_lines(old, new);
    let mut out = Vec::new();
    for group in d.grouped_ops(context) {
        if !out.is_empty() {
            out.push(DiffLine { kind: DiffKind::Gap, text: "⋯".into() });
        }
        for op in group {
            for change in d.iter_changes(&op) {
                let kind = match change.tag() {
                    ChangeTag::Equal => DiffKind::Same,
                    ChangeTag::Insert => DiffKind::Added,
                    ChangeTag::Delete => DiffKind::Removed,
                };
                out.push(DiffLine { kind, text: change.value().trim_end_matches('\n').to_string() });
            }
        }
    }
    out
}

pub fn diff_stats(old: &str, new: &str) -> (usize, usize) {
    let d = TextDiff::from_lines(old, new);
    d.iter_all_changes().fold((0, 0), |(a, r), c| match c.tag() {
        ChangeTag::Insert => (a + 1, r),
        ChangeTag::Delete => (a, r + 1),
        ChangeTag::Equal => (a, r),
    })
}

impl Workspace {
    pub fn note_history(&self) -> Vec<Snapshot> {
        self.history.flush();
        match (self.vault(), self.active_doc().and_then(|d| d.path.clone())) {
            (Some(v), Some(p)) => v.history(&p),
            _ => Vec::new(),
        }
    }

    pub fn flush_history(&self) {
        self.history.flush();
    }

    pub fn snapshot_provenance(&self, s: &Snapshot) -> Option<quire_agent::Provenance> {
        quire_agent::Provenance::from_json(&self.vault()?.read_provenance(s)?)
    }

    pub fn snapshot_text(&self, s: &Snapshot) -> Option<String> {
        self.history.flush();
        self.vault()?.read_snapshot(s).ok()
    }

    pub fn restore_snapshot(&mut self, s: &Snapshot) -> bool {
        let Some(text) = self.snapshot_text(s) else { return false };
        let when = quire_base::dates::fmt_local_ms(s.at_ms, "%b %-d, %H:%M").unwrap_or_default();
        self.restore_text(&text, &format!("the version from {when}"))
    }

    pub fn restore_text(&mut self, text: &str, what: &str) -> bool {
        let Some(doc) = self.active_doc_mut() else { return false };
        let id = doc.id;
        let len = doc.buffer().len_chars();
        let caret = doc.selection().head.min(text.chars().count());
        if doc.apply(Transaction::replace(0, len, text).with_selection(Selection::cursor(caret)), EditKind::Other).is_err() {
            return false;
        }
        self.save(id);
        self.notify(NoticeLevel::Info, format!("Restored {what} (Undo brings yours back)"));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;
    use quire_vault::NotePath;

    #[test]
    fn diffs_show_changes_with_context() {
        let d = diff("a\nb\nc\nd\ne\nf\ng\n", "a\nb\nC\nd\ne\nf\ng\nh\n", 1);
        let kinds: Vec<_> = d.iter().map(|l| (l.kind, l.text.as_str())).collect();
        assert!(kinds.contains(&(DiffKind::Removed, "c")) && kinds.contains(&(DiffKind::Added, "C")));
        assert!(kinds.contains(&(DiffKind::Gap, "⋯")));
        assert_eq!(diff_stats("a\nb\n", "a\nc\nd\n"), (2, 1));
    }

    #[test]
    fn saves_create_versions_and_restore_is_undoable() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("N.md"), "original").unwrap();
        let mut w = Workspace::new(Settings::default());
        w.open_vault(dir.path()).unwrap();
        w.open_note(&NotePath::new("N.md")).unwrap();
        w.insert_text("edited ");
        let id = w.active_doc().unwrap().id;
        assert!(w.save(id));
        let h = w.note_history();
        assert_eq!(h.len(), 2, "original kept alongside the first save");
        assert_eq!(w.snapshot_text(&h[1]).unwrap(), "original");
        assert!(w.restore_snapshot(&h[1].clone()));
        assert_eq!(&*w.active_doc().unwrap().text(), "original");
        assert_eq!(std::fs::read_to_string(dir.path().join("N.md")).unwrap(), "original");
        w.run(crate::Command::Undo);
        assert_eq!(&*w.active_doc().unwrap().text(), "edited original");
    }

    #[test]
    fn an_accepted_suggestion_saves_with_provenance_and_typing_after_it_keeps_it() {
        use quire_agent::{Actor, Op, Provenance, Via};
        let mut w = Workspace::new(Settings::default());
        w.attach_vault(Vault::in_memory(&[("N.md", "one\n")]));
        let id = w.open_note(&NotePath::new("N.md")).unwrap();
        let device = w.device().id.clone();
        w.insert_text("from the agent\n");
        let mut prov = Provenance::new(Actor::human(&device), Op::Accept, "", 0);
        prov.accepted_from = Some(Actor::agent("mcp:claude-code", "Claude Code", Via::McpStdio, &device));
        w.active_doc_mut().unwrap().next_save_provenance = Some(prov);
        assert!(w.save(id));
        assert!(w.active_doc().unwrap().next_save_provenance.is_none(), "used once");
        w.insert_text("typed ");
        assert!(w.save(id));
        w.insert_text("more ");
        assert!(w.save(id));
        let h = w.note_history();
        let vault = w.vault().unwrap().clone();
        let with_prov: Vec<Provenance> =
            h.iter().filter_map(|s| vault.read_provenance(s)).filter_map(|v| Provenance::from_json(&v)).collect();
        assert_eq!(with_prov.len(), 1, "{h:?}");
        assert_eq!(with_prov[0].accepted_from.as_ref().map(|a| a.id.as_str()), Some("mcp:claude-code"));
        assert_eq!(with_prov[0].hash, quire_vault::ContentHash::of("from the agent\none\n"));
        assert_eq!(vault.read_snapshot(&h[0]).unwrap(), "from the agent\ntyped more one\n");
    }

    #[test]
    fn a_version_asked_of_a_writer_that_ended_is_told() {
        let writer = HistoryWriter { tx: unbounded().0, failure: Arc::default() };
        let vault = Vault::in_memory(&[("N.md", "one")]);
        writer.keep(&vault, &NotePath::new("N.md"), "one", 1, true);
        assert!(writer.take_failure().is_some_and(|t| t.contains("“N”")));
    }

    #[test]
    fn a_history_failure_is_told_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("N.md"), "original").unwrap();
        let mut w = Workspace::new(Settings::default());
        w.open_vault(dir.path()).unwrap();
        w.open_note(&NotePath::new("N.md")).unwrap();
        let id = w.active_doc().unwrap().id;
        w.history.flush();
        let history = dir.path().join(".quire/history");
        crate::dropped::leftover(std::fs::remove_dir_all(&history));
        std::fs::create_dir_all(dir.path().join(".quire")).unwrap();
        std::fs::write(&history, "a file where the folder goes").unwrap();
        let told = |w: &Workspace| w.notices.iter().filter(|n| n.text.contains("couldn't keep a version")).count();
        for i in 0..3 {
            w.insert_text(&format!("edit {i} "));
            assert!(w.save(id), "the note itself is saved");
            w.history.flush();
            tick(&mut w, std::time::Instant::now());
        }
        assert_eq!(told(&w), 1);
        assert!(std::fs::read_to_string(dir.path().join("N.md")).unwrap().contains("edit 2"));
        std::fs::remove_file(&history).unwrap();
        w.insert_text("ok ");
        assert!(w.save(id));
        w.history.flush();
        tick(&mut w, std::time::Instant::now());
        assert_eq!(told(&w), 1);
        std::fs::remove_dir_all(&history).unwrap();
        std::fs::write(&history, "a file where the folder goes").unwrap();
        w.insert_text("again ");
        assert!(w.save(id));
        w.history.flush();
        tick(&mut w, std::time::Instant::now());
        assert_eq!(told(&w), 2);
    }

    #[test]
    fn autosave_backs_off_after_a_failed_save() {
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("N.md"), "original").unwrap();
        let mut w = Workspace::new(Settings::default());
        w.open_vault(dir.path()).unwrap();
        let id = w.open_note(&NotePath::new("N.md")).unwrap();
        w.insert_text("edited ");
        std::fs::remove_file(dir.path().join("N.md")).unwrap();
        std::fs::create_dir_all(dir.path().join("N.md")).unwrap();
        let told = |w: &Workspace| w.notices.iter().filter(|n| n.text.starts_with("Couldn't save")).count();
        let tries = |w: &Workspace| w.doc(id).and_then(|d| d.save_retry).map_or(0, |(_, n)| n);
        w.settings.autosave_ms = 0;
        w.tick(Instant::now());
        assert_eq!((tries(&w), told(&w)), (1, 1));
        for _ in 0..5 {
            w.tick(Instant::now());
        }
        assert_eq!(tries(&w), 1, "no new try right after a failure");
        assert!(w.next_deadline().is_some_and(|d| d > Instant::now()), "no busy loop waiting for it");
        w.tick(Instant::now() + Duration::from_secs(10));
        assert_eq!((tries(&w), told(&w)), (2, 1), "tries again quietly once the wait is over");
        std::fs::remove_dir(dir.path().join("N.md")).unwrap();
        w.tick(Instant::now() + Duration::from_mins(1));
        assert_eq!(tries(&w), 0, "saved once the file can be written");
        assert!(!w.doc(id).unwrap().is_dirty());
        assert!(std::fs::read_to_string(dir.path().join("N.md")).unwrap().contains("edited"));
    }
}
