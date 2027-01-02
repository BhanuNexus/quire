// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::fmt::Write as _;

use quire_markdown::frontmatter;
use quire_vault::{ContentHash, NotePath, Vault};

use crate::actor::{Actor, ActorKind, MINUTE_MS, Op, Trust};
use crate::change::{Change, ChangeSet, SubmitOutcome, Violation, WriteError};
use crate::ids::{BatchId, ProposalId};
use crate::ledger::LedgerEntry;
use crate::origin::Basis;
use crate::origin_store::Recorded;
use crate::policy::{OpKind, Route};
use crate::proposal::{Proposal, ProposalChange, ProposalFilter, ProposalStatus, ProposalStore};
use crate::store::AgentStore;
use crate::vault_path::canonical_path;

const AMEND_ATTEMPTS: usize = 8;

type PropertyOps = (Vec<(String, quire_markdown::Value)>, Vec<String>);

struct Planned {
    change: Change,
    route: Route,
    before: Option<String>,
    after: Option<String>,
    props: Option<PropertyOps>,
}

impl AgentStore {
    pub fn submit(&self, actor: &Actor, mut cs: ChangeSet) -> Result<SubmitOutcome, WriteError> {
        let policy = self.policy();
        let changes = std::mem::take(&mut cs.changes);
        if changes.len() as u64 > u64::from(policy.limits.max_files_per_change) {
            return Err(WriteError::TooLarge { limit: u64::from(policy.limits.max_files_per_change) });
        }
        self.rate_check(actor, policy.limits.writes_per_minute, false)?;
        let changes = if actor.kind == ActorKind::Agent { self.edits_to_own_creates(actor, changes) } else { changes };
        let mut planned = Vec::with_capacity(changes.len());
        for change in changes {
            planned.push(self.plan_one(actor, change, policy.limits.max_write_bytes)?);
        }
        if actor.kind == ActorKind::Agent {
            let own = self.own_pending(actor);
            for p in &mut planned {
                if let Change::Create { path, .. } = &p.change
                    && own.iter().any(|o| o.changes.iter().any(|c| c.is_pending_create_of(path)))
                {
                    p.route = Route::Propose;
                }
            }
        }
        for (path, expected) in &cs.expected {
            let path = canonical_path(path)?;
            if self.pending_text(actor, &path).is_some_and(|(_, h)| h == *expected) {
                continue;
            }
            if let Ok(text) = self.vault().storage().read(&path) {
                let current = ContentHash::of(&text);
                if current != *expected {
                    return Err(WriteError::VersionConflict {
                        path,
                        expected: expected.clone(),
                        current,
                        diff_since: String::new(),
                        merged_preview: None,
                    });
                }
            }
        }
        for p in &planned {
            if let (Change::Create { path, .. } | Change::Edit { path, .. }, Some(after)) = (&p.change, &p.after) {
                self.refuse_false_claims(actor, path, p.before.as_deref(), after)?;
            }
        }
        self.check_contracts(actor, &planned)?;
        let writer = cs.accepted_from.as_ref().unwrap_or(actor);
        cs.sources = self.sources_of_change(writer, &cs.sources);
        let out = if planned.iter().all(|p| p.route == Route::Apply) {
            self.apply(actor, &cs, planned)
        } else {
            self.propose(actor, &cs, &planned, policy.limits.max_pending_per_client)
        }?;
        #[expect(clippy::let_underscore_must_use, reason = "the write is done: this only counts it (checked before it)")]
        let _ = self.rate_check(actor, policy.limits.writes_per_minute, true);
        Ok(out)
    }

    fn check_new_path(&self, path: &NotePath) -> Result<(), WriteError> {
        let storage = self.vault().storage();
        if let (Some(root), Some(abs)) = (storage.absolute(&NotePath::new("")), storage.absolute(path)) {
            let root = root.canonicalize().unwrap_or(root);
            let mut probe = abs.parent().map(std::path::Path::to_path_buf);
            while let Some(p) = probe {
                if p.exists() {
                    if !p.canonicalize().is_ok_and(|c| c.starts_with(&root)) {
                        return Err(WriteError::InvalidPath { reason: format!("{path}: leads outside the vault") });
                    }
                    break;
                }
                probe = p.parent().map(std::path::Path::to_path_buf);
            }
        }
        let lower = path.as_str().to_lowercase();
        if let Some(other) = storage.list().unwrap_or_default().into_iter().find(|p| p.as_str().to_lowercase() == lower && p != path) {
            return Err(WriteError::InvalidPath { reason: format!("{path}: differs only in case from {other}") });
        }
        Ok(())
    }

