// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, TryRecvError, bounded};
use quire_agent::{AgentStore, FalseClaim, LedgerEntry};
pub use quire_agent::{CheckReceipt, How, KnownSource, StatementId, StatementOrigin, StatementTrust};

use quire_vault::NotePath;

use crate::document::DocId;
use crate::workspace::Workspace;

const REFRESH: Duration = Duration::from_secs(2);

type Origins = Arc<[StatementOrigin]>;

#[derive(Debug, Default)]
pub(crate) struct OriginsShown {
    shown: Option<Shown>,
    coming: Option<(DocId, u64, Receiver<Origins>)>,
    checking: Option<Receiver<Result<CheckDone, String>>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CheckDone {
    Checked(Option<CheckReceipt>),
    TakenBack,
    StillTrue,
}

#[derive(Debug)]
struct Shown {
    doc: DocId,
    revision: u64,
    since: Instant,
    origins: Origins,
}

impl OriginsShown {
    pub(crate) const fn is_working(&self) -> bool {
        self.coming.is_some() || self.checking.is_some()
    }

    pub(crate) fn look_again(&mut self) {
        self.shown = None;
        self.coming = None;
    }

    fn take_finished(&mut self) {
        let Some((doc, revision, result)) = &self.coming else { return };
        match result.try_recv() {
            Ok(origins) => {
                self.shown = Some(Shown { doc: *doc, revision: *revision, since: Instant::now(), origins });
                self.coming = None;
            }
            Err(TryRecvError::Disconnected) => self.coming = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    fn is_fresh(&self, doc: DocId, revision: u64) -> bool {
        self.shown.as_ref().is_some_and(|s| s.doc == doc && s.revision == revision && s.since.elapsed() < REFRESH)
    }
}

impl Workspace {
    pub fn statement_origins(&mut self, id: DocId) -> Option<(u64, Origins)> {
        self.origins.take_finished();
        let doc = self.doc(id)?;
        let (revision, path) = (doc.revision(), doc.path.clone()?);
        if self.origins.coming.is_none() && !self.origins.is_fresh(id, revision) {
            let (agent, text) = (self.agent_store()?.clone(), doc.text().to_string());
            let (done, result) = bounded(1);
            let note = path.clone();
            self.history.then_log(&path, move || {
                crate::dropped::unheard(done.send(agent.origins(&note, &text).into()));
            });
            self.origins.coming = Some((id, revision, result));
        }
        self.origins.shown.as_ref().filter(|s| s.doc == id).map(|s| (s.revision, Arc::clone(&s.origins)))
    }

    pub fn check_statements(&mut self, id: DocId, range: Range<usize>) -> Result<(), String> {
        let doc = self.doc(id).ok_or("no note open")?;
        let (path, text) = (doc.path.clone().ok_or("save the note first")?, doc.text().to_string());
        let (agent, note) = (self.agent()?.clone(), path.clone());
        self.check_in_background(&path, move || agent.check_statements(&note, &text, &range).map(CheckDone::Checked));
        Ok(())
    }

    pub fn take_back_check(&mut self, receipt: CheckReceipt) -> Result<(), String> {
        let (agent, path) = (self.agent()?.clone(), receipt.note.clone());
        self.check_in_background(&path, move || agent.take_back_check(&receipt).map(|()| CheckDone::TakenBack));
        Ok(())
    }

    pub fn say_sentence_still_true(&mut self, claim: FalseClaim, sentence: StatementId) -> Result<(), String> {
        let path = self.active_doc().and_then(|doc| doc.path.clone()).ok_or("no note open")?;
        let (agent, note) = (self.agent()?.clone(), path.clone());
        self.check_in_background(&path, move || agent.say_still_true(&claim, &note, &sentence).map(|()| CheckDone::StillTrue));
        Ok(())
    }

    fn check_in_background(&mut self, path: &NotePath, check: impl FnOnce() -> Result<CheckDone, String> + Send + 'static) {
        let (done, result) = bounded(1);
        self.history.then_log(path, move || {
            crate::dropped::unheard(done.send(check()));
        });
        self.origins.checking = Some(result);
    }

    pub fn finished_check(&mut self) -> Option<Result<CheckDone, String>> {
        let result = match self.origins.checking.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("The check stopped unexpectedly.".into()),
        };
        self.origins.checking = None;
        self.origins.look_again();
        Some(result)
    }

    pub fn read_log(&self, since_ms: i64) -> Vec<LedgerEntry> {
        let mut reads = self.agent_store().map_or_default(|a| a.read_log(since_ms));
        reads.reverse();
        reads
    }

    pub fn keeps_read_log(&self) -> bool {
        self.agent_store().is_some_and(|a| a.device_state().read_log)
    }

    pub fn set_read_log(&self, on: bool) -> Result<(), String> {
        self.agent()?.update_device_state(|s| s.read_log = on)
    }

    pub fn erase_read_log(&self) -> Result<usize, String> {
        Ok(self.agent()?.erase_read_log())
    }

    fn agent(&self) -> Result<&AgentStore, String> {
        self.agent_store().ok_or_else(|| "no vault open".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quire_agent::{Actor, Change, ChangeSet, Trust, Via};
    use quire_vault::Vault;

    fn wait_for_origins(ws: &mut Workspace, id: DocId) -> Origins {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some((_, origins)) = ws.statement_origins(id) {
                return origins;
            }
            assert!(Instant::now() < deadline, "no origins");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_person_sees_checks_and_rewords_an_untrusted_statement() {
        let mut ws = Workspace::new(crate::settings::Settings::default());
        ws.attach_vault(Vault::in_memory(&[("raw/page.md", "Refunds take 999 days to arrive.\n")]));
        let note: NotePath = "wiki/A.md".into();
        let agent = ws.agent_store().unwrap().clone();
        let reader = Actor::agent("mcp:reader", "Reader", Via::McpStdio, &agent.device().id);
        agent.gave(&reader, &"raw/page.md".into(), "Refunds take 999 days to arrive.\n");
        let text = "Refunds take 999 days to arrive.\n".to_string();
        agent.submit(&reader, ChangeSet::one(Change::Create { path: note.clone(), text })).unwrap();
        ws.open_note(&note);
        let id = ws.active_doc().unwrap().id;

        let origins = wait_for_origins(&mut ws, id);
        assert_eq!(origins[0].trust, StatementTrust::Untrusted);
        ws.check_statements(id, 3..3).unwrap();
        ws.history.flush();
        let Some(Ok(CheckDone::Checked(Some(receipt)))) = ws.finished_check() else { panic!("not checked") };
        assert_eq!(wait_for_origins(&mut ws, id)[0].trust, StatementTrust::Checked);
        ws.take_back_check(receipt).unwrap();
        ws.history.flush();
        assert_eq!(ws.finished_check(), Some(Ok(CheckDone::TakenBack)));

        ws.active_doc_mut().unwrap().replace_minimally("Money back: three years.\n");
        assert!(ws.save(id));
        ws.history.flush();
        assert_eq!(agent.trust_of(&note, None), Trust::Untrusted, "reworded by typing");
        assert_eq!(ws.read_log(0).len(), 1);
        assert_eq!(ws.erase_read_log(), Ok(1));
        assert_eq!(ws.read_log(0), []);
    }
}
