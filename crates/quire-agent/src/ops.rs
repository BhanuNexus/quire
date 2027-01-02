// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_vault::{ContentHash, NotePath};

use crate::actor::{Actor, DAY_MS, Op, Provenance};
use crate::change::WriteError;
use crate::ids::ProposalId;
use crate::ledger::LedgerEntry;
use crate::origin::OriginRecord;
use crate::origin_index::{UNDO_JOB, VersionLeft};
use crate::proposal::{
    ChangeOp, ChangeState, Decided, HunkAction, HunkDecision, Proposal, ProposalChange, ProposalStatus, ProposalStore, Review,
};
use crate::review::{self, ReviewCache};
use crate::store::AgentStore;

pub const EXPIRE_AFTER_MS: i64 = 30 * DAY_MS;
pub const PURGE_AFTER_MS: i64 = 90 * DAY_MS;
const KEEP_READS_MS: i64 = 30 * DAY_MS;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecideError {
    #[error("These suggestions changed while you were looking at them. Showing them again.")]
    Changed,
    #[error("{0}")]
    Write(#[from] WriteError),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolveReport {
    pub done: usize,
    pub left: Vec<NotePath>,
    pub failed: Vec<(NotePath, String)>,
    pub conflicts_left: usize,
}

fn texts(c: &ProposalChange, current: &str) -> Option<(String, String)> {
    match c.op {
        ChangeOp::Edit => Some((c.base_text()?, c.new_text.clone()?)),
        ChangeOp::Create => Some((current.to_string(), c.text.clone()?)),
        ChangeOp::Rename | ChangeOp::Delete => None,
    }
}

fn change_index(p: &Proposal, path: &NotePath) -> Option<usize> {
    p.changes.iter().position(|c| c.state.is_none() && matches!(c.op, ChangeOp::Edit | ChangeOp::Create) && c.path.as_ref() == Some(path))
}

pub(crate) fn effective(decisions: &[HunkDecision]) -> Vec<&HunkDecision> {
    let mut by_hunk: std::collections::BTreeMap<&str, &HunkDecision> = std::collections::BTreeMap::new();
    for d in decisions {
        let key = |d: &HunkDecision| (d.action == HunkAction::Rejected, d.at, d.device().unwrap_or_default().to_string());
        by_hunk
            .entry(d.hunk.as_str())
            .and_modify(|cur| {
                if key(d) < key(cur) {
                    *cur = d;
                }
            })
            .or_insert(d);
    }
    by_hunk.into_values().collect()
}

pub(crate) fn final_state(decisions: &[HunkDecision]) -> ChangeState {
    let eff = effective(decisions);
    let accepted = eff.iter().any(|d| matches!(d.action, HunkAction::Accepted | HunkAction::Edited));
    let rejected = eff.iter().any(|d| d.action == HunkAction::Rejected);
    match (accepted, rejected) {
        (true, true) => ChangeState::PartiallyApplied,
        (true, false) => ChangeState::Applied,
        (false, _) => ChangeState::Rejected,
    }
}

impl AgentStore {
    fn proposals_store(&self) -> ProposalStore {
        ProposalStore::new(self.vault().clone())
    }

    fn may_accept(&self, p: &Proposal, c: &ProposalChange) -> Result<(), WriteError> {
        use crate::policy::{OpKind, Route};
        let op = match c.op {
            ChangeOp::Create => OpKind::Create,
            ChangeOp::Edit => OpKind::Edit,
            ChangeOp::Rename => OpKind::Rename,
            ChangeOp::Delete => OpKind::Delete,
        };
        for path in c.paths() {
            let r = crate::vault_path::vault_file(self.vault(), &path)?;
            let (mode, zone) = self.effective(&p.actor, &r.path, op);
            if mode.route(op) == Route::Deny {
                return Err(WriteError::PermissionDenied { path: r.path, zone, mode });
            }
        }
        Ok(())
    }

    pub fn review(&self, id: &ProposalId, path: &NotePath, current: &str) -> Review {
        let Some(p) = self.proposal(id) else { return Review { hunks: Vec::new(), available: true } };
        let Some(c) = change_index(&p, path).map(|i| &p.changes[i]) else { return Review { hunks: Vec::new(), available: true } };
        let Some((base, new)) = texts(c, current) else { return Review { hunks: Vec::new(), available: true } };
        Review { hunks: self.visible_hunks(c, path, &base, current, &new), available: true }
    }

    fn visible_hunks(&self, c: &ProposalChange, path: &NotePath, base: &str, current: &str, new: &str) -> Vec<crate::proposal::Hunk> {
        let all = review::review_hunks(path, base, current, new, c.review.as_ref());
        review::visible(current, all, &c.decisions, &c.decided, &self.device().id)
    }

    pub fn accepted_provenance(&self, p: &Proposal, text: &str) -> Provenance {
        let mut prov = Provenance::new(self.decider(), Op::Accept, text, self.now_ms());
        prov.accepted_from = Some(p.actor.clone());
        prov.proposal = Some(p.id.clone());
        prov.run.clone_from(&p.run);
        prov.sources.clone_from(&p.sources);
        prov.trust = p.trust;
        prov
    }

    pub fn decide(&self, id: &ProposalId, path: &NotePath, decisions: &[HunkDecision], current: &str) -> Decided {
        match self.decide_checked(id, path, decisions, current, None) {
            Ok(d) => d,
            Err(_) => {
                Decided { text: current.to_string(), status: ProposalStatus::Pending, pending: 0, accepted: 0, rejected: 0, updated: 0 }
            }
        }
    }

    pub fn decide_checked(
        &self,
        id: &ProposalId,
        path: &NotePath,
        decisions: &[HunkDecision],
        current: &str,
        seen: Option<i64>,
    ) -> Result<Decided, DecideError> {
        self.decide_inner(id, path, decisions, current, seen, |_, _| Ok((None, None)))
    }

    pub fn accept_in_file(
        &self,
        id: &ProposalId,
        path: &NotePath,
        decisions: &[HunkDecision],
        seen: Option<i64>,
    ) -> Result<Decided, DecideError> {
        let current = self.vault().read(path).map_err(WriteError::from)?;
        self.decide_inner(id, path, decisions, &current, seen, |p, text| {
            if text == current {
                return Ok((None, None));
            }
            let now = self.now_ms();
            let vault = self.vault();
            vault.snapshot(path, &current, now - 1, true)?;
            let before = self.newest_snapshot(path);
            self.write_over(path, Some(&current), text)?;
            self.keep_version(path, text, now, Some(&self.accepted_provenance(p, text).to_json()));
            Ok((before, self.newest_snapshot(path)))
        })
    }

    fn decide_inner(
        &self,
        id: &ProposalId,
        path: &NotePath,
        decisions: &[HunkDecision],
        current: &str,
        seen: Option<i64>,
        commit: impl FnOnce(&Proposal, &str) -> Result<(Option<i64>, Option<i64>), WriteError>,
    ) -> Result<Decided, DecideError> {
        let store = self.proposals_store();
        let mut p = store.load(id).ok_or_else(|| WriteError::NotFound { path: NotePath::new(format!("{id}")) })?;
        let loaded = p.updated;
        if seen.is_some_and(|s| s != loaded) {
            return Err(DecideError::Changed);
        }
        let unchanged = |p: &Proposal| Decided {
            text: current.to_string(),
            status: p.status,
            pending: 0,
            accepted: 0,
            rejected: 0,
            updated: p.updated,
        };
        let Some(i) = change_index(&p, path) else { return Ok(unchanged(&p)) };
        if decisions.iter().any(|d| d.action != HunkAction::Rejected) {
            self.may_accept(&p, &p.changes[i])?;
        }
        let Some((base, new)) = texts(&p.changes[i], current) else { return Ok(unchanged(&p)) };
        let hunks = self.visible_hunks(&p.changes[i], path, &base, current, &new);
        let now = self.now_ms().max(loaded + 1);
        let here = self.device().id.clone();
        let known: Vec<HunkDecision> = decisions
            .iter()
            .filter(|d| hunks.iter().any(|h| h.id == d.hunk))
            .map(|d| HunkDecision { at: now, ..d.clone() }.on_device(&here))
            .collect();
        let applied = review::apply(current, &hunks, review::choices_from(&known));
        let prior = p.clone();
        let c = &mut p.changes[i];
        for d in &known {
            if let Some(h) = hunks.iter().find(|h| h.id == d.hunk) {
                c.decided.push(review::DecidedContent::of(h, current, d.action, now, Some(&here)));
            }
        }
        c.decisions.extend(known.iter().cloned());
        if applied.pending == 0 {
            c.set_state(final_state(&c.decisions), &here, now);
            c.review = None;
        } else {
            if c.op == ChangeOp::Create {
                c.op = ChangeOp::Edit;
                c.text = None;
            }
            c.set_base_text(&applied.base);
            c.new_text = Some(applied.new_text.clone());
            c.review = Some(ReviewCache::new(&applied.text, &applied.remaining));
        }
        p.updated = now;
        if let Some(s) = p.settled_status() {
            p.status = s;
        }
        if !store.save_if(&p, loaded)? {
            return Err(DecideError::Changed);
        }
        let (snap_before, snap_after) = match commit(&prior, &applied.text) {
            Ok(snaps) => snaps,
            Err(e) => {
                let mut back = prior;
                back.updated = now + 1;
                #[expect(clippy::let_underscore_must_use, reason = "the note's write error, returned next, is the one to report")]
                let _ = store.save_if(&back, now);
                return Err(e.into());
            }
        };
        if p.status != ProposalStatus::Pending {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "a settled proposal left in place is never shown as waiting: its status says settled"
            )]
            let _ = store.archive(&p.id);
        }
        for (op, n) in [(Op::Accept, applied.accepted), (Op::Reject, applied.rejected)] {
            if n == 0 {
                continue;
            }
            let mut e = LedgerEntry::new(self.decider(), op, now).path(path);
            e.proposal = Some(p.id.clone());
            e.run.clone_from(&p.run);
            e.from = Some(p.actor.id.clone());
            e.before = Some(ContentHash::of(current));
            e.after = Some(ContentHash::of(&applied.text));
            if op == Op::Accept {
                (e.snap_before, e.snap_after) = (snap_before, snap_after);
                e.origin = self.record_of_accepted(&p, path, Some(current), &applied.text);
            }
            self.record(&e);
        }
        Ok(Decided {
            text: applied.text,
            status: p.status,
            pending: applied.pending,
            accepted: applied.accepted,
            rejected: applied.rejected,
            updated: p.updated,
        })
    }

    pub fn mark_change(&self, id: &ProposalId, subject: &NotePath, state: ChangeState) -> Result<(), WriteError> {
        let store = self.proposals_store();
        let Some(mut p) = store.load(id) else { return Err(WriteError::NotFound { path: subject.clone() }) };
        let (here, now) = (self.device().id.clone(), self.now_ms());
        let Some(c) = p.changes.iter_mut().find(|c| c.state.is_none() && c.subject() == Some(subject)) else { return Ok(()) };
        c.set_state(state, &here, now);
        c.review = None;
        let op = if state == ChangeState::Rejected { Op::Reject } else { Op::Accept };
        self.settle(&store, &mut p)?;
        let mut e = LedgerEntry::new(self.decider(), op, self.now_ms()).path(subject);
        e.proposal = Some(p.id.clone());
        e.from = Some(p.actor.id.clone());
        self.record(&e);
        Ok(())
    }

    fn settle(&self, store: &ProposalStore, p: &mut Proposal) -> Result<(), WriteError> {
        p.updated = self.now_ms().max(p.updated + 1);
        if let Some(s) = p.settled_status() {
            p.status = s;
        }
        store.save(p)?;
        if p.status != ProposalStatus::Pending {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "a settled proposal left in place is never shown as waiting: its status says settled"
            )]
            let _ = store.archive(&p.id);
        }
        Ok(())
    }

    pub fn resolve_change(&self, id: &ProposalId, subject: &NotePath, accept: bool) -> Result<Option<ChangeState>, WriteError> {
        let store = self.proposals_store();
        let Some(mut p) = store.load(id) else { return Err(WriteError::NotFound { path: subject.clone() }) };
        let Some(i) = p.changes.iter().position(|c| c.state.is_none() && c.subject() == Some(subject)) else { return Ok(None) };
        let c = p.changes[i].clone();
        if accept {
            self.may_accept(&p, &c)?;
        }
        let vault = self.vault().clone();
        let edit_like = c.op == ChangeOp::Edit || (c.op == ChangeOp::Create && vault.exists(subject));
        if edit_like {
            let Ok(current) = vault.read(subject) else {
                return self.supersede(&store, &mut p, i).map(Some);
            };
            let hunks = self.review(id, subject, &current).hunks;
            let now = self.now_ms();
            let decisions: Vec<HunkDecision> = hunks
                .iter()
                .filter(|h| !accept || !h.conflict)
                .map(|h| HunkDecision {
                    hunk: h.id.clone(),
                    action: if accept { HunkAction::Accepted } else { HunkAction::Rejected },
                    at: now,
                    text: None,
                    other: crate::actor::Other::new(),
                })
                .collect();
            let d = if accept {
                self.accept_in_file(id, subject, &decisions, Some(p.updated))
            } else {
                self.decide_checked(id, subject, &decisions, &current, Some(p.updated))
            };
            return match d {
                Ok(d) if d.pending > 0 => Ok(None),
                Ok(_) => Ok(Some(if accept { ChangeState::Applied } else { ChangeState::Rejected })),
                Err(DecideError::Changed) => Err(WriteError::Io("the suggestion changed; try again".into())),
                Err(DecideError::Write(e)) => Err(e),
            };
        }
        if !accept {
            p.changes[i].set_state(ChangeState::Rejected, &self.device().id, self.now_ms());
            self.settle(&store, &mut p)?;
            self.log_decision(&p, Op::Reject, subject, None);
            return Ok(Some(ChangeState::Rejected));
        }
        let now = self.now_ms();
        let human = self.decider();
        match c.op {
            ChangeOp::Create => {
                let text = c.text.unwrap_or_default();
                self.write_over(subject, None, &text)?;
                self.keep_version(subject, &text, now, Some(&self.accepted_provenance(&p, &text).to_json()));
                self.log_decision(&p, Op::Accept, subject, Some(&text));
            }
            ChangeOp::Delete => {
                let Ok(text) = vault.read(subject) else { return self.supersede(&store, &mut p, i).map(Some) };
                vault.snapshot(subject, &text, now - 1, true)?;
                let snap = self.newest_snapshot(subject);
                self.trash_over(subject, &text)?;
                let mut e = LedgerEntry::new(human, Op::Delete, now).path(subject);
                e.proposal = Some(p.id.clone());
                e.from = Some(p.actor.id.clone());
                e.before = Some(ContentHash::of(&text));
                e.snap_before = snap;
                self.record(&e);
            }
            ChangeOp::Rename => {
                let to = c.to.clone().unwrap_or_else(|| subject.clone());
                if !vault.exists(subject) {
                    return self.supersede(&store, &mut p, i).map(Some);
                }
                if vault.exists(&to) && !to.as_str().eq_ignore_ascii_case(subject.as_str()) {
                    return Err(WriteError::AlreadyExists { path: to });
                }
                self.rename_file(subject, &to, c.update_links.unwrap_or(true))?;
                let mut e = LedgerEntry::new(human, Op::Rename, now).path(subject);
                e.to = Some(to.clone());
                e.proposal = Some(p.id.clone());
                e.from = Some(p.actor.id.clone());
                self.record(&e);
                for other in &mut p.changes {
                    for f in [&mut other.path, &mut other.from] {
                        if f.as_ref() == Some(subject) && other.state.is_none() && other.op != ChangeOp::Rename {
                            *f = Some(to.clone());
                        }
                    }
                }
                self.rename_hook(subject, &to);
            }
            ChangeOp::Edit => {}
        }
        p.changes[i].set_state(ChangeState::Applied, &self.device().id, now);
        self.settle(&store, &mut p)?;
        Ok(Some(ChangeState::Applied))
    }

    fn log_decision(&self, p: &Proposal, op: Op, path: &NotePath, text: Option<&str>) {
        let mut e = LedgerEntry::new(self.decider(), op, self.now_ms()).path(path);
        e.proposal = Some(p.id.clone());
        e.run.clone_from(&p.run);
        e.from = Some(p.actor.id.clone());
        e.after = text.map(ContentHash::of);
        e.origin = text.map_or_default(|t| self.record_of_accepted(p, path, None, t));
        e.snap_after = text.and_then(|_| self.newest_snapshot(path));
        self.record(&e);
    }

    fn record_of_accepted(&self, p: &Proposal, path: &NotePath, before: Option<&str>, after: &str) -> OriginRecord {
        let undone_to =
            p.changes.iter().filter(|_| p.actor.id == UNDO_JOB).find(|c| c.subject() == Some(path)).and_then(|c| c.text.as_deref());
        if let Some(restored) = undone_to {
            return self.record_of_return(path, before, after, restored);
        }
        let mut origin = self.record_of(&p.actor, path, before, after, &self.basis(&p.sources)).origin;
        let marked_for_no_source_known = !p.trust.is_trusted() && !origin.rests_on_untrusted();
        if marked_for_no_source_known {
            origin.trust = p.trust;
        }
        origin
    }

    fn supersede(&self, store: &ProposalStore, p: &mut Proposal, i: usize) -> Result<ChangeState, WriteError> {
        p.changes[i].set_state(ChangeState::Superseded, &self.device().id, self.now_ms());
        self.settle(store, p)?;
        Ok(ChangeState::Superseded)
    }

    pub fn resolve_proposal(&self, id: &ProposalId, accept: bool, in_editor: &dyn Fn(&NotePath) -> bool) -> ResolveReport {
        let mut report = ResolveReport::default();
        let Some(p) = self.proposal(id) else { return report };
        let mut renames_last: Vec<(ChangeOp, NotePath)> = p.pending_changes().filter_map(|c| Some((c.op, c.subject()?.clone()))).collect();
        renames_last.sort_by_key(|(op, _)| *op == ChangeOp::Rename);
        for (op, path) in renames_last {
            if matches!(op, ChangeOp::Edit | ChangeOp::Create) && in_editor(&path) && self.vault().exists(&path) {
                report.left.push(path);
                continue;
            }
            match self.resolve_change(id, &path, accept) {
                Ok(Some(_)) => report.done += 1,
                Ok(None) => {
                    report.done += 1;
                    report.conflicts_left += self.vault().read(&path).map_or(0, |t| self.review(id, &path, &t).hunks.len());
                }
                Err(e) => report.failed.push((path, e.to_string())),
            }
        }
        report
    }

    pub fn rename_hook(&self, from: &NotePath, to: &NotePath) {
        let store = self.proposals_store();
        for mut p in store.list().into_iter().filter(|p| p.status == ProposalStatus::Pending) {
            let mut changed = false;
            for c in p.changes.iter_mut().filter(|c| c.state.is_none()) {
                for f in [&mut c.path, &mut c.from] {
                    if f.as_ref() == Some(from) {
                        *f = Some(to.clone());
                        changed = true;
                    }
                }
            }
            if changed {
                p.updated = self.now_ms().max(p.updated + 1);
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "a suggestion that keeps the old path says the note isn't there when it is accepted"
                )]
                let _ = store.save(&p);
            }
        }
    }

    pub fn log_rename_by_person(&self, from: &NotePath, to: &NotePath) {
        if let Some(VersionLeft::Text(version)) = self.logged_version(from, i64::MIN) {
            let mut e = LedgerEntry::new(Actor::human(&self.device().id), Op::Rename, self.now_ms()).path(from);
            e.to = Some(to.clone());
            e.before = Some(version.clone());
            e.after = Some(version);
            self.record(&e);
        }
    }

    pub fn note_removed(&self, path: &NotePath) -> Vec<String> {
        if self.vault().exists(path) {
            return Vec::new();
        }
        let store = self.proposals_store();
        let mut out = Vec::new();
        for mut p in store.list().into_iter().filter(|p| p.status == ProposalStatus::Pending) {
            let mut hit = false;
            let (here, now) = (self.device().id.clone(), self.now_ms());
            for c in p.changes.iter_mut().filter(|c| c.state.is_none() && c.op != ChangeOp::Create && c.subject() == Some(path)) {
                c.set_state(ChangeState::Superseded, &here, now);
                hit = true;
            }
            if hit && self.settle(&store, &mut p).is_ok() {
                out.push(format!("{}'s suggestion for “{}” no longer applies: the note was deleted", p.actor.label, path.stem()));
            }
        }
        out
    }

    pub fn expire(&self) -> usize {
        let store = self.proposals_store();
        let now = self.now_ms();
        let mut n = 0;
        for mut p in store.list().into_iter().filter(|p| p.status == ProposalStatus::Pending && now - p.updated > EXPIRE_AFTER_MS) {
            p.status = ProposalStatus::Expired;
            p.updated = now;
            if store.save(&p).is_ok() && store.archive(&p.id).is_ok() {
                n += 1;
            }
        }
        store.purge_archive(now - PURGE_AFTER_MS, now);
        self.ledger().prune_reads(now - KEEP_READS_MS, now);
        n
    }

    pub fn restore_proposal(&self, id: &ProposalId) -> Result<(), WriteError> {
        self.proposals_store().restore(id, self.now_ms())
    }

    pub fn put_back(&self, prior: &Proposal, updated_after: i64) -> bool {
        let store = self.proposals_store();
        let now = self.now_ms();
        let (current, archived) = match store.load(&prior.id) {
            Some(p) => (p, false),
            None => match store.archived(now).into_iter().find(|p| p.id == prior.id) {
                Some(p) => (p, true),
                None => return false,
            },
        };
        if current.updated != updated_after {
            return false;
        }
        let mut back = prior.clone();
        back.updated = now.max(updated_after + 1);
        if store.save(&back).is_err() {
            return false;
        }
        if archived {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "a copy left in the archive only lists it there too; the waiting one is the one acted on"
            )]
            let _ = store.remove_archived(&current);
        }
        let mut e = LedgerEntry::new(self.decider(), Op::Revert, now);
        e.proposal = Some(prior.id.clone());
        e.from = Some(prior.actor.id.clone());
        self.record(&e);
        true
    }

    pub fn archived_proposals(&self) -> Vec<Proposal> {
        self.proposals_store().archived(self.now_ms())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{Actor, Change, ChangeSet, DeviceInfo, FixedClock, SubmitOutcome, Via};

    #[test]
    fn a_proposal_is_recorded_before_its_note_is_written_and_restored_when_the_write_fails() {
        let vault = quire_vault::Vault::in_memory(&[("N.md", "a\nb\n")]);
        let store = AgentStore::open(&vault, DeviceInfo { id: "d".into(), name: "D".into() }, FixedClock::new(1_793_000_000_000));
        let agent = Actor::agent("mcp:x", "X", Via::McpStdio, "d");
        let cs = ChangeSet::one(Change::Edit { path: "N.md".into(), new_text: "A\nb\n".into() });
        let SubmitOutcome::Proposed { id, .. } = store.submit(&agent, cs).unwrap() else { panic!() };
        let path = NotePath::new("N.md");
        let r = store.review(&id, &path, "a\nb\n");
        let accept = |h: &crate::proposal::Hunk| HunkDecision {
            hunk: h.id.clone(),
            action: HunkAction::Accepted,
            at: 0,
            text: None,
            other: crate::actor::Other::new(),
        };
        let ds: Vec<HunkDecision> = r.hunks.iter().map(accept).collect();
        let loaded = store.proposal(&id).unwrap().updated;
        let e = store.decide_inner(&id, &path, &ds, "a\nb\n", Some(loaded), |_, _| Err(WriteError::Io("disk full".into())));
        assert!(matches!(e, Err(DecideError::Write(_))));
        let p = store.proposal(&id).unwrap();
        assert_eq!(p.status, ProposalStatus::Pending);
        assert!(p.changes[0].decisions.is_empty(), "nothing decided: {:?}", p.changes[0].decisions);
        assert!(!store.log(&crate::LedgerQuery::default()).iter().any(|e| e.op == Op::Accept));
        let seen = p.updated;
        let saved_first = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&saved_first);
        let check = store.clone();
        let id2 = id.clone();
        store
            .decide_inner(&id, &path, &ds, "a\nb\n", Some(seen), move |_, _| {
                let on_disk = check.proposal(&id2).map(|p| p.updated);
                flag.store(on_disk.is_none_or(|u| u != seen), std::sync::atomic::Ordering::SeqCst);
                Ok((None, None))
            })
            .unwrap();
        assert!(saved_first.load(std::sync::atomic::Ordering::SeqCst));
        assert!(store.log(&crate::LedgerQuery::default()).iter().any(|e| e.op == Op::Accept));
    }
}