    fn check_existing_path(&self, path: &NotePath) -> Result<(), WriteError> {
        let storage = self.vault().storage();
        if let (Some(root), Some(abs)) = (storage.absolute(&NotePath::new("")), storage.absolute(path))
            && abs.exists()
        {
            let root = root.canonicalize().unwrap_or(root);
            if !abs.canonicalize().is_ok_and(|c| c.starts_with(&root)) {
                return Err(WriteError::InvalidPath { reason: format!("{path}: leads outside the vault") });
            }
        }
        Ok(())
    }

    fn plan_one(&self, actor: &Actor, change: Change, limit: u64) -> Result<Planned, WriteError> {
        let vault = self.vault();
        let read = |p: &NotePath| vault.storage().read(p).map_err(WriteError::from);
        let mut props = None;
        let (change, op, before, after) = match change {
            Change::Create { path, text } => {
                let path = canonical_path(&path)?;
                if vault.exists(&path) {
                    return Err(WriteError::AlreadyExists { path });
                }
                self.check_new_path(&path)?;
                (Change::Create { path, text: text.clone() }, OpKind::Create, None, Some(text))
            }
            Change::Edit { path, new_text } => {
                let path = canonical_path(&path)?;
                self.check_existing_path(&path)?;
                let before = read(&path)?;
                (Change::Edit { path, new_text: new_text.clone() }, OpKind::Edit, Some(before), Some(new_text))
            }
            Change::SetProperties { path, set, remove } => {
                let path = canonical_path(&path)?;
                self.check_existing_path(&path)?;
                let before = read(&path)?;
                let text = set_props(&before, &set, &remove);
                props = Some((set, remove));
                (Change::Edit { path, new_text: text.clone() }, OpKind::Edit, Some(before), Some(text))
            }
            Change::Rename { from, to, update_links } => {
                let (from, to) = (canonical_path(&from)?, canonical_path(&to)?);
                self.check_existing_path(&from)?;
                let before = read(&from)?;
                if vault.exists(&to) && !to.as_str().eq_ignore_ascii_case(from.as_str()) {
                    return Err(WriteError::AlreadyExists { path: to });
                }
                if !to.as_str().eq_ignore_ascii_case(from.as_str()) {
                    self.check_new_path(&to)?;
                }
                let (to_mode, to_zone) = self.effective(actor, &to, OpKind::Create);
                if to_mode.route(OpKind::Create) == Route::Deny {
                    return Err(WriteError::PermissionDenied { path: to, zone: to_zone, mode: to_mode });
                }
                (Change::Rename { from, to, update_links }, OpKind::Rename, Some(before), None)
            }
            Change::Delete { path } => {
                let path = canonical_path(&path)?;
                self.check_existing_path(&path)?;
                let before = read(&path)?;
                (Change::Delete { path }, OpKind::Delete, Some(before), None)
            }
        };
        if let Some(t) = &after
            && t.len() as u64 > limit
        {
            return Err(WriteError::TooLarge { limit });
        }
        let path = change.path().clone();
        let (mode, zone) = self.effective(actor, &path, op);
        let mut route = mode.route(op);
        if let Change::Rename { from, to, update_links } = &change {
            route = route.min(self.effective(actor, to, OpKind::Create).0.route(OpKind::Create));
            if *update_links && route == Route::Apply && self.links_need_review(actor, from, to) {
                route = Route::Propose;
            }
        }
        match route {
            Route::Deny => Err(WriteError::PermissionDenied { path, zone, mode }),
            Route::Immutable => Err(WriteError::RawIsImmutable { path }),
            Route::Propose | Route::Apply => Ok(Planned { change, route, before, after, props }),
        }
    }

