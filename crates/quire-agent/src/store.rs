// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use quire_markdown::frontmatter;
use quire_vault::{ContentHash, NotePath, Vault};
use unicode_normalization::UnicodeNormalization;

use crate::actor::{Actor, ActorKind, Clock, DAY_MS, DeviceInfo, MINUTE_MS, Op, Provenance, Trust};
use crate::approval::{APPROVED_INSTRUCTIONS_FILE, APPROVED_POLICY_FILE, DeviceState, StateDir};
use crate::change::{Change, ChangeSet, SubmitOutcome, Violation, WriteError};
use crate::contract::{Contract, parse_all};
use crate::ids::{BatchId, ProposalId};
use crate::inbox::InboxStore;
use crate::ledger::{Ledger, LedgerEntry, LedgerQuery};
use crate::origin::Basis;
use crate::origin_store::{Given, OriginCache, Recorded};
use crate::policy::{Mode, OpKind, POLICY_PATH, Policy, Route, Widening, ZoneRole, hard_rule, rank, stricter_limits, strictest, widenings};
use crate::proposal::{Proposal, ProposalChange, ProposalFilter, ProposalStatus, ProposalStore, ProposalSummary};

const LAST_WRITER_WITHIN_MS: i64 = 90 * DAY_MS;
const AMEND_ATTEMPTS: usize = 8;
const UTF8_BYTE_ORDER_MARK: &[u8] = &[0xEF, 0xBB, 0xBF];

enum StateStore {
    Dir(StateDir),
    Memory(RwLock<(DeviceState, HashMap<String, String>)>),
}

impl StateStore {
    fn load(&self) -> DeviceState {
        match self {
            Self::Dir(d) => d.load(),
            Self::Memory(m) => m.read().unwrap_or_else(std::sync::PoisonError::into_inner).0.clone(),
        }
    }

    fn update(&self, f: impl FnOnce(&mut DeviceState)) -> Result<(), String> {
        match self {
            Self::Dir(d) => d.update(f).map(|_| ()),
            Self::Memory(m) => {
                f(&mut m.write().unwrap_or_else(std::sync::PoisonError::into_inner).0);
                Ok(())
            }
        }
    }

    fn read_copy(&self, name: &str) -> Option<String> {
        match self {
            Self::Dir(d) => d.read_copy(name),
            Self::Memory(m) => m.read().unwrap_or_else(std::sync::PoisonError::into_inner).1.get(name).cloned(),
        }
    }

    fn write_copy(&self, name: &str, text: &str) -> Result<(), String> {
        match self {
            Self::Dir(d) => d.write_copy(name, text),
            Self::Memory(m) => {
                m.write().unwrap_or_else(std::sync::PoisonError::into_inner).1.insert(name.into(), text.into());
                Ok(())
            }
        }
    }

