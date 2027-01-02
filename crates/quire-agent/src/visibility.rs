// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use quire_vault::{NotePath, Storage};
use unicode_normalization::{IsNormalized, is_nfc_quick};

use crate::actor::{Actor, ActorKind};
use crate::policy::{Mode, OpKind, Policy};
use crate::store::{Rules, decide_mode};
use crate::vault_path::canonical_path;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FolderChecks {
    AskStorage,
    OnlyKnown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Folder {
    Plain,
    Locked,
    Linked,
}

pub struct Visibility {
    actor: Actor,
    rules: Option<Arc<Rules>>,
    storage: Arc<dyn Storage>,
    folders: Mutex<HashMap<String, Folder>>,
    tags: Option<HashMap<NotePath, Vec<String>>>,
    fingerprint: [u8; 32],
}

impl std::fmt::Debug for Visibility {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Visibility")
            .field("actor", &self.actor.id)
            .field("fingerprint", &quire_base::enc::hex(&self.fingerprint))
            .finish_non_exhaustive()
    }
}

pub type Predicate = Arc<dyn Fn(&NotePath, &[String], bool) -> Option<bool> + Send + Sync>;

const RULES_VERSION: &str = "quire-visibility 1";

impl Visibility {
    pub(crate) fn new<'a>(
        actor: &Actor,
        rules: Option<Arc<Rules>>,
        storage: Arc<dyn Storage>,
        folders: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let mut v = Self { actor: actor.clone(), rules, storage, folders: Mutex::new(HashMap::new()), tags: None, fingerprint: [0; 32] };
        let mut found: BTreeSet<String> = BTreeSet::new();
        if v.rules.is_some() {
            for f in folders {
                let f = f.trim_matches('/');
                if !f.is_empty() {
                    v.folder(f);
                }
            }
            let map = v.folders.lock().unwrap_or_else(PoisonError::into_inner);
            #[expect(clippy::iter_over_hash_type, reason = "the result is a sorted set")]
            for (f, state) in map.iter() {
                let parent = f.rsplit_once('/').map(|(p, _)| p);
                if *state != Folder::Plain && parent.and_then(|p| map.get(p)).is_none_or(|s| *s == Folder::Plain) {
                    found.insert(format!("{state:?} {f}"));
                }
            }
        }
        v.fingerprint = v.compute_fingerprint(&found);
        v
    }

    pub fn needs_tags(&self) -> bool {
        self.rules
            .as_ref()
            .is_some_and(|r| r.policy.active().iter().any(|p| p.client(&self.actor.id).is_some_and(|c| c.allow_tags.is_some())))
    }

    #[must_use]
    pub fn with_tags(mut self, tags: HashMap<NotePath, Vec<String>>) -> Self {
        self.tags = Some(tags);
        self
    }

    pub fn allows(&self, path: &NotePath) -> bool {
        let tags = self.tags.as_ref().and_then(|t| t.get(path)).map_or(&[][..], Vec::as_slice);
        self.allows_with_tags(path, tags)
    }

    pub fn allows_with_tags(&self, path: &NotePath, tags: &[String]) -> bool {
        self.decide(path, tags, OpKind::Read) != Mode::Deny
    }

    pub fn allows_known(&self, path: &NotePath, tags: &[String]) -> Option<bool> {
        self.decide_with(path, tags, OpKind::Read, FolderChecks::OnlyKnown).map(|m| m != Mode::Deny)
    }

    fn decide(&self, path: &NotePath, tags: &[String], op: OpKind) -> Mode {
        self.decide_with(path, tags, op, FolderChecks::AskStorage).unwrap_or(Mode::Deny)
    }

    fn decide_with(&self, path: &NotePath, tags: &[String], op: OpKind, checks: FolderChecks) -> Option<Mode> {
        let Some(rules) = &self.rules else { return Some(Mode::Direct) };
        let named = path.as_str();
        let canonical;
        let p = if is_nfc_quick(named.chars()) == IsNormalized::Yes {
            if quire_base::path::Rule::NoteFile.check(named).is_err() {
                return Some(Mode::Deny);
            }
            named
        } else {
            let Ok(c) = canonical_path(path) else { return Some(Mode::Deny) };
            canonical = c;
            canonical.as_str()
        };
        let hidden = match p.rsplit_once('/') {
            None => false,
            Some((f, _)) if checks == FolderChecks::AskStorage => self.folder(f) != Folder::Plain,
            Some((f, _)) => self.known_folder(f)? != Folder::Plain,
        };
        Some(decide_mode(rules, &self.actor, p, hidden, &|| tags.to_vec(), op))
    }

    pub fn mode(&self, path: &NotePath, op: OpKind) -> Mode {
        self.decide(path, &[], op)
    }

    pub const fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    pub fn predicate(self: &Arc<Self>) -> Predicate {
        let me = Arc::clone(self);
        Arc::new(
            move |p: &NotePath, tags: &[String], may_ask_storage: bool| {
                if may_ask_storage { Some(me.allows_with_tags(p, tags)) } else { me.allows_known(p, tags) }
            },
        )
    }

    fn known_folder(&self, folder: &str) -> Option<Folder> {
        if let Some(s) = self.folders.lock().unwrap_or_else(PoisonError::into_inner).get(folder) {
            return Some(*s);
        }
        let name = folder.rsplit('/').next().unwrap_or(folder);
        match folder.rsplit_once('/').map(|(p, _)| self.known_folder(p)) {
            Some(Some(above)) if above != Folder::Plain => Some(above),
            Some(None) => None,
            _ if name.is_empty() || name.starts_with('.') => Some(Folder::Plain),
            _ => None,
        }
    }

    fn folder(&self, folder: &str) -> Folder {
        if let Some(s) = self.folders.lock().unwrap_or_else(PoisonError::into_inner).get(folder) {
            return *s;
        }
        let name = folder.rsplit('/').next().unwrap_or(folder);
        let state = match folder.rsplit_once('/').map(|(p, _)| self.folder(p)) {
            Some(above) if above != Folder::Plain => above,
            _ if name.is_empty() || name.starts_with('.') => Folder::Plain,
            _ => self.check(folder),
        };
        self.folders.lock().unwrap_or_else(PoisonError::into_inner).insert(folder.to_string(), state);
        state
    }

    fn check(&self, folder: &str) -> Folder {
        use quire_vault::lock::{KEY_FILE, UNLOCKING_FILE};
        if self.storage.is_symlink(&NotePath::new(folder)) {
            return Folder::Linked;
        }
        let exists = |name: &str| self.storage.exists(&NotePath::new(format!("{folder}/{name}")));
        if exists(KEY_FILE) || exists(UNLOCKING_FILE) { Folder::Locked } else { Folder::Plain }
    }

    fn compute_fingerprint(&self, folders: &BTreeSet<String>) -> [u8; 32] {
        let mut text = format!("{RULES_VERSION}\n");
        let push = |text: &mut String, line: std::fmt::Arguments<'_>| {
            text.write_fmt(line).expect("a String takes any text");
            text.push('\n');
        };
        match &self.rules {
            None => push(&mut text, format_args!("person: everything")),
            Some(rules) => {
                let a = &self.actor;
                push(&mut text, format_args!("kind {:?} unverified {}", a.kind, a.unverified));
                push(&mut text, format_args!("grant denies {}", rules.cap == Some(Mode::Deny)));
                if a.kind == ActorKind::Agent {
                    for pol in rules.policy.active() {
                        policy_lines(&mut text, pol, a);
                    }
                }
                for f in folders {
                    push(&mut text, format_args!("folder {f}"));
                }
            }
        }
        let hex = quire_base::enc::sha256_hex(text.as_bytes());
        let mut out = [0; 32];
        if let Some(bytes) = quire_base::enc::unhex(&hex) {
            for (o, b) in out.iter_mut().zip(bytes) {
                *o = b;
            }
        }
        out
    }
}

const fn read_answer(m: Mode) -> &'static str {
    if matches!(m, Mode::Deny) { "deny" } else { "read" }
}

fn policy_lines(text: &mut String, pol: &Policy, actor: &Actor) {
    let mut line = |args: std::fmt::Arguments<'_>| {
        text.write_fmt(args).expect("a String takes any text");
        text.push('\n');
    };
    line(format_args!("policy default {} ai_off {}", read_answer(pol.default), pol.ai_off()));
    for z in &pol.zones {
        line(format_args!("zone {:?} {}", z.path, read_answer(z.mode)));
    }
    let key = actor.policy_key();
    if let Some(c) = pol.clients.get(key) {
        line(format_args!("entry {key:?} default {:?}", c.default.map(read_answer)));
        for (p, m) in &c.zones {
            line(format_args!("entry zone {p:?} {}", read_answer(*m)));
        }
    }
    if let Some(c) = pol.client(&actor.id) {
        line(format_args!("client revoked {} folders {:?} tags {:?}", c.revoked, c.allow_folders, c.allow_tags));
    }
}