    fn links_need_review(&self, actor: &Actor, from: &NotePath, to: &NotePath) -> bool {
        let vault = self.vault();
        let by_name = quire_vault::LinkRewrite {
            old_stem: from.stem(),
            old_path: from.without_ext(),
            new_stem: to.stem(),
            resolves: None,
            new_path: None,
        };
        let by_path = quire_vault::LinkRewrite { new_path: Some(to.without_ext()), ..by_name.clone() };
        vault.notes().unwrap_or_default().iter().filter(|p| *p != from).any(|p| {
            let Ok(src) = vault.read(p) else { return false };
            let touched = quire_vault::rewrite_links(&src, &by_name).is_some() || quire_vault::rewrite_links(&src, &by_path).is_some();
            touched && self.effective(actor, p, OpKind::Edit).0.route(OpKind::Edit) != Route::Apply
        })
    }

    fn check_contracts(&self, actor: &Actor, planned: &[Planned]) -> Result<(), WriteError> {
        if actor.kind != ActorKind::Agent {
            return Ok(());
        }
        let contracts = self.contracts();
        if contracts.is_empty() {
            return Ok(());
        }
        let notes = self.vault().notes().unwrap_or_default();
        let created: Vec<NotePath> =
            planned.iter().filter(|p| matches!(p.change, Change::Create { .. })).map(|p| p.change.path().clone()).collect();
        for p in planned {
            let (path, text) = match &p.change {
                Change::Create { path, text } => (path, text.as_str()),
                Change::Edit { path, .. } => (path, p.after.as_deref().unwrap_or_default()),
                Change::Rename { to, .. } => (to, p.before.as_deref().unwrap_or_default()),
                Change::Delete { .. } | Change::SetProperties { .. } => continue,
            };
            let kind = frontmatter::parse(text).and_then(|fm| fm.get("type").and_then(|v| v.as_str().map(str::to_string)));
            for c in contracts.iter().filter(|c| c.applies_to(path.as_str(), kind.as_deref())) {
                let resolves = |t: &str| {
                    Vault::resolve_among(&notes, t, Some(path)).is_some() || Vault::resolve_among(&created, t, Some(path)).is_some()
                };
                let violations: Vec<Violation> = c.check(text, &resolves);
                if !violations.is_empty() {
                    return Err(WriteError::ContractViolation { contract: c.name.clone(), violations });
                }
            }
        }
        Ok(())
    }

    fn rate_file(actor: &Actor) -> NotePath {
        NotePath::new(format!(".quire/agent/rate/{}.txt", &ContentHash::of(&actor.id).hex()[..16]))
    }

    fn recent_writes(&self, actor: &Actor, now: i64) -> Vec<i64> {
        let storage = self.vault().storage();
        let mut times: Vec<i64> = storage
            .read(&Self::rate_file(actor))
            .map_or_default(|t| t.lines().filter_map(|l| l.split_whitespace().next()?.parse().ok()).collect());
        times.retain(|t| now - t < MINUTE_MS && *t <= now);
        times.sort_unstable();
        times
    }

    pub fn writes_left(&self, actor: &Actor) -> u32 {
        let per_minute = self.policy().limits.writes_per_minute;
        if actor.kind != ActorKind::Agent || per_minute == 0 {
            return u32::MAX;
        }
        let used = u32::try_from(self.recent_writes(actor, self.now_ms()).len()).unwrap_or(u32::MAX);
        per_minute.saturating_sub(used)
    }

    fn rate_check(&self, actor: &Actor, per_minute: u32, record: bool) -> Result<(), WriteError> {
        if actor.kind != ActorKind::Agent || per_minute == 0 {
            return Ok(());
        }
        let now = self.now_ms();
        let file = Self::rate_file(actor);
        let storage = self.vault().storage();
        let _guard = self.rate_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut times = self.recent_writes(actor, now);
        if times.len() >= per_minute as usize {
            let oldest = times.first().copied().unwrap_or(now);
            let wait = u64::try_from((oldest + MINUTE_MS - now).max(1)).unwrap_or(1);
            return Err(WriteError::RateLimited { retry_after_ms: wait });
        }
        if record {
            times.push(now);
            let text = times.iter().fold(String::new(), |mut s, t| {
                writeln!(s, "{t}").expect("a String takes any text");
                s
            });
            #[expect(clippy::let_underscore_must_use, reason = "at worst this write goes uncounted")]
            let _ = storage.write_atomic(&file, &text);
        }
        Ok(())
    }

