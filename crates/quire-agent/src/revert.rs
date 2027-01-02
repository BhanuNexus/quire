// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;

use quire_vault::{ContentHash, NotePath};

use crate::actor::{Actor, ActorKind, Op, Provenance};
use crate::change::WriteError;
use crate::ids::{BatchId, ProposalId, RunId};
use crate::ledger::{LedgerEntry, LedgerQuery};
use crate::policy::{OpKind, Route};
use crate::proposal::{Proposal, ProposalChange, ProposalStatus, ProposalStore};
use crate::sessions::{ChangedBy, is_change_during};
use crate::store::AgentStore;

#[derive(Debug, Clone, Default)]
pub struct RevertSelector {
    pub actor: Option<String>,
    pub run: Option<RunId>,
    pub since: Option<i64>,
    pub paths: Option<Vec<NotePath>>,
    pub batch: Option<String>,
    pub until: Option<i64>,
    pub proposals: Option<Vec<ProposalId>>,
    pub session: Option<String>,
    pub also_by_anyone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevertAction {
    Restore { text: String, from: String },
    Trash { was: ContentHash },
    RenameBack { to: NotePath },
    Undelete { text: String },
    Propose { base: String, text: String },
    ProposeDelete,
    ProposeCreate { text: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevertStep {
    pub path: NotePath,
    pub action: RevertAction,
}

impl RevertStep {
    pub fn describe(&self) -> String {
        let name = self.path.stem();
        match &self.action {
            RevertAction::Restore { .. } => format!("Undo the changes to “{name}”"),
            RevertAction::Trash { .. } => format!("Move “{name}” to the trash: it was new"),
            RevertAction::RenameBack { to } => format!("Rename “{name}” back to “{}”", to.stem()),
            RevertAction::Undelete { .. } => format!("Bring back “{name}”"),
            RevertAction::Propose { .. } => format!("“{name}” was edited since: suggest the undo for review"),
            RevertAction::ProposeDelete => format!("Suggest deleting “{name}” for review: it was new, and maybe edited since"),
            RevertAction::ProposeCreate { .. } => format!("Suggest bringing back “{name}”, for review"),
        }
    }
}

impl RevertAction {
    fn for_review(self) -> Self {
        match self {
            Self::Restore { text, from } => Self::Propose { base: from, text },
            Self::Trash { .. } => Self::ProposeDelete,
            Self::Undelete { text } => Self::ProposeCreate { text },
            other => other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RevertPlan {
    pub events: Vec<LedgerEntry>,
    pub steps: Vec<RevertStep>,
    pub skipped: Vec<(NotePath, String)>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RevertReport {
    pub batch: String,
    pub applied: usize,
    pub proposal: Option<ProposalId>,
    pub failed: Vec<(NotePath, String)>,
}

const fn is_write(op: Op) -> bool {
    matches!(op, Op::Write | Op::Create | Op::Rename | Op::Delete | Op::Revert)
}

fn creates(e: &LedgerEntry) -> bool {
    e.op == Op::Create || (matches!(e.op, Op::Accept | Op::Observe) && e.before.is_none() && e.snap_before.is_none())
}

fn deletes(e: &LedgerEntry) -> bool {
    e.op == Op::Delete || (e.op == Op::Observe && e.after.is_none())
}

const fn op_kind(op: Op) -> OpKind {
    match op {
        Op::Create => OpKind::Create,
        Op::Rename => OpKind::Rename,
        Op::Delete => OpKind::Delete,
        _ => OpKind::Edit,
    }
}

const MAX_RENAMES_FOLLOWED: usize = 16;
const VERSIONS_TO_SEARCH: usize = 200;

const BAD_PATH: &str = "the path isn't one Quire may write (hidden, outside the vault, or not a vault path)";

const BEFORE_GONE: &str = "the version before the change isn't in history any more";
const NOT_UTF8: &str = "it wasn't UTF-8 text, so Quire couldn't keep the version before the change";
const AFTER_GONE: &str = "the agent's version isn't in history any more";

fn merge_keep_mine(base: &str, mine: &str, theirs: &str) -> String {
    use quire_text::merge::Region;
    let mut out = String::new();
    for r in quire_text::merge::merge3_regions(base, mine, theirs) {
        let lines = match &r {
            Region::Same(l) | Region::Both(l) => l,
            Region::Mine { mine, .. } | Region::Conflict { mine, .. } => mine,
            Region::Theirs { theirs, .. } => theirs,
        };
        for l in lines {
            out.push_str(l);
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OnOverlap {
    GiveUp,
    KeepTextAsItIs,
}

fn undo_newest_first(start: &str, changes: &[(String, String)], on_overlap: OnOverlap) -> Option<String> {
    let mut text = start.to_string();
    for (before, after) in changes.iter().rev() {
        if text == *after {
            text.clone_from(before);
            continue;
        }
        let m = quire_text::merge::merge3(after, &text, before);
        text = if m.is_clean() {
            m.text
        } else if on_overlap == OnOverlap::KeepTextAsItIs {
            merge_keep_mine(after, &text, before)
        } else {
            return None;
        };
    }
    Some(text)
}

impl AgentStore {
    fn version(&self, paths: &[&NotePath], at: Option<i64>, hash: Option<&ContentHash>) -> Option<String> {
        for p in paths {
            let hist = self.vault().history(p);
            if let Some(t) = at
                && let Some(s) = hist.iter().find(|s| s.at_ms == t)
                && let Ok(text) = self.vault().read_snapshot(s)
                && hash.is_none_or(|h| ContentHash::of(&text) == *h)
            {
                return Some(text);
            }
            if let Some(h) = hash {
                for s in hist.iter().take(VERSIONS_TO_SEARCH) {
                    if let Ok(text) = self.vault().read_snapshot(s)
                        && ContentHash::of(&text) == *h
                    {
                        return Some(text);
                    }
                }
            }
        }
        hash.and_then(|h| self.shared_text(h))
    }

    fn revert_events(&self, sel: &RevertSelector) -> Vec<LedgerEntry> {
        let q = LedgerQuery { since: sel.since, actor: None, run: sel.run.clone() };
        let by = |e: &LedgerEntry| -> Option<String> {
            match e.op {
                _ if sel.session.is_some() => sel
                    .session
                    .as_ref()
                    .filter(|s| is_change_during(e, s) && (sel.also_by_anyone || ChangedBy::of(e) > ChangedBy::Anyone))
                    .map(|_| e.actor.id.clone()),
                Op::Accept => e.from.clone(),
                op if is_write(op) && (e.actor.kind != ActorKind::Human || sel.batch.is_some()) => Some(e.actor.id.clone()),
                _ => None,
            }
        };
        let of_run = |e: &LedgerEntry| {
            e.op == Op::Accept && sel.proposals.as_ref().is_some_and(|ps| e.proposal.as_ref().is_some_and(|p| ps.contains(p)))
        };
        self.log(&q)
            .into_iter()
            .filter(|e| by(e).is_some_and(|a| sel.actor.as_ref().is_none_or(|want| *want == a)))
            .filter(|e| e.op != Op::Accept || e.snap_after.is_some() || e.after.is_some())
            .filter(|e| sel.batch.as_ref().is_none_or(|b| e.batch.as_ref() == Some(b)))
            .filter(|e| of_run(e) || sel.until.is_none_or(|u| e.at <= u))
            .filter(|e| {
                sel.paths
                    .as_ref()
                    .is_none_or(|ps| e.path.as_ref().is_some_and(|p| ps.contains(p)) || e.to.as_ref().is_some_and(|p| ps.contains(p)))
            })
            .collect()
    }

    fn version_to_bring_back(&self, known_paths: &[&NotePath], e: &LedgerEntry) -> Result<String, String> {
        let text = self.version(known_paths, e.snap_before, e.before.as_ref()).ok_or(BEFORE_GONE)?;
        if text.contains(char::REPLACEMENT_CHARACTER) { Err(NOT_UTF8.into()) } else { Ok(text) }
    }

    fn plan_note(&self, known_paths: &[&NotePath], evs: &[&LedgerEntry], current: Option<String>) -> Result<Option<RevertAction>, String> {
        let (Some(first), Some(last)) = (evs.first(), evs.last()) else { return Ok(None) };
        let created = creates(first);
        let deleted = deletes(last) && evs.len() > usize::from(created);
        if created && current.is_none() {
            return Ok(None);
        }
        let middle = &evs[usize::from(created)..evs.len() - usize::from(deleted)];
        let mut changes = Vec::with_capacity(middle.len());
        for e in middle {
            let before = self.version_to_bring_back(known_paths, e)?;
            let after = self.version(known_paths, e.snap_after, e.after.as_ref()).ok_or(AFTER_GONE)?;
            changes.push((before, after));
        }
        if deleted {
            if current.is_some() {
                return Err("a note with that name exists again".into());
            }
            let gone = self.version_to_bring_back(known_paths, last)?;
            let text = undo_newest_first(&gone, &changes, OnOverlap::KeepTextAsItIs).unwrap_or(gone);
            return Ok(Some(RevertAction::Undelete { text }));
        }
        let Some(current) = current else { return Err("it was deleted since".into()) };
        if created {
            let as_created = self.version(known_paths, first.snap_after, first.after.as_ref());
            let without_later_agent_edits = undo_newest_first(&current, &changes, OnOverlap::GiveUp);
            return Ok(Some(match (as_created, without_later_agent_edits) {
                (Some(m), Some(r)) if m == r => RevertAction::Trash { was: ContentHash::of(&current) },
                _ => RevertAction::ProposeDelete,
            }));
        }
        let Some((first_before, _)) = changes.first() else { return Ok(None) };
        if current == *first_before {
            return Ok(None);
        }
        match undo_newest_first(&current, &changes, OnOverlap::GiveUp) {
            Some(text) if text == current => Ok(None),
            Some(text) => Ok(Some(RevertAction::Restore { text, from: current })),
            None => {
                let base = changes.last().map_or_default(|(_, a)| a.clone());
                let text = undo_newest_first(&base, &changes, OnOverlap::KeepTextAsItIs).unwrap_or_else(|| first_before.clone());
                Ok(Some(RevertAction::Propose { base, text }))
            }
        }
    }

    fn may_undo_directly(&self, path: &NotePath, evs: &[&LedgerEntry]) -> bool {
        evs.iter().all(|e| {
            !e.other.contains_key(crate::shared::FROM_SHARED)
                || (e.actor.kind == ActorKind::Agent
                    && self.effective(&e.actor, path, op_kind(e.op)).0.route(op_kind(e.op)) == Route::Apply)
        })
    }

    pub fn revert_plan(&self, sel: &RevertSelector) -> RevertPlan {
        let events = self.revert_events(sel);
        let mut plan = RevertPlan { events: events.clone(), ..RevertPlan::default() };
        if events.is_empty() {
            plan.note = Some("Nothing to undo: no matching changes.".into());
            return plan;
        }
        let vault = self.vault();
        let mut renamed: BTreeMap<NotePath, NotePath> = BTreeMap::new();
        for e in events.iter().rev().filter(|e| e.op == Op::Rename) {
            let (Some(from), Some(to)) = (&e.path, &e.to) else { continue };
            let now_at = renamed.get(to).cloned().unwrap_or_else(|| to.clone());
            if crate::vault_path::vault_file(vault, from).is_err() || crate::vault_path::vault_file(vault, &now_at).is_err() {
                plan.skipped.push((now_at, BAD_PATH.into()));
                continue;
            }
            if !self.may_undo_directly(&now_at, &[e]) {
                plan.skipped.push((now_at, "it was renamed on another device; rename it back yourself if you want".into()));
                continue;
            }
            if !vault.exists(&now_at) {
                plan.skipped.push((to.clone(), "it isn't there any more".into()));
                continue;
            }
            if vault.exists(from) && !from.as_str().eq_ignore_ascii_case(now_at.as_str()) {
                plan.skipped.push((now_at, format!("“{}” is taken, so it can't be renamed back", from.stem())));
                continue;
            }
            plan.steps.push(RevertStep { path: now_at.clone(), action: RevertAction::RenameBack { to: from.clone() } });
            renamed.insert(now_at, from.clone());
        }
        let home = |p: &NotePath| -> NotePath {
            let mut p = p.clone();
            for _ in 0..MAX_RENAMES_FOLLOWED {
                match renamed.get(&p) {
                    Some(next) if *next != p => p = next.clone(),
                    _ => break,
                }
            }
            p
        };
        let now_at: BTreeMap<NotePath, NotePath> = renamed.iter().map(|(now, home)| (home.clone(), now.clone())).collect();
        let mut by_path: BTreeMap<NotePath, Vec<&LedgerEntry>> = BTreeMap::new();
        for e in events.iter().filter(|e| e.op != Op::Rename) {
            if let Some(p) = &e.path {
                by_path.entry(home(p)).or_default().push(e);
            }
        }
        for (path, evs) in by_path {
            let recorded: Vec<&NotePath> = evs.iter().filter_map(|e| e.path.as_ref()).collect();
            let here = now_at.get(&path).unwrap_or(&path);
            let mut known_paths = vec![here, &path];
            known_paths.extend(recorded.iter().copied());
            if crate::vault_path::vault_file(vault, &path).is_err() || crate::vault_path::vault_file(vault, here).is_err() {
                plan.skipped.push((path, BAD_PATH.into()));
                continue;
            }
            let current = vault.read(here).ok();
            let direct = self.may_undo_directly(&path, &evs);
            match self.plan_note(&known_paths, &evs, current) {
                Ok(Some(action)) => {
                    let action = if direct { action } else { action.for_review() };
                    plan.steps.push(RevertStep { path, action });
                }
                Ok(None) => {}
                Err(why) => plan.skipped.push((path, why)),
            }
        }
        if plan.steps.is_empty() && plan.note.is_none() {
            plan.note = Some(if plan.skipped.is_empty() {
                "Nothing to undo: those changes are already gone.".into()
            } else {
                "Nothing can be undone.".into()
            });
        }
        plan
    }

    pub fn revert_apply(&self, plan: &RevertPlan, title: &str) -> RevertReport {
        let now = self.now_ms();
        let batch = BatchId::new(now).to_string();
        let actor = Actor::job("revert", &self.device().id);
        let mut report = RevertReport { batch: batch.clone(), ..RevertReport::default() };
        let vault = self.vault().clone();
        let mut proposed: Vec<ProposalChange> = Vec::new();
        let prov = |text: &str| {
            let mut p = Provenance::new(actor.clone(), Op::Revert, text, now);
            p.other.insert("batch".into(), batch.clone().into());
            p.to_json()
        };
        let mut steps: Vec<&RevertStep> = plan.steps.iter().collect();
        steps.sort_by_key(|s| !matches!(s.action, RevertAction::RenameBack { .. }));
        for s in steps {
            let mut e = LedgerEntry::new(actor.clone(), Op::Revert, now).path(&s.path);
            e.batch = Some(batch.clone());
            let r: Result<(), WriteError> = (|| {
                crate::vault_path::vault_file(&vault, &s.path)?;
                if let RevertAction::RenameBack { to } = &s.action {
                    crate::vault_path::vault_file(&vault, to)?;
                }
                match &s.action {
                    RevertAction::Restore { text, from } => {
                        let cur = vault.read(&s.path)?;
                        let restored = text;
                        let text = if cur == *from {
                            text.clone()
                        } else {
                            let m = quire_text::merge::merge3(from, &cur, text);
                            if !m.is_clean() {
                                proposed.push(ProposalChange::edit(&s.path, from, text));
                                return Ok(());
                            }
                            if m.text == cur {
                                return Ok(());
                            }
                            m.text
                        };
                        let text = &text;
                        vault.snapshot(&s.path, &cur, now - 1, true)?;
                        e.snap_before = self.newest_snapshot(&s.path);
                        e.before = Some(ContentHash::of(&cur));
                        self.write_over(&s.path, Some(&cur), text)?;
                        self.keep_version(&s.path, text, now, Some(&prov(text)));
                        e.snap_after = self.newest_snapshot(&s.path);
                        e.after = Some(ContentHash::of(text));
                        e.origin = self.record_of_return(&s.path, Some(&cur), text, restored);
                    }
                    RevertAction::Trash { was } => {
                        let cur = vault.read(&s.path)?;
                        if ContentHash::of(&cur) != *was {
                            proposed.push(ProposalChange::delete(&s.path));
                            return Ok(());
                        }
                        vault.snapshot(&s.path, &cur, now - 1, true)?;
                        e.snap_before = self.newest_snapshot(&s.path);
                        e.before = Some(ContentHash::of(&cur));
                        self.trash_over(&s.path, &cur)?;
                        e.op = Op::Delete;
                    }
                    RevertAction::RenameBack { to } => {
                        let text = vault.read(&s.path)?;
                        self.rename_file(&s.path, to, true)?;
                        self.rename_hook(&s.path, to);
                        e.op = Op::Rename;
                        e.to = Some(to.clone());
                        e.before = Some(ContentHash::of(&text));
                        e.after = Some(ContentHash::of(&text));
                    }
                    RevertAction::Undelete { text } => {
                        if vault.exists(&s.path) {
                            return Err(WriteError::AlreadyExists { path: s.path.clone() });
                        }
                        self.write_over(&s.path, None, text)?;
                        self.keep_version(&s.path, text, now, Some(&prov(text)));
                        e.op = Op::Create;
                        e.snap_after = self.newest_snapshot(&s.path);
                        e.after = Some(ContentHash::of(text));
                        e.origin = self.record_of_return(&s.path, None, text, text);
                    }
                    RevertAction::Propose { base, text } => {
                        proposed.push(ProposalChange::edit(&s.path, base, text));
                        return Ok(());
                    }
                    RevertAction::ProposeDelete => {
                        proposed.push(ProposalChange::delete(&s.path));
                        return Ok(());
                    }
                    RevertAction::ProposeCreate { text } => {
                        proposed.push(ProposalChange::create(&s.path, text));
                        return Ok(());
                    }
                }
                self.record(&e);
                report.applied += 1;
                Ok(())
            })();
            if let Err(err) = r {
                report.failed.push((s.path.clone(), err.to_string()));
            }
        }
        if !proposed.is_empty() {
            let p = Proposal {
                format: crate::proposal::PROPOSAL_FORMAT,
                id: ProposalId::new(now),
                created: now,
                updated: now,
                status: ProposalStatus::Pending,
                actor: actor.clone(),
                run: None,
                title: title.to_string(),
                rationale: "These notes were edited after the changes being undone. Review the undo hunk by hunk.".into(),
                sources: Vec::new(),
                trust: crate::actor::Trust::Trusted,
                untrusted_source: None,
                changes: proposed,
                other: crate::actor::Other::new(),
            };
            match ProposalStore::new(vault).save(&p) {
                Ok(()) => report.proposal = Some(p.id),
                Err(e) => report.failed.push((NotePath::new(""), e.to_string())),
            }
        }
        if report.applied > 0 {
            let mut e = LedgerEntry::new(actor, Op::Batch, now);
            e.batch = Some(batch);
            self.record(&e);
        }
        report
    }

    pub fn propose_revert(&self, sel: &RevertSelector, actor: &Actor, title: &str) -> Result<Option<ProposalId>, WriteError> {
        let plan = self.revert_plan(sel);
        let vault = self.vault();
        let mut changes = Vec::new();
        for s in &plan.steps {
            changes.push(match &s.action {
                RevertAction::Restore { text, from } => ProposalChange::edit(&s.path, from, text),
                RevertAction::Propose { base, text } => ProposalChange::edit(&s.path, base, text),
                RevertAction::Trash { .. } | RevertAction::ProposeDelete => ProposalChange::delete(&s.path),
                RevertAction::RenameBack { to } => ProposalChange::rename(&s.path, to, true),
                RevertAction::Undelete { text } | RevertAction::ProposeCreate { text } => ProposalChange::create(&s.path, text),
            });
        }
        if changes.is_empty() {
            return Ok(None);
        }
        let now = self.now_ms();
        let p = Proposal {
            format: crate::proposal::PROPOSAL_FORMAT,
            id: ProposalId::new(now),
            created: now,
            updated: now,
            status: ProposalStatus::Pending,
            actor: actor.clone(),
            run: None,
            title: title.to_string(),
            rationale: String::new(),
            sources: Vec::new(),
            trust: crate::actor::Trust::Trusted,
            untrusted_source: None,
            changes,
            other: crate::actor::Other::new(),
        };
        ProposalStore::new(vault.clone()).save(&p)?;
        let mut e = LedgerEntry::new(actor.clone(), Op::Propose, now);
        e.proposal = Some(p.id.clone());
        self.record(&e);
        Ok(Some(p.id))
    }
}