    fn stamp(&self) -> Option<std::time::SystemTime> {
        match self {
            Self::Dir(d) => d.stamp(),
            Self::Memory(_) => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PolicyState {
    pub file_text: Option<String>,
    pub file: Option<Result<Policy, String>>,
    pub approved: bool,
    pub baseline: Policy,
    pub baseline_text: String,
    pub widenings: Vec<Widening>,
    pub contract_errors: Vec<String>,
}

impl PolicyState {
    pub fn file_hash(&self) -> Option<ContentHash> {
        self.file_text.as_deref().map(ContentHash::of)
    }

    pub fn file_policy(&self) -> Option<&Policy> {
        self.file.as_ref().and_then(|r| r.as_ref().ok())
    }

    pub fn active(&self) -> Vec<&Policy> {
        match (self.file_policy(), self.approved) {
            (Some(f), true) => vec![f],
            (Some(f), false) => vec![f, &self.baseline],
            (None, _) => vec![&self.baseline],
        }
    }

    pub fn needs_review(&self) -> bool {
        !self.approved && !self.widenings.is_empty()
    }

    pub fn in_force(&self) -> Policy {
        let active = self.active();
        let mut p = active[0].clone();
        for other in &active[1..] {
            p.limits = stricter_limits(&p.limits, &other.limits);
            for c in &other.contracts {
                if !p.contracts.contains(c) {
                    p.contracts.push(c.clone());
                }
            }
        }
        p
    }
}

type TagCache = HashMap<NotePath, (Option<std::time::SystemTime>, Vec<String>)>;

type CachedPolicy = Option<((Option<ContentHash>, Option<std::time::SystemTime>, u64), Arc<PolicyState>)>;

struct Inner {
    vault: Vault,
    device: DeviceInfo,
    clock: Arc<dyn Clock>,
    policy: RwLock<CachedPolicy>,
    approvals_gen: std::sync::atomic::AtomicU64,
    caps: RwLock<HashMap<String, Mode>>,
    state: RwLock<Arc<StateStore>>,
    rate: Mutex<()>,
    tags: Mutex<TagCache>,
    rules: Mutex<HashMap<String, Arc<Rules>>>,
    given: Mutex<HashMap<String, Vec<Given>>>,
    origins: Mutex<OriginCache>,
    decider: RwLock<Option<Actor>>,
}

#[derive(Clone)]
pub struct AgentStore {
    inner: Arc<Inner>,
}

pub(crate) type PropertyOps = (Vec<(String, quire_markdown::Value)>, Vec<String>);

pub(crate) struct Planned {
    pub change: Change,
    pub route: Route,
    pub before: Option<String>,
    pub after: Option<String>,
    pub props: Option<PropertyOps>,
}

fn still_holds(now: Option<&[u8]>, before: Option<&str>) -> bool {
    match (now, before) {
        (None, None) => true,
        (Some(b), Some(t)) => String::from_utf8_lossy(b.strip_prefix(UTF8_BYTE_ORDER_MARK).unwrap_or(b)) == t,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub path: NotePath,
    pub real: NotePath,
}

pub fn canonical_path(p: &NotePath) -> Result<NotePath, WriteError> {
    let s: String = p.as_str().nfc().collect();
    match quire_base::path::Rule::NoteFile.check(&s) {
        Ok(()) => Ok(NotePath::new(s)),
        Err(why) => Err(WriteError::InvalidPath { reason: format!("{s}: {why}") }),
    }
}

pub fn resolve_in(vault: &Vault, path: &NotePath) -> Result<Resolved, WriteError> {
    match vault.storage().absolute(&NotePath::new("")) {
        Some(root) => resolve_at(&root, path),
        None => canonical_path(path).map(|path| Resolved { real: path.clone(), path }),
    }
}

pub fn resolve_at(root: &std::path::Path, path: &NotePath) -> Result<Resolved, WriteError> {
    let path = canonical_path(path)?;
    let abs = root.join(path.as_str());
    let outside = |why: &str| WriteError::InvalidPath { reason: format!("{path}: {why}") };
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut probe = abs.as_path();
    let mut not_there_yet: Vec<String> = Vec::new();
    let deepest_existing = loop {
        match probe.canonicalize() {
            Ok(c) => break c,
            Err(_) if probe.symlink_metadata().is_ok() => return Err(outside("is a link that leads nowhere")),
            Err(_) => {
                let name = probe.file_name().and_then(|n| n.to_str()).ok_or_else(|| outside("leads outside the vault"))?;
                not_there_yet.push(name.to_string());
                probe = probe.parent().ok_or_else(|| outside("leads outside the vault"))?;
            }
        }
    };
    #[expect(clippy::map_err_ignore, reason = "not under the root is the only way it fails")]
    let rel = deepest_existing.strip_prefix(&root).map_err(|_| outside("leads outside the vault"))?;
    let mut segs: Vec<String> = Vec::new();
    for c in rel.components() {
        segs.push(c.as_os_str().to_str().ok_or_else(|| outside("leads to a file name Quire can't read"))?.to_string());
    }
    segs.extend(not_there_yet.into_iter().rev());
    #[expect(
        clippy::map_err_ignore,
        reason = "the error names the path given: that one passed the check, so only a link can lead into a hidden folder"
    )]
    let real = canonical_path(&NotePath::new(segs.join("/"))).map_err(|_| outside("leads into a hidden folder"))?;
    Ok(Resolved { path, real })
}

pub fn vault_file(vault: &Vault, path: &NotePath) -> Result<Resolved, WriteError> {
    not_hidden(resolve_in(vault, path)?)
}

pub fn vault_file_at(root: &std::path::Path, path: &NotePath) -> Result<Resolved, WriteError> {
    not_hidden(resolve_at(root, path)?)
}

fn not_hidden(r: Resolved) -> Result<Resolved, WriteError> {
    let hidden = |p: &NotePath| p.as_str().split('/').any(|s| s.starts_with('.') || s == "node_modules");
    if hidden(&r.path) || hidden(&r.real) {
        return Err(WriteError::InvalidPath { reason: format!("{}: is inside a hidden folder", r.path) });
    }
    Ok(r)
}

pub(crate) struct Rules {
    pub(crate) policy: Arc<PolicyState>,
    pub(crate) templates: String,
    pub(crate) cap: Option<Mode>,
}

pub(crate) fn decide(
    rules: &Rules,
    actor: &Actor,
    p: &str,
    locked: bool,
    tags: &dyn Fn() -> Vec<String>,
    out: &mut dyn FnMut(Mode, &dyn Fn() -> String),
) {
    if locked || quire_vault::lock::is_encrypted_name(p) || quire_vault::lock::is_key_file(p) {
        out(Mode::Deny, &|| "locked folder".into());
    }
    if actor.kind == ActorKind::Agent {
        for pol in rules.policy.active() {
            pol.modes_for_each(Some(actor.policy_key()), actor.unverified, p, out);
            if pol.ai_off() {
                out(Mode::Deny, &|| "AI is off for this vault".into());
            }
            if let Some(c) = pol.client(&actor.id) {
                if c.revoked {
                    out(Mode::Deny, &|| format!("access revoked ({})", actor.policy_key()));
                }
                if c.limited() && !c.allows(p, &tags()) {
                    out(Mode::Deny, &|| format!("outside the tags and folders {} may see", actor.policy_key()));
                }
            }
        }
    } else {
        out(Mode::Direct, &String::new);
    }
    if let Some(rule) = hard_rule(p, &rules.templates) {
        out(rule.cap(), &|| p.to_string());
    }
    if let Some(cap) = rules.cap {
        out(cap, &|| "grant".into());
    }
}

pub(crate) fn decide_all(rules: &Rules, actor: &Actor, p: &str, locked: bool, tags: &dyn Fn() -> Vec<String>) -> Vec<(Mode, String)> {
    let mut all = Vec::new();
    decide(rules, actor, p, locked, tags, &mut |m, why| all.push((m, why())));
    all
}

pub(crate) fn decide_mode(rules: &Rules, actor: &Actor, p: &str, locked: bool, tags: &dyn Fn() -> Vec<String>, op: OpKind) -> Mode {
    let mut best: Option<Mode> = None;
    decide(rules, actor, p, locked, tags, &mut |m, _| {
        if best.is_none_or(|b| (m.route(op), rank(m)) < (b.route(op), rank(b))) {
            best = Some(m);
        }
    });
    best.unwrap_or(Mode::Deny)
}

impl AgentStore {
    pub fn open(vault: &Vault, device: DeviceInfo, clock: Arc<dyn Clock>) -> Self {
        let dir = if cfg!(test) {
            None
        } else {
            vault.storage().absolute(&NotePath::new("")).and_then(|root| crate::approval::default_state_dir(&root))
        };
        let state = dir.map_or_else(|| StateStore::Memory(RwLock::default()), |d| StateStore::Dir(StateDir::new(d)));
        Self {
            inner: Arc::new(Inner {
                vault: vault.without_keys(),
                device,
                clock,
                policy: RwLock::new(None),
                approvals_gen: std::sync::atomic::AtomicU64::new(0),
                caps: RwLock::new(HashMap::new()),
                state: RwLock::new(Arc::new(state)),
                rate: Mutex::new(()),
                tags: Mutex::new(HashMap::new()),
                rules: Mutex::new(HashMap::new()),
                given: Mutex::new(HashMap::new()),
                origins: Mutex::new(OriginCache::default()),
                decider: RwLock::new(None),
            }),
        }
    }

    pub fn vault(&self) -> &Vault {
        &self.inner.vault
    }

    pub fn device(&self) -> &DeviceInfo {
        &self.inner.device
    }

    pub fn now_ms(&self) -> i64 {
        self.inner.clock.now_ms()
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.inner.clock)
    }

    pub fn set_state_dir(&self, dir: Option<PathBuf>) {
        let st = dir.map_or_else(|| StateStore::Memory(RwLock::default()), |d| StateStore::Dir(StateDir::new(d)));
        *self.inner.state.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(st);
        self.approvals_changed();
    }

    fn state(&self) -> Arc<StateStore> {
        Arc::clone(&self.inner.state.read().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn approvals_changed(&self) {
        self.inner.approvals_gen.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        *self.inner.policy.write().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    pub fn device_state(&self) -> DeviceState {
        self.state().load()
    }

    pub fn update_device_state(&self, f: impl FnOnce(&mut DeviceState)) -> Result<(), String> {
        self.state().update(f)?;
        self.approvals_changed();
        Ok(())
    }

    pub fn set_cap(&self, actor_id: &str, cap: Mode) {
        self.inner.caps.write().unwrap_or_else(std::sync::PoisonError::into_inner).insert(actor_id.to_string(), cap);
    }

    pub fn file_policy(&self) -> Option<Policy> {
        self.policy_state().file_policy().cloned()
    }

    pub fn policy(&self) -> Policy {
        self.policy_state().in_force()
    }

    pub fn policy_state(&self) -> Arc<PolicyState> {
        let text = self.inner.vault.storage().read(&NotePath::new(POLICY_PATH)).ok();
        let state = self.state();
        let key =
            (text.as_deref().map(ContentHash::of), state.stamp(), self.inner.approvals_gen.load(std::sync::atomic::Ordering::Acquire));
        if let Some((k, p)) = self.inner.policy.read().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref()
            && *k == key
        {
            return Arc::clone(p);
        }
        let dev = state.load();
        let approved_copy = state
            .read_copy(APPROVED_POLICY_FILE)
            .filter(|t| dev.approved_policy.as_ref() == Some(&ContentHash::of(t)))
            .and_then(|t| Policy::parse(&t).ok().map(|p| (p, t)));
        let (baseline, baseline_text) = approved_copy.unwrap_or_else(|| (Policy::default(), crate::policy_edit::STARTER.to_string()));
        let (file, approved) = match &text {
            Some(t) => (Some(Policy::parse(t)), dev.approved_policy.as_ref() == Some(&ContentHash::of(t))),
            None => (dev.approved_policy.is_some().then(|| Ok(Policy::default())), dev.approved_policy.is_none()),
        };
        let wid = match file.as_ref().and_then(|f| f.as_ref().ok()) {
            Some(f) if !approved => widenings(&baseline, f),
            _ => Vec::new(),
        };
        let contract_errors = file.as_ref().and_then(|f| f.as_ref().ok()).map_or_default(|f| parse_all(&f.contracts).1);
        let st = Arc::new(PolicyState { file_text: text, file, approved, baseline, baseline_text, widenings: wid, contract_errors });
        *self.inner.policy.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((key, Arc::clone(&st)));
        st
    }

    pub fn approve_policy(&self, shown: Option<&ContentHash>) -> Result<(), String> {
        let text = self.inner.vault.storage().read(&NotePath::new(POLICY_PATH)).ok();
        if text.as_deref().map(ContentHash::of).as_ref() != shown {
            return Err("The agent policy changed since it was shown. Look at it again before approving it.".into());
        }
        let state = self.state();
        if let Some(t) = &text {
            if Policy::parse(t).is_err() {
                return Err("The policy file can't be read; fix it before approving it".into());
            }
            state.write_copy(APPROVED_POLICY_FILE, t)?;
        }
        state.update(|s| s.approved_policy = text.as_deref().map(ContentHash::of))?;
        self.approvals_changed();
        Ok(())
    }

    pub fn write_policy(&self, text: &str) -> Result<(), String> {
        let p = Policy::parse(text).map_err(|e| format!("That policy can't be read: {e}"))?;
        if self.policy_state().file_policy().is_some_and(Policy::is_newer) || p.is_newer() {
            return Err("This vault's agent policy was made by a newer Quire; update Quire to change it".into());
        }
        self.inner.vault.storage().write_atomic(&NotePath::new(POLICY_PATH), text).map_err(|e| format!("Couldn't save the policy: {e}"))?;
        self.approve_policy(Some(&ContentHash::of(text)))
    }

    pub fn effective_mode(&self, actor: &Actor, path: &NotePath, op: OpKind) -> Mode {
        self.effective(actor, path, op).0
    }

    pub fn effective(&self, actor: &Actor, path: &NotePath, op: OpKind) -> (Mode, String) {
        if actor.is_human() {
            return (Mode::Direct, String::new());
        }
        let Ok(r) = self.resolve(path) else { return (Mode::Deny, path.to_string()) };
        self.effective_resolved(actor, &r, op)
    }

    fn effective_resolved(&self, actor: &Actor, r: &Resolved, op: OpKind) -> (Mode, String) {
        let mut candidates = self.candidates(actor, &r.path);
        if r.real != r.path {
            candidates.extend(self.candidates(actor, &r.real));
        }
        strictest(candidates, op)
    }

    fn candidates(&self, actor: &Actor, path: &NotePath) -> Vec<(Mode, String)> {
        let p = path.as_str();
        let locked = quire_vault::lock::folder_of(self.inner.vault.storage().as_ref(), p).is_some();
        decide_all(&self.rules(actor), actor, p, locked, &|| self.tags_of(path))
    }

    pub fn visibility<'a>(&self, actor: &Actor, folders: impl IntoIterator<Item = &'a str>) -> crate::Visibility {
        let rules = (!actor.is_human()).then(|| self.rules(actor));
        crate::Visibility::new(actor, rules, Arc::clone(self.inner.vault.storage()), folders)
    }

    pub(crate) fn rules(&self, actor: &Actor) -> Arc<Rules> {
        let policy = self.policy_state();
        let cap = self.inner.caps.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(&actor.id).copied();
        let mut cache = self.inner.rules.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(r) = cache.get(&actor.id)
            && Arc::ptr_eq(&r.policy, &policy)
            && r.cap == cap
        {
            return Arc::clone(r);
        }
        let r = Arc::new(Rules { policy, templates: self.inner.vault.config.templates_folder.clone(), cap });
        if cache.len() > 64 {
            cache.clear();
        }
        cache.insert(actor.id.clone(), Arc::clone(&r));
        r
    }

    pub fn resolve(&self, path: &NotePath) -> Result<Resolved, WriteError> {
        resolve_in(&self.inner.vault, path)
    }

    pub fn guard(&self, actor: &Actor, path: &NotePath, op: OpKind) -> Result<NotePath, WriteError> {
        let r = self.resolve(path)?;
        let (mode, zone) = if actor.is_human() { (Mode::Direct, String::new()) } else { self.effective_resolved(actor, &r, op) };
        if mode.route(op) == Route::Deny {
            return Err(WriteError::PermissionDenied { path: r.path, zone, mode });
        }
        Ok(r.path)
    }

    pub fn contracts(&self) -> Vec<Contract> {
        parse_all(&self.policy().contracts).0
    }

    pub fn trust_of(&self, path: &NotePath, text: Option<&str>) -> Trust {
        let st = self.policy_state();
        let paths = self.resolve(path).map_or_else(|_| vec![path.clone()], |r| vec![r.path, r.real]);
        let raw =
            paths.iter().any(|p| st.active().iter().chain([&&Policy::default()]).any(|pol| pol.role_of(p.as_str()) == Some(ZoneRole::Raw)));
        if raw {
            return Trust::Untrusted;
        }
        let storage = self.inner.vault.storage();
        if paths
            .iter()
            .any(|p| p.file_name().eq_ignore_ascii_case("skill.md") && storage.exists(&NotePath::join(p.folder(), "SKILL.source.json")))
        {
            return Trust::Untrusted;
        }
        let owned = if text.is_none() { self.inner.vault.storage().read(path).ok() } else { None };
        let text = text.or(owned.as_deref()).unwrap_or_default();
        let untrusted = |p: &NotePath| match self.logged_trust(p, text) {
            Some(trust) => !trust.is_trusted(),
            None => self.created_by_import(p) || self.based_on_untrusted(p),
        };
        if marked_untrusted(text) || paths.iter().any(untrusted) { Trust::Untrusted } else { Trust::Trusted }
    }

    pub(crate) fn given_lock(&self) -> &Mutex<HashMap<String, Vec<Given>>> {
        &self.inner.given
    }

    pub(crate) fn origins_lock(&self) -> &Mutex<OriginCache> {
        &self.inner.origins
    }

    fn created_by_import(&self, path: &NotePath) -> bool {
        if self.with_origins(|index| index.was_imported(path)) {
            return true;
        }
        let vault = &self.inner.vault;
        let oldest = vault.history(path).iter().rev().find_map(|s| vault.read_provenance(s));
        let kind = oldest.as_ref().and_then(|p| p.get("actor")?.get("kind")?.as_str());
        kind == Some("import")
    }

    fn based_on_untrusted(&self, path: &NotePath) -> bool {
        let vault = &self.inner.vault;
        let history = vault.history(path);
        let mut older = history.iter();
        while let Some(snap) = older.next() {
            let Some(p) = vault.read_provenance(snap) else { continue };
            let is = |v: Option<&serde_json::Value>, want: &str| v.and_then(serde_json::Value::as_str) == Some(want);
            let of_actor = |key: &str| p.get("actor").and_then(|a| a.get(key));
            if is(p.get("trust"), "untrusted") {
                return true;
            }
            if is(p.get("op"), "revert") {
                let same =
                    |o: &quire_vault::Snapshot| vault.read_snapshot(o).is_ok_and(|t| is(p.get("hash"), ContentHash::of(&t).as_str()));
                if let Some(n) = older.as_slice().iter().position(same) {
                    older = older.as_slice().get(n..).unwrap_or_default().iter();
                }
            } else if !(is(of_actor("via"), "sync") || is(of_actor("kind"), "human") && is(p.get("op"), "write")) {
                return false;
            }
        }
        false
    }

    pub fn decided_from_command_line(&self) {
        *self.inner.decider.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Actor::command_line(&self.device().id));
    }

    pub(crate) fn decider(&self) -> Actor {
        let set = self.inner.decider.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        set.unwrap_or_else(|| Actor::human(&self.device().id))
    }

    pub(crate) fn write_over(&self, path: &NotePath, before: Option<&str>, text: &str) -> Result<(), WriteError> {
        let storage = self.inner.vault.storage();
        if storage.write_bytes_if(path, &|now| still_holds(now, before), text.as_bytes())? {
            Ok(())
        } else {
            Err(self.changed(path, before))
        }
    }

    pub(crate) fn trash_over(&self, path: &NotePath, before: &str) -> Result<(), WriteError> {
        let storage = self.inner.vault.storage();
        if storage.trash_if(path, &|now| still_holds(now, Some(before)))? { Ok(()) } else { Err(self.changed(path, Some(before))) }
    }

    fn changed(&self, path: &NotePath, before: Option<&str>) -> WriteError {
        let path = path.clone();
        let Some(before) = before else { return WriteError::AlreadyExists { path } };
        match self.inner.vault.storage().read(&path) {
            Ok(now) => WriteError::VersionConflict {
                path,
                expected: ContentHash::of(before),
                current: ContentHash::of(&now),
                diff_since: String::new(),
                merged_preview: None,
            },
            Err(e) => e.into(),
        }
    }

    pub fn last_actor(&self, path: &NotePath) -> Option<(Actor, i64)> {
        let since = self.now_ms() - LAST_WRITER_WITHIN_MS;
        self.with_origins(|index| index.last_writer(path).filter(|(_, at)| *at >= since).cloned())
    }

    fn check_new_path(&self, path: &NotePath) -> Result<(), WriteError> {
        let storage = self.inner.vault.storage();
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
        let storage = self.inner.vault.storage();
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

    pub(crate) fn plan_one(&self, actor: &Actor, change: Change, limit: u64) -> Result<Planned, WriteError> {
        let vault = &self.inner.vault;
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
        let vault = &self.inner.vault;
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
        let notes = self.inner.vault.notes().unwrap_or_default();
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
        let storage = self.inner.vault.storage();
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
        let storage = self.inner.vault.storage();
        let _guard = self.inner.rate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let vault = &self.inner.vault;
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
            if let Ok(text) = self.inner.vault.storage().read(&path) {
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

    pub fn add_attachment(&self, actor: &Actor, file_name: &str, bytes: &[u8], source: Option<&str>) -> Result<NotePath, WriteError> {
        let policy = self.policy();
        if actor.kind == ActorKind::Agent && bytes.len() as u64 > policy.limits.max_write_bytes {
            return Err(WriteError::TooLarge { limit: policy.limits.max_write_bytes });
        }
        self.rate_check(actor, policy.limits.writes_per_minute, false)?;
        let vault = &self.inner.vault;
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

    pub(crate) fn ledger(&self) -> Ledger {
        Ledger::new(self.inner.vault.clone(), &self.inner.device.id)
    }

    pub(crate) fn provenance(&self, actor: &Actor, cs: &ChangeSet, op: Op, text: &str, trust: Trust) -> serde_json::Value {
        let op = if cs.accepted_from.is_some() && matches!(op, Op::Write | Op::Create) { Op::Accept } else { op };
        let mut p = Provenance::new(actor.clone(), op, text, self.now_ms());
        p.accepted_from.clone_from(&cs.accepted_from);
        p.run.clone_from(&cs.run);
        p.sources.clone_from(&cs.sources);
        p.trust = trust;
        p.to_json()
    }

    pub(crate) fn newest_snapshot(&self, path: &NotePath) -> Option<i64> {
        self.inner.vault.history(path).first().map(|s| s.at_ms)
    }

    fn apply(&self, actor: &Actor, cs: &ChangeSet, planned: Vec<Planned>) -> Result<SubmitOutcome, WriteError> {
        let vault = &self.inner.vault;
        let now = self.now_ms();
        let batch = (planned.len() > 1).then(|| BatchId::new(now).to_string());
        let mut versions = Vec::new();
        let writer = cs.accepted_from.as_ref().unwrap_or(actor);
        let basis = self.basis(&cs.sources);
        for p in planned {
            let mut entry = LedgerEntry::new(actor.clone(), Op::Write, now);
            entry.run.clone_from(&cs.run);
            entry.batch.clone_from(&batch);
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
        let vault = &self.inner.vault;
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
        let mut v: Vec<Proposal> = ProposalStore::new(self.inner.vault.clone())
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
        let past: Vec<Proposal> = ProposalStore::new(self.inner.vault.clone())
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
                c.set_state(ChangeState::Rejected, &self.inner.device.id, now);
            }
        }
        if let Some(s) = prop.settled_status() {
            prop.status = s;
        }
    }

    fn propose(&self, actor: &Actor, cs: &ChangeSet, planned: &[Planned], max_pending: u32) -> Result<SubmitOutcome, WriteError> {
        let now = self.now_ms();
        let store = ProposalStore::new(self.inner.vault.clone());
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

    pub fn proposals(&self, filter: &ProposalFilter) -> Vec<ProposalSummary> {
        ProposalStore::new(self.inner.vault.clone()).list().iter().map(Proposal::summary).filter(|s| filter.matches(s)).collect()
    }

    pub fn proposal(&self, id: &ProposalId) -> Option<Proposal> {
        ProposalStore::new(self.inner.vault.clone()).load(id)
    }

    pub fn record(&self, entry: &LedgerEntry) {
        if let Err(e) = self.append_to_log(entry) {
            self.inner.vault.tell_once(&NotePath::new(crate::ledger::LEDGER_DIR), || {
                format!(
                    "Quire couldn't record an agent's change in its activity log ({e}). The change was made, but the log \
                     and undoing that agent's work may miss it; check that the vault's .quire folder can be written."
                )
            });
        }
    }

    pub(crate) fn keep_version(&self, path: &NotePath, text: &str, at: i64, prov: Option<&serde_json::Value>) {
        if let Err(e) = self.inner.vault.snapshot_with(path, text, at, true, prov) {
            self.inner.vault.tell_once(path, || {
                format!(
                    "Quire couldn't keep a version of “{}” in its history ({e}). The change itself was made; check that \
                     the vault's .quire/history folder can be written.",
                    path.stem()
                )
            });
        }
    }

    pub fn log(&self, q: &LedgerQuery) -> Vec<LedgerEntry> {
        let mut v = self.ledger().read(q);
        let others = self.shared_log(q);
        if !others.is_empty() {
            v.extend(others);
            v.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.actor.device.cmp(&b.actor.device)));
        }
        v
    }

    pub fn log_here(&self, q: &LedgerQuery) -> Vec<LedgerEntry> {
        self.ledger().read(q)
    }

    fn tags_of(&self, path: &NotePath) -> Vec<String> {
        if !path.is_markdown() {
            return Vec::new();
        }
        let storage = self.inner.vault.storage();
        let stamp = storage.modified(path).ok();
        let mut cache = self.inner.tags.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((t, tags)) = cache.get(path)
            && *t == stamp
            && stamp.is_some()
        {
            return tags.clone();
        }
        let tags = storage.read(path).map_or_default(|text| quire_markdown::extract::extract(&text).tags);
        if cache.len() > 50_000 {
            cache.clear();
        }
        cache.insert(path.clone(), (stamp, tags.clone()));
        tags
    }

    pub fn logs_reads_of(&self, actor: &Actor) -> bool {
        actor.kind == ActorKind::Agent
            && (self.device_state().read_log
                || self.policy_state().active().iter().any(|p| p.client(&actor.id).is_some_and(|c| c.log_reads)))
    }

    pub fn forget_suggestions_under(&self, folder: &str) -> usize {
        let prefix = format!("{}/", folder.trim_matches('/').to_lowercase());
        let touches = |p: &Proposal| p.changes.iter().any(|c| c.paths().iter().any(|x| x.as_str().to_lowercase().starts_with(&prefix)));
        let store = ProposalStore::new(self.inner.vault.clone());
        let mut n = 0;
        for p in store.list().iter().filter(|p| touches(p)) {
            if store.archive(&p.id).is_ok() && store.remove_archived(p).is_ok() {
                n += 1;
            }
        }
        for p in store.archived(self.now_ms()).iter().filter(|p| touches(p)) {
            if store.remove_archived(p).is_ok() {
                n += 1;
            }
        }
        n
    }

    pub fn refused(&self, client: &str) -> Option<String> {
        let st = self.policy_state();
        if st.active().iter().any(|p| p.ai_off()) {
            return Some("AI is off for this vault in Quire (Settings → Agents). No agent can use it until it is turned back on.".into());
        }
        if st.active().iter().any(|p| p.revoked(client)) {
            let key = client.strip_suffix('?').unwrap_or(client);
            return Some(format!(
                "Access for {key} was revoked in Quire (Settings → Agents → Connections). Restore it there to connect again."
            ));
        }
        None
    }

    pub fn inbox(&self) -> InboxStore {
        InboxStore::new(self.inner.vault.clone(), Arc::clone(&self.inner.clock))
    }

    pub fn approve_instructions(&self, shown: &ContentHash) -> Result<(), String> {
        let Some(i) = crate::instructions::find(&self.inner.vault) else { return Ok(()) };
        let text = self.inner.vault.read(&i).map_err(|e| e.to_string())?;
        if ContentHash::of(&text) != *shown {
            return Err(format!("{i} changed since it was shown. Look at it again before approving it."));
        }
        let state = self.state();
        state.write_copy(APPROVED_INSTRUCTIONS_FILE, &text)?;
        state.update(|s| s.approved_instructions = Some(ContentHash::of(&text)))?;
        self.approvals_changed();
        Ok(())
    }

    pub(crate) fn approved_instructions_text(&self) -> Option<String> {
        let st = self.state();
        let h = st.load().approved_instructions?;
        st.read_copy(APPROVED_INSTRUCTIONS_FILE).filter(|t| ContentHash::of(t) == h)
    }

    pub fn refresh(&self) {
        *self.inner.policy.write().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.look_at_the_log_again();
    }
}

pub(crate) fn set_props(text: &str, set: &[(String, quire_markdown::Value)], remove: &[String]) -> String {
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

fn marked_untrusted(text: &str) -> bool {
    let says = |s: &str| s.trim().eq_ignore_ascii_case("untrusted");
    frontmatter::fields_in_order(text).iter().filter(|(k, _)| k.trim().eq_ignore_ascii_case("trust")).any(|(_, v)| match v {
        quire_markdown::Value::Str(s) => says(s),
        quire_markdown::Value::List(items) => items.iter().any(|i| says(i)),
        quire_markdown::Value::Map(_) => false,
    })
}

pub(crate) use quire_base::enc::percent_decode_lossy as percent_decode;