    fn edits_to_own_creates(&self, actor: &Actor, changes: Vec<Change>) -> Vec<Change> {
        let vault = self.vault();
        let cell = std::cell::OnceCell::new();
        let pending = || cell.get_or_init(|| self.own_pending(actor));
        changes
            .into_iter()
            .map(|c| match c {
                Change::Edit { path, new_text } if !vault.exists(&path) => {
                    let proposed = pending().iter().any(|p| p.changes.iter().any(|ch| ch.is_pending_create_of(&path)));
                    if proposed { Change::Create { path, text: new_text } } else { Change::Edit { path, new_text } }
                }
                Change::SetProperties { path, set, remove } if !vault.exists(&path) => {
                    let text = pending()
                        .iter()
                        .find_map(|p| p.changes.iter().find(|ch| ch.is_pending_create_of(&path)).and_then(|ch| ch.text.clone()));
                    match text {
                        Some(t) => Change::Create { text: set_props(&t, &set, &remove), path },
                        None => Change::SetProperties { path, set, remove },
                    }
                }
                other => other,
            })
            .collect()
    }

    pub fn add_attachment(&self, actor: &Actor, file_name: &str, bytes: &[u8], source: Option<&str>) -> Result<NotePath, WriteError> {
        let policy = self.policy();
        if actor.kind == ActorKind::Agent && bytes.len() as u64 > policy.limits.max_write_bytes {
            return Err(WriteError::TooLarge { limit: policy.limits.max_write_bytes });
        }
        self.rate_check(actor, policy.limits.writes_per_minute, false)?;
        let vault = self.vault();
        let path = canonical_path(&vault.attachment_path(file_name))?;
        if vault.exists(&path) {
            return Err(WriteError::AlreadyExists { path });
        }
        self.check_new_path(&path)?;
        let (mode, zone) = self.effective(actor, &path, OpKind::Create);
        if mode.route(OpKind::Create) != Route::Apply {
            return Err(WriteError::PermissionDenied { path, zone, mode });
        }
        vault.storage().write_bytes_atomic(&path, bytes)?;
        let mut e = LedgerEntry::new(actor.clone(), Op::Create, self.now_ms()).path(&path);
        e.bytes = Some(bytes.len() as u64);
        if let Some(src) = source {
            e.other.insert("source".into(), serde_json::Value::from(src));
        }
        self.record(&e);
        #[expect(clippy::let_underscore_must_use, reason = "the write is done: this only counts it (checked before it)")]
        let _ = self.rate_check(actor, policy.limits.writes_per_minute, true);
        Ok(path)
    }

