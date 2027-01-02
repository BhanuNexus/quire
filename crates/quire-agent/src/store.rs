// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use quire_markdown::frontmatter;
use quire_vault::{ContentHash, NotePath, Vault};

use crate::actor::{Actor, ActorKind, Clock, DAY_MS, DeviceInfo, Op, Provenance, Trust};
use crate::approval::{APPROVED_INSTRUCTIONS_FILE, APPROVED_POLICY_FILE, DeviceState, StateDir};
use crate::change::{ChangeSet, WriteError};
use crate::contract::{Contract, parse_all};
use crate::ids::ProposalId;
use crate::inbox::InboxStore;
use crate::ledger::{Ledger, LedgerEntry, LedgerQuery};
use crate::origin_store::{Given, OriginCache};
use crate::policy::{Mode, OpKind, POLICY_PATH, Policy, Route, Widening, ZoneRole, hard_rule, rank, stricter_limits, strictest, widenings};
use crate::proposal::{Proposal, ProposalFilter, ProposalStore, ProposalSummary};
use crate::sessions::Session;
use crate::vault_path::{Resolved, resolve_in};

const LAST_WRITER_WITHIN_MS: i64 = 90 * DAY_MS;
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
    only_session: OnceLock<Session>,
    origins: Mutex<OriginCache>,
    decider: RwLock<Option<Actor>>,
}

#[derive(Clone)]
pub struct AgentStore {
    inner: Arc<Inner>,
}

fn still_holds(now: Option<&[u8]>, before: Option<&str>) -> bool {
    match (now, before) {
        (None, None) => true,
        (Some(b), Some(t)) => String::from_utf8_lossy(b.strip_prefix(UTF8_BYTE_ORDER_MARK).unwrap_or(b)) == t,
        _ => false,
    }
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
                only_session: OnceLock::new(),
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

    pub(crate) fn rate_lock(&self) -> &Mutex<()> {
        &self.inner.rate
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

    pub fn works_for_one_session(&self, session: &Session) {
        self.inner.only_session.get_or_init(|| session.clone());
    }

    pub(crate) fn only_session(&self) -> Option<&Session> {
        self.inner.only_session.get()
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

fn marked_untrusted(text: &str) -> bool {
    let says = |s: &str| s.trim().eq_ignore_ascii_case("untrusted");
    frontmatter::fields_in_order(text).iter().filter(|(k, _)| k.trim().eq_ignore_ascii_case("trust")).any(|(_, v)| match v {
        quire_markdown::Value::Str(s) => says(s),
        quire_markdown::Value::List(items) => items.iter().any(|i| says(i)),
        quire_markdown::Value::Map(_) => false,
    })
}

pub(crate) use quire_base::enc::percent_decode_lossy as percent_decode;