    fn apply(&self, actor: &Actor, cs: &ChangeSet, planned: Vec<Planned>) -> Result<SubmitOutcome, WriteError> {
        let vault = self.vault();
        let now = self.now_ms();
        let batch = (planned.len() > 1).then(|| BatchId::new(now).to_string());
        let mut versions = Vec::new();
        let writer = cs.accepted_from.as_ref().unwrap_or(actor);
        let basis = self.basis(&cs.sources);
        let during = self.sessions_of(actor);
        for p in planned {
            let mut entry = LedgerEntry::new(actor.clone(), Op::Write, now);
            entry.run.clone_from(&cs.run);
            entry.batch.clone_from(&batch);
            entry.happened_during(&during);
            match p.change {
                Change::Create { path, text } => {
                    self.write_over(&path, None, &text)?;
                    let Recorded { origin, trust } = self.record_of(writer, &path, None, &text, &basis);
                    self.keep_version(&path, &text, now, Some(&self.provenance(actor, cs, Op::Create, &text, trust)));
                    entry.origin = origin;
                    entry.op = Op::Create;
                    entry.after = Some(ContentHash::of(&text));
                    entry.snap_after = self.newest_snapshot(&path);
                    entry.bytes = Some(text.len() as u64);
                    versions.push((path.clone(), ContentHash::of(&text)));
                    entry.path = Some(path);
                }
                Change::Edit { path, new_text } => {
                    let before = p.before.unwrap_or_default();
                    if before != new_text {
                        vault.snapshot(&path, &before, now - 1, true)?;
                        entry.snap_before = self.newest_snapshot(&path);
                        self.write_over(&path, Some(&before), &new_text)?;
                        let Recorded { origin, trust } = self.record_of(writer, &path, Some(&before), &new_text, &basis);
                        self.keep_version(&path, &new_text, now, Some(&self.provenance(actor, cs, Op::Write, &new_text, trust)));
                        entry.origin = origin;
                        entry.snap_after = self.newest_snapshot(&path);
                    }
                    entry.before = Some(ContentHash::of(&before));
                    entry.after = Some(ContentHash::of(&new_text));
                    entry.bytes = Some(new_text.len() as u64);
                    versions.push((path.clone(), ContentHash::of(&new_text)));
                    entry.path = Some(path);
                }
                Change::Rename { from, to, update_links } => {
                    let text = p.before.unwrap_or_default();
                    vault.snapshot(&from, &text, now - 1, true)?;
                    self.log_doubt(&from, &text);
                    let updated = self.rename_file(&from, &to, update_links)?;
                    let batch = batch.clone().or_else(|| (!updated.is_empty()).then(|| BatchId::new(now).to_string()));
                    entry.batch.clone_from(&batch);
                    for (other, old_text, new_text) in updated {
                        let mut e = LedgerEntry::new(actor.clone(), Op::Write, now).path(&other);
                        e.run.clone_from(&cs.run);
                        e.batch.clone_from(&batch);
                        e.happened_during(&during);
                        self.keep_version(&other, &old_text, now - 1, None);
                        e.snap_before = self.newest_snapshot(&other);
                        let Recorded { origin, trust } = self.record_of(writer, &other, Some(&old_text), &new_text, &Basis::default());
                        self.keep_version(&other, &new_text, now, Some(&self.provenance(actor, cs, Op::Write, &new_text, trust)));
                        e.origin = origin;
                        e.snap_after = self.newest_snapshot(&other);
                        e.before = Some(ContentHash::of(&old_text));
                        e.after = Some(ContentHash::of(&new_text));
                        self.record(&e);
                    }
                    self.rename_hook(&from, &to);
                    entry.op = Op::Rename;
                    entry.before = Some(ContentHash::of(&text));
                    entry.after = Some(ContentHash::of(&text));
                    entry.to = Some(to.clone());
                    versions.push((to, ContentHash::of(&text)));
                    entry.path = Some(from);
                }
                Change::Delete { path } => {
                    let text = p.before.unwrap_or_default();
                    vault.snapshot(&path, &text, now - 1, true)?;
                    entry.snap_before = self.newest_snapshot(&path);
                    self.trash_over(&path, &text)?;
                    entry.op = Op::Delete;
                    entry.before = Some(ContentHash::of(&text));
                    entry.path = Some(path);
                }
                Change::SetProperties { .. } => {}
            }
            if let Some(from) = &cs.accepted_from {
                if matches!(entry.op, Op::Write | Op::Create) {
                    entry.op = Op::Accept;
                }
                entry.from = Some(from.id.clone());
            }
            self.record(&entry);
        }
        Ok(SubmitOutcome::Applied { versions })
    }

    pub(crate) fn rename_file(
        &self,
        from: &NotePath,
        to: &NotePath,
        update_links: bool,
    ) -> Result<Vec<(NotePath, String, String)>, WriteError> {
        let vault = self.vault();
        if !update_links {
            vault.storage().rename(from, to)?;
            vault.move_history(from, to)?;
            return Ok(Vec::new());
        }
        let notes = vault.notes().unwrap_or_default();
        let before: HashMap<NotePath, String> =
            notes.iter().filter(|p| *p != from).filter_map(|p| Some((p.clone(), vault.read(p).ok()?))).collect();
        let mut updated = Vec::new();
        let mut report = if from.folder() == to.folder() {
            vault.rename_note(from, to.stem())?
        } else {
            let moved = vault.move_note(from, to.folder())?;
            if moved.new_path == *to {
                moved
            } else {
                let mut r = vault.rename_note(&moved.new_path, to.stem())?;
                r.updated.extend(moved.updated);
                r
            }
        };
        report.updated.sort();
        report.updated.dedup();
        for p in report.updated.iter().filter(|p| *p != to) {
            if let (Some(old), Ok(new)) = (before.get(p), vault.read(p)) {
                updated.push((p.clone(), old.clone(), new));
            }
        }
        Ok(updated)
    }

    pub(crate) fn own_pending(&self, actor: &Actor) -> Vec<Proposal> {
        let mut v: Vec<Proposal> = ProposalStore::new(self.vault().clone())
            .list()
            .into_iter()
            .filter(|p| {
                p.status == ProposalStatus::Pending && p.actor.id == actor.id && p.origin().is_none_or(|(d, _)| d == self.device().id)
            })
            .collect();
        v.sort_by_key(|p| std::cmp::Reverse((p.updated, p.created)));
        v
    }

    pub fn pending_text(&self, actor: &Actor, path: &NotePath) -> Option<(String, ContentHash)> {
        self.own_pending(actor).into_iter().find_map(|p| {
            p.changes.iter().find_map(|c| {
                if c.state.is_some() || c.path.as_ref() != Some(path) {
                    return None;
                }
                let t = c.new_text.clone().or_else(|| c.text.clone())?;
                let h = ContentHash::of(&t);
                Some((t, h))
            })
        })
    }

    fn proposal_change(p: &Planned) -> ProposalChange {
        match &p.change {
            Change::Create { path, text } => ProposalChange::create(path, text),
            Change::Edit { path, new_text } => ProposalChange::edit(path, p.before.as_deref().unwrap_or_default(), new_text),
            Change::Rename { from, to, update_links } => ProposalChange::rename(from, to, *update_links),
            Change::Delete { path } => ProposalChange::delete(path),
            Change::SetProperties { path, .. } => {
                ProposalChange::edit(path, p.before.as_deref().unwrap_or_default(), p.after.as_deref().unwrap_or_default())
            }
        }
    }

    fn amend(prop: &mut Proposal, planned: &[Planned], expected: &[(NotePath, ContentHash)]) {
        for p in planned {
            let path = p.change.path().clone();
            let existing = prop.changes.iter_mut().find(|c| c.state.is_none() && c.paths().contains(&path));
            match (existing, &p.change) {
                (Some(c), Change::Edit { new_text, .. }) if c.op == crate::proposal::ChangeOp::Edit => {
                    let pending = c.new_text.clone().unwrap_or_default();
                    let merged = if let Some((set, remove)) = &p.props {
                        set_props(&pending, set, remove)
                    } else if expected.iter().any(|(ep, h)| *ep == path && *h == ContentHash::of(&pending)) {
                        new_text.clone()
                    } else {
                        let disk = p.before.as_deref().unwrap_or_default();
                        let r = quire_text::merge::merge3(disk, &pending, new_text);
                        if r.is_clean() { r.text } else { new_text.clone() }
                    };
                    c.new_text = Some(merged);
                    c.review = None;
                    c.drop_rejected();
                }
                (Some(c), Change::Create { text, .. }) if c.op == crate::proposal::ChangeOp::Create => {
                    c.text = Some(text.clone());
                }
                (Some(c), Change::Delete { .. }) => {
                    *c = Self::proposal_change(p);
                }
                _ => prop.changes.push(Self::proposal_change(p)),
            }
        }
    }

    fn carry_rejections(&self, actor: &Actor, prop: &mut Proposal) {
        use crate::proposal::{ChangeOp, ChangeState, HunkAction};
        let now = self.now_ms();
        let past: Vec<Proposal> = ProposalStore::new(self.vault().clone())
            .archived(now)
            .into_iter()
            .filter(|p| p.actor.id == actor.id && now - p.updated <= crate::ops::EXPIRE_AFTER_MS)
            .collect();
        if past.is_empty() {
            return;
        }
        for c in prop.changes.iter_mut().filter(|c| c.op == ChangeOp::Edit) {
            let Some(path) = c.path.clone() else { continue };
            for old in past.iter().flat_map(|p| &p.changes).filter(|o| o.subject() == Some(&path)) {
                for d in old.decided.iter().filter(|d| d.action == HunkAction::Rejected) {
                    if !c.decided.contains(d) {
                        c.decided.push(d.clone());
                    }
                }
            }
            if c.drop_rejected() && c.new_text == c.base_text() {
                c.set_state(ChangeState::Rejected, &self.device().id, now);
            }
        }
        if let Some(s) = prop.settled_status() {
            prop.status = s;
        }
    }

    fn propose(&self, actor: &Actor, cs: &ChangeSet, planned: &[Planned], max_pending: u32) -> Result<SubmitOutcome, WriteError> {
        let now = self.now_ms();
        let store = ProposalStore::new(self.vault().clone());
        let paths: Vec<NotePath> = planned.iter().map(|p| p.change.path().clone()).collect();
        let own = self.own_pending(actor);
        let target = own
            .into_iter()
            .find(|p| p.changes.iter().any(|c| c.state.is_none() && c.paths().iter().any(|x| paths.contains(x))))
            .map(|p| p.id);
        let untrusted = self.untrusted_source(&cs.sources);
        let mut amended_prop = None;
        for _ in 0..AMEND_ATTEMPTS {
            let Some(mut prop) = target.as_ref().and_then(|id| store.load(id)).filter(|p| p.status == ProposalStatus::Pending) else {
                break;
            };
            let seen = prop.updated;
            Self::amend(&mut prop, planned, &cs.expected);
            prop.updated = now.max(seen + 1);
            if !cs.rationale.trim().is_empty() && !prop.rationale.contains(cs.rationale.trim()) {
                if !prop.rationale.is_empty() {
                    prop.rationale.push_str("\n\n");
                }
                prop.rationale.push_str(cs.rationale.trim());
            }
            for s in &cs.sources {
                if !prop.sources.contains(s) {
                    prop.sources.push(s.clone());
                }
            }
            if untrusted.is_some() {
                prop.trust = Trust::Untrusted;
                prop.untrusted_source = prop.untrusted_source.clone().or_else(|| untrusted.clone());
            }
            if store.save_if(&prop, seen)? {
                amended_prop = Some(prop);
                break;
            }
        }
        let (proposal, amended) = if let Some(prop) = amended_prop {
            (prop, true)
        } else {
            let pending =
                self.proposals(&ProposalFilter { status: Some(ProposalStatus::Pending), actor: Some(actor.id.clone()), path: None }).len();
            if actor.kind == ActorKind::Agent && max_pending > 0 && pending >= max_pending as usize {
                return Err(WriteError::InboxFull);
            }
            let title = if cs.title.trim().is_empty() {
                match planned {
                    [one] => format!("Changes to {}", one.change.path().stem()),
                    many => format!("Changes to {} notes", many.len()),
                }
            } else {
                cs.title.trim().to_string()
            };
            let mut prop = Proposal {
                format: crate::proposal::PROPOSAL_FORMAT,
                id: ProposalId::new(now),
                created: now,
                updated: now,
                status: ProposalStatus::Pending,
                actor: actor.clone(),
                run: cs.run.clone(),
                title,
                rationale: cs.rationale.clone(),
                sources: cs.sources.clone(),
                trust: if untrusted.is_some() { Trust::Untrusted } else { Trust::Trusted },
                untrusted_source: untrusted,
                changes: planned.iter().map(Self::proposal_change).collect(),
                other: crate::actor::Other::new(),
            };
            self.carry_rejections(actor, &mut prop);
            store.save(&prop)?;
            if prop.status != ProposalStatus::Pending {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "a settled proposal left in place is never shown as waiting: its status says settled"
                )]
                let _ = store.archive(&prop.id);
            }
            (prop, false)
        };
        for p in planned {
            let mut e = LedgerEntry::new(actor.clone(), Op::Propose, now).path(p.change.path());
            e.proposal = Some(proposal.id.clone());
            e.run.clone_from(&cs.run);
            e.before = p.before.as_deref().map(ContentHash::of);
            e.after = p.after.as_deref().map(ContentHash::of);
            self.record(&e);
        }
        Ok(SubmitOutcome::Proposed { id: proposal.id, amended })
    }
}

fn set_props(text: &str, set: &[(String, quire_markdown::Value)], remove: &[String]) -> String {
    let mut text = text.to_string();
    for (k, v) in set {
        text = frontmatter::set_field(&text, k, v).apply(&text);
    }
    for k in remove {
        if let Some(e) = frontmatter::remove_field(&text, k) {
            text = e.apply(&text);
        }
    }
    text
}
