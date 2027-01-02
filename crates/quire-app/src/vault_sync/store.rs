use std::cell::RefCell;

use quire_sync::{Print, Stamp};
use quire_vault::FileStat;
use quire_vault::changes::{FileHash, Manifest};

use super::{HashMap, LocalStore, MAX_SHARED_BYTES, NotePath, SHARED_PREFIX, SHARED_REVIEW_PREFIX, Selection, Vault, icloud_stub};

pub const UNREADABLE: &str = "the file here can't be read";

pub const MAX_ATTACHMENT_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lane {
    Mixed,
    Notes,
    Shared,
}

#[derive(Debug)]
struct Incoming {
    path: String,
    hash: quire_vault::ContentHash,
    actor: quire_sync::ActorRef,
    from: String,
}

pub struct VaultStore {
    pub(super) vault: Vault,
    manifest: Manifest,
    listed: RefCell<HashMap<String, FileHash>>,
    all_vault_files: Vec<String>,
    first_read_this_pass: RefCell<HashMap<String, Option<FileHash>>>,
    prints: RefCell<HashMap<FileHash, Print>>,
    shared_hashes: RefCell<HashMap<String, (FileStat, FileHash)>>,
    unreadable: RefCell<std::collections::BTreeMap<String, String>>,
    pub(super) verify_next: bool,
    pub(super) verify_only: Option<std::collections::HashSet<String>>,
    listed_this_pass: bool,
    pub(super) shared: bool,
    lane: Lane,
    incoming: Option<Incoming>,
    selection: Selection,
    unselected_after_last_pass: Option<std::collections::HashSet<String>>,
    by_folded_name: HashMap<String, String>,
    pub(super) case_blind: std::cell::Cell<Option<bool>>,
    has_history: std::cell::Cell<Option<bool>>,
    agent: std::cell::OnceCell<quire_agent::AgentStore>,
}

pub(super) fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

const UNTRUSTED: &str = "untrusted";
const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
const MAX_WAITING_FOLDERS: usize = 1_000;

impl VaultStore {
    pub fn new(vault: Vault) -> Self {
        let manifest = Manifest::open(&vault);
        Self::with_manifest(vault, manifest)
    }

    pub fn with_manifest(vault: Vault, manifest: Manifest) -> Self {
        Self {
            vault,
            manifest,
            listed: RefCell::default(),
            all_vault_files: Vec::new(),
            first_read_this_pass: RefCell::default(),
            prints: RefCell::default(),
            shared_hashes: RefCell::default(),
            unreadable: RefCell::default(),
            verify_next: false,
            verify_only: None,
            listed_this_pass: false,
            shared: false,
            lane: Lane::Mixed,
            incoming: None,
            selection: Selection::default(),
            unselected_after_last_pass: None,
            by_folded_name: HashMap::new(),
            case_blind: std::cell::Cell::new(None),
            has_history: std::cell::Cell::new(None),
            agent: std::cell::OnceCell::new(),
        }
    }

    pub(super) fn case_blind(&self) -> bool {
        if let Some(b) = self.case_blind.get() {
            return b;
        }
        let b = match self.vault.storage().absolute(&NotePath::new(".quire")) {
            None => false,
            Some(p) if p.exists() => p.with_file_name(".QUIRE").exists(),
            Some(_) => cfg!(any(windows, target_os = "macos")),
        };
        self.case_blind.set(Some(b));
        b
    }

    fn is_listed_under_another_name(&self, path: &str) -> bool {
        let Some(abs) = self.vault.storage().absolute(&NotePath::new(path)) else { return false };
        let (Some(dir), Some(name)) = (abs.parent(), abs.file_name()) else { return false };
        abs.exists() && std::fs::read_dir(dir).is_ok_and(|rd| !rd.flatten().any(|e| e.file_name() == name))
    }

    fn remember_name(&mut self, path: &str, here: bool) {
        let key = quire_sync::names::fold_case(path);
        if here {
            self.by_folded_name.insert(key, path.to_string());
        } else if self.by_folded_name.get(&key).is_some_and(|p| p == path) {
            self.by_folded_name.remove(&key);
        }
    }

    pub(super) const fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub(super) fn unreadable(&self) -> Vec<(String, String)> {
        self.unreadable.borrow().iter().map(|(p, e)| (p.clone(), e.clone())).collect()
    }

    fn unselected(&self) -> Vec<NotePath> {
        if self.selection.is_everything() || self.lane == Lane::Shared {
            return Vec::new();
        }
        self.all_vault_files.iter().filter(|p| !self.selection.includes(p)).map(NotePath::new).collect()
    }

    pub(super) fn remember_unselected(&mut self) {
        if self.selection.is_everything() || self.lane == Lane::Shared {
            return;
        }
        self.unselected_after_last_pass = Some(self.unselected().into_iter().map(|p| p.as_str().to_string()).collect());
    }

    #[must_use]
    pub const fn notes_only(mut self) -> Self {
        self.lane = Lane::Notes;
        self.shared = false;
        self
    }

    #[must_use]
    pub const fn shared_only(mut self) -> Self {
        self.lane = Lane::Shared;
        self.shared = true;
        self
    }

    #[must_use]
    pub fn with_selection(mut self, selection: Selection) -> Self {
        self.selection = selection;
        self
    }

    fn outside_lane(&self, path: &str) -> bool {
        let shared = path.starts_with(SHARED_PREFIX);
        match self.lane {
            Lane::Mixed => !self.selection.includes(path),
            Lane::Notes => shared || !self.selection.includes(path),
            Lane::Shared => !shared,
        }
    }

    #[must_use]
    pub const fn with_shared_state(mut self, on: bool) -> Self {
        self.shared = on;
        self
    }

    fn agent(&self) -> &quire_agent::AgentStore {
        let open =
            || quire_agent::AgentStore::open(&self.vault, crate::device::this_device(), std::sync::Arc::new(quire_agent::SystemClock));
        self.agent.get_or_init(open)
    }

    fn mark_received_untrusted(&self, writer: &quire_agent::Actor, path: &str, text: &str) {
        let note = NotePath::new(path);
        let before = self.vault.history(&note).first().and_then(|s| self.vault.read_snapshot(s).ok());
        self.agent().received_untrusted(writer, &note, before.as_deref(), text);
    }

    fn keep_provenance(&self, path: &str, text: &str) {
        let Some(Incoming { path: sent_as, hash, actor, from }) = &self.incoming else { return };
        let merged_with_local_edits = *hash != quire_vault::ContentHash::of(text);
        if merged_with_local_edits && sent_as != path {
            return;
        }
        let kind = match actor.kind.as_str() {
            "agent" => quire_agent::ActorKind::Agent,
            "job" => quire_agent::ActorKind::Job,
            "import" => quire_agent::ActorKind::Import,
            "unknown" => quire_agent::ActorKind::Unknown,
            _ => return,
        };
        let mut a = quire_agent::Actor::agent(actor.id.clone(), actor.label.clone(), quire_agent::Via::Sync, from);
        a.kind = kind;
        let now = crate::history_ops::now_ms();
        let mut prov = quire_agent::Provenance::new(a, quire_agent::Op::Write, text, now);
        if actor.trust.as_deref() == Some(UNTRUSTED) {
            prov.trust = quire_agent::Trust::Untrusted;
            self.mark_received_untrusted(&prov.actor, path, text);
        }
        if merged_with_local_edits {
            return;
        }
        crate::history_ops::keep_or_tell(&self.vault, &NotePath::new(path), text, now, Some(&prov.to_json()));
    }

    fn size_and_time(&self, path: &str) -> Option<(u64, std::time::SystemTime)> {
        let abs = self.vault.storage().absolute(&NotePath::new(path))?;
        let m = std::fs::metadata(abs).ok()?;
        Some((m.len(), m.modified().ok()?))
    }

    fn read_raw(&self, path: &str) -> Result<Option<(Vec<u8>, FileHash)>, String> {
        let p = NotePath::new(path);
        match self.vault.storage().read_bytes(&p) {
            Ok(b) => {
                let hash = FileHash::of(&b);
                if !path.starts_with(SHARED_PREFIX) && self.listed.borrow().get(path) != Some(&hash) {
                    self.correct_manifest_row(&p, &b);
                }
                if self.listed.borrow().contains_key(path) {
                    self.listed.borrow_mut().insert(path.to_string(), hash);
                }
                self.first_read_this_pass.borrow_mut().entry(path.to_string()).or_insert(Some(hash));
                self.unreadable.borrow_mut().remove(path);
                Ok(Some((b, hash)))
            }
            Err(quire_vault::VaultError::NotFound(_)) => {
                self.first_read_this_pass.borrow_mut().entry(path.to_string()).or_insert(None);
                Ok(None)
            }
            Err(e) => {
                self.unreadable.borrow_mut().insert(path.to_string(), e.to_string());
                Err(e.to_string())
            }
        }
    }

    fn current_stamped(&self, path: &str) -> Option<(String, FileHash)> {
        use base64::Engine as _;
        if self.outside_lane(path) {
            return None;
        }
        let (bytes, hash) = self.read_raw(path).ok().flatten()?;
        let text = if quire_sync::engine::is_attachment(path) {
            b64().encode(bytes)
        } else {
            String::from_utf8_lossy(bytes.strip_prefix(UTF8_BOM).unwrap_or(&bytes)).into_owned()
        };
        Some((text, hash))
    }

    fn current(&self, path: &str) -> Option<String> {
        self.current_stamped(path).map(|(t, _)| t)
    }

    fn shared_listing(&self) -> Result<Vec<(String, FileHash)>, String> {
        let mut out = Vec::new();
        for p in self.shared_files()? {
            let p = p.as_str();
            if !p.starts_with(SHARED_PREFIX) || p.contains("/.") || self.size_and_time(p).is_none_or(|(n, _)| n > MAX_SHARED_BYTES) {
                continue;
            }
            if let Some(h) = self.shared_hash(p) {
                out.push((p.to_string(), h));
            }
        }
        Ok(out)
    }

    fn shared_hash(&self, path: &str) -> Option<FileHash> {
        let stat = self.size_and_time(path).map(|(size, t)| FileStat { size, mtime_ns: FileStat::nanos(t) });
        if let Some(stat) = stat
            && stat.mtime_ns != 0
            && let Some((s, h)) = self.shared_hashes.borrow().get(path)
            && *s == stat
        {
            return Some(*h);
        }
        let bytes = self.vault.storage().read_bytes(&NotePath::new(path)).ok()?;
        let h = FileHash::of(&bytes);
        if let Some(stat) = stat {
            self.shared_hashes.borrow_mut().insert(path.to_string(), (stat, h));
        }
        Some(h)
    }

    fn shared_files(&self) -> Result<Vec<NotePath>, String> {
        let root = SHARED_PREFIX.trim_end_matches('/');
        let Some(abs) = self.vault.storage().absolute(&NotePath::new(root)) else {
            return self.vault.storage().list_under(root).map_err(|e| e.to_string());
        };
        let mut out = Vec::new();
        let mut todo = vec![(abs, root.to_string())];
        while let Some((dir, rel)) = todo.pop() {
            let entries = match std::fs::read_dir(&dir) {
                Ok(e) => e,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{}: {e}", dir.display())),
            };
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let Ok(kind) = e.file_type() else { continue };
                #[expect(
                    clippy::filetype_is_file,
                    reason = "a symlinked file or folder is not synced, as the vault listing skips it: it could point outside the vault"
                )]
                if kind.is_dir() && !name.starts_with('.') && todo.len() < MAX_WAITING_FOLDERS {
                    todo.push((e.path(), format!("{rel}/{name}")));
                } else if kind.is_file() {
                    out.push(NotePath::new(format!("{rel}/{name}")));
                }
            }
        }
        out.sort();
        Ok(out)
    }

    fn expected(&self, path: &str) -> Option<FileHash> {
        match self.first_read_this_pass.borrow().get(path) {
            Some(first) => *first,
            None => self.listed.borrow().get(path).copied(),
        }
    }

    fn as_read(&self, path: &str) -> impl Fn(Option<&[u8]>) -> bool + use<> {
        let expected = self.expected(path);
        let is_unreadable = self.unreadable.borrow().contains_key(path);
        move |now: Option<&[u8]>| !is_unreadable && now.map(FileHash::of) == expected
    }

    fn refuse_changed_file(&self, path: &str) -> String {
        let p = NotePath::new(path);
        if !path.starts_with(SHARED_PREFIX) {
            match self.vault.storage().read_bytes(&p) {
                Ok(b) => {
                    self.correct_manifest_row(&p, &b);
                }
                Err(quire_vault::VaultError::NotFound(_)) => self.manifest.note_removed(&p),
                Err(e) => {
                    self.unreadable.borrow_mut().insert(path.to_string(), e.to_string());
                }
            }
        }
        "it changed while syncing".into()
    }

    fn list_settings_from_now_on(&mut self) {
        if !self.listed_this_pass || self.lane == Lane::Notes {
            return;
        }
        match self.shared_listing() {
            Ok(files) => self.listed.borrow_mut().extend(files),
            Err(_) => self.listed_this_pass = false,
        }
    }

    fn root_is_there(&self) -> bool {
        let Some(quire) = self.vault.storage().absolute(&NotePath::new(".quire")) else { return true };
        quire.parent().is_none_or(|root| std::fs::read_dir(root).is_ok())
    }

    fn correct_manifest_row(&self, p: &NotePath, bytes: &[u8]) {
        self.manifest.observed(p, bytes);
    }

    fn record_write(&self, path: &str, bytes: &[u8]) {
        let p = NotePath::new(path);
        let h = if path.starts_with(SHARED_PREFIX) { FileHash::of(bytes) } else { self.manifest.observed(&p, bytes) };
        self.listed.borrow_mut().insert(path.to_string(), h);
        self.first_read_this_pass.borrow_mut().insert(path.to_string(), Some(h));
    }

    fn record_removal(&self, path: &str) {
        if !path.starts_with(SHARED_PREFIX) {
            self.manifest.note_removed(&NotePath::new(path));
        }
        self.listed.borrow_mut().remove(path);
        self.first_read_this_pass.borrow_mut().insert(path.to_string(), None);
    }

    fn unchanged_since_read(&self, path: &str) -> Result<(), String> {
        let now = match self.vault.storage().read_bytes(&NotePath::new(path)) {
            Ok(b) => Some(FileHash::of(&b)),
            Err(quire_vault::VaultError::NotFound(_)) => None,
            Err(e) => return Err(e.to_string()),
        };
        if now == self.expected(path) { Ok(()) } else { Err(self.refuse_changed_file(path)) }
    }
}

impl LocalStore for VaultStore {
    fn list(&self) -> Result<Vec<String>, String> {
        if !self.listed_this_pass {
            return Err("the vault wasn't listed for this pass".into());
        }
        let mut out: Vec<String> = self.listed.borrow().keys().cloned().collect();
        out.sort();
        Ok(out)
    }

    fn missing(&self, path: &str) -> bool {
        let evicted_by_icloud = || self.vault.storage().exists(&NotePath::new(icloud_stub(path)));
        let is_not_found = || matches!(self.vault.storage().read_bytes(&NotePath::new(path)), Err(quire_vault::VaultError::NotFound(_)));
        !self.outside_lane(path) && self.root_is_there() && !evicted_by_icloud() && is_not_found()
    }

    fn is_settings(&self, path: &str) -> bool {
        path.starts_with(SHARED_PREFIX) && !path.starts_with(SHARED_REVIEW_PREFIX)
    }

    fn counts_as_delete(&self, path: &str) -> bool {
        let pruned_by_the_app = path.starts_with(".quire/");
        if pruned_by_the_app {
            return false;
        }
        let exists = |p: &str| self.vault.storage().exists(&NotePath::new(p));
        let replaced_by_locking_or_unlocking = match path.strip_suffix(".qenc") {
            Some(plain) => exists(plain),
            None => exists(&format!("{path}.qenc")) || self.vault.locked_folder(&NotePath::new(path)).is_some(),
        };
        !replaced_by_locking_or_unlocking
    }

    fn unstorable(&self, path: &str, own: Option<&str>) -> Option<String> {
        if let Some(why) = quire_sync::names::problem_here(path) {
            return Some(why);
        }
        if let Some(e) = self.unreadable.borrow().get(path) {
            return Some(format!("{UNREADABLE} ({e})"));
        }
        if !self.case_blind() || own.is_some_and(|o| quire_sync::names::same_ignoring_case(o, path)) {
            return None;
        }
        if let Some(other) = self.by_folded_name.get(&quire_sync::names::fold_case(path)).filter(|p| p.as_str() != path) {
            return Some(format!("“{other}” is already here, and this computer doesn't tell names apart by capital letters"));
        }
        if own.is_none() && !self.listed.borrow().contains_key(path) && self.is_listed_under_another_name(path) {
            return Some("another file here has a name this computer takes as the same".into());
        }
        None
    }

    fn held_back(&self, path: &str) -> bool {
        self.lane != Lane::Shared
            && quire_sync::engine::is_attachment(path)
            && self.selection.includes(path)
            && self.size_and_time(path).is_some_and(|(n, _)| n > MAX_ATTACHMENT_BYTES)
    }

    fn actor(&self, path: &str) -> Option<quire_sync::ActorRef> {
        let p = NotePath::new(path);
        if !p.is_markdown() {
            return None;
        }
        let has_history = self.has_history.get().unwrap_or_else(|| {
            let found = self.vault.storage().absolute(&NotePath::new(".quire/history")).is_none_or(|d| d.is_dir());
            self.has_history.set(Some(found));
            found
        });
        if !has_history {
            return None;
        }
        let text = self.current(path)?;
        let newest = self.vault.history(&p).into_iter().next().and_then(|s| self.vault.read_provenance(&s));
        let still_as_written = |w: &quire_agent::Provenance| w.hash == quire_vault::ContentHash::of(&text);
        let written = newest.and_then(|json| quire_agent::Provenance::from_json(&json)).filter(still_as_written);
        let says_untrusted = written.as_ref().is_some_and(|w| !w.trust.is_trusted());
        let untrusted = self.agent().logged_trust(&p, &text).map_or(says_untrusted, |t| !t.is_trusted());
        let writer = match written.map(|w| w.actor).filter(|a| !a.is_human()) {
            Some(writer) => writer,
            None if untrusted => quire_agent::Actor::unknown(""),
            None => return None,
        };
        let kind = serde_json::to_value(writer.kind).ok()?.as_str()?.to_string();
        Some(quire_sync::ActorRef { id: writer.id, label: writer.label, kind, trust: untrusted.then(|| UNTRUSTED.to_string()) })
    }

    fn incoming(&mut self, content: &quire_sync::Content) {
        if content.path.starts_with(SHARED_PREFIX) && self.lane == Lane::Mixed && !self.shared {
            self.shared = true;
            self.list_settings_from_now_on();
        }
        self.incoming = content.actor.clone().map(|actor| Incoming {
            path: content.path.clone(),
            hash: quire_vault::ContentHash::of(&content.text),
            actor,
            from: content.from.clone(),
        });
    }

    fn read(&self, path: &str) -> Option<String> {
        self.current(path)
    }

    fn stamp(&self, path: &str) -> Option<Stamp> {
        if self.outside_lane(path) {
            return None;
        }
        self.listed.borrow().get(path).map(|h| Stamp(h.0))
    }

    fn read_stamped(&self, path: &str) -> Option<(String, Option<Stamp>)> {
        self.current_stamped(path).map(|(t, h)| (t, Some(Stamp(h.0))))
    }

    fn in_scope(&self, path: &str) -> bool {
        !self.outside_lane(path)
    }

    fn moved_out(&self, base: &Print, skip: &std::collections::BTreeSet<String>) -> Option<(String, String)> {
        use base64::Engine as _;
        let appeared_since_last_pass = |p: &NotePath| {
            !skip.contains(p.as_str()) && self.unselected_after_last_pass.as_ref().is_none_or(|before| !before.contains(p.as_str()))
        };
        self.unselected().into_iter().filter(appeared_since_last_pass).find_map(|p| {
            let text = if quire_sync::engine::is_attachment(p.as_str()) {
                if self.size_and_time(p.as_str()).is_none_or(|(n, _)| n > MAX_ATTACHMENT_BYTES) {
                    return None;
                }
                b64().encode(self.vault.storage().read_bytes(&p).ok()?)
            } else if p.is_markdown() {
                self.vault.storage().read(&p).ok()?
            } else {
                return None;
            };
            (!text.trim().is_empty() && Print::of(&text) == *base).then(|| (p.as_str().to_string(), text))
        })
    }

    fn print_stamped(&self, path: &str) -> Option<(Print, Option<Stamp>)> {
        if quire_sync::engine::is_attachment(path)
            && let Some(h) = self.stamp(path)
            && let Some(p) = self.prints.borrow().get(&FileHash(h.0))
        {
            return Some((*p, Some(h)));
        }
        let (text, h) = self.current_stamped(path)?;
        let p = Print::of(&text);
        if quire_sync::engine::is_attachment(path) {
            self.prints.borrow_mut().insert(h, p);
        }
        Some((p, Some(Stamp(h.0))))
    }

    fn write(&mut self, path: &str, text: &str) -> Result<(), String> {
        use base64::Engine as _;
        if self.outside_lane(path) {
            return Ok(());
        }
        if let Some(rest) = path.strip_prefix(SHARED_PREFIX) {
            if !quire_base::path::Rule::PlainNote.accepts(rest) || rest.contains("..") {
                return Err("not a vault settings file".into());
            }
            if !self.shared {
                self.shared = true;
                self.list_settings_from_now_on();
            }
        }
        let is_as_read = self.as_read(path);
        if quire_sync::engine::is_attachment(path) {
            let bytes = b64().decode(text).map_err(|e| format!("damaged attachment: {e}"))?;
            if !self.vault.storage().write_bytes_if(&NotePath::new(path), &is_as_read, &bytes).map_err(|e| e.to_string())? {
                return Err(self.refuse_changed_file(path));
            }
            self.record_write(path, &bytes);
            self.prints.borrow_mut().insert(FileHash::of(&bytes), Print::of(text));
            self.remember_name(path, true);
            return Ok(());
        }
        if !self.vault.storage().write_bytes_if(&NotePath::new(path), &is_as_read, text.as_bytes()).map_err(|e| e.to_string())? {
            return Err(self.refuse_changed_file(path));
        }
        self.record_write(path, text.as_bytes());
        if !path.starts_with(SHARED_PREFIX) {
            self.keep_provenance(path, text);
        }
        self.remember_name(path, true);
        Ok(())
    }

    fn remove(&mut self, path: &str) -> Result<(), String> {
        if self.outside_lane(path) {
            return Ok(());
        }
        self.unchanged_since_read(path)?;
        let stopped_being_shared = path.starts_with(SHARED_REVIEW_PREFIX);
        if stopped_being_shared {
            self.vault.storage().remove(&NotePath::new(path)).map_err(|e| e.to_string())?;
            self.record_removal(path);
            self.remember_name(path, false);
            return Ok(());
        }
        if !self.vault.storage().trash_if(&NotePath::new(path), &self.as_read(path)).map_err(|e| e.to_string())? {
            return Err(self.refuse_changed_file(path));
        }
        self.record_removal(path);
        self.remember_name(path, false);
        Ok(())
    }
}

pub(super) fn begin_pass(store: &mut VaultStore) -> Result<(), String> {
    store.listed_this_pass = false;
    store.has_history.set(None);
    store.listed.borrow_mut().clear();
    store.first_read_this_pass.borrow_mut().clear();
    store.unreadable.borrow_mut().clear();
    store.all_vault_files.clear();
    store.by_folded_name.clear();
    let verify = std::mem::take(&mut store.verify_next);
    let listed: Vec<(String, u64, FileHash)> = if store.lane == Lane::Shared { Vec::new() } else { scan(store, verify)? };
    store.all_vault_files = listed.iter().map(|(p, _, _)| p.clone()).collect();
    let mut keep: HashMap<String, FileHash> = listed
        .into_iter()
        .filter(|(p, _, _)| store.selection.includes(p))
        .filter(|(p, size, _)| NotePath::new(p).is_markdown() || (quire_sync::engine::is_attachment(p) && *size <= MAX_ATTACHMENT_BYTES))
        .map(|(p, _, h)| (p, h))
        .collect();
    if store.shared && store.lane != Lane::Notes {
        if verify {
            store.shared_hashes.borrow_mut().clear();
        }
        keep.extend(store.shared_listing()?);
    }
    if store.case_blind() {
        let names: Vec<String> = keep.keys().cloned().collect();
        for p in names {
            store.remember_name(&p, true);
        }
    }
    *store.listed.borrow_mut() = keep;
    store.listed_this_pass = true;
    Ok(())
}

fn scan(store: &VaultStore, verify: bool) -> Result<Vec<(String, u64, FileHash)>, String> {
    let delta = match (&store.verify_only, verify) {
        (_, false) => store.manifest.scan(),
        (Some(only), true) => store.manifest.verify_where(&|p: &NotePath| only.contains(p.as_str())),
        (None, true) => store.manifest.verify(),
    }
    .map_err(|e| e.to_string())?;
    let mut unreadable = store.unreadable.borrow_mut();
    for (p, e) in delta.unread {
        unreadable.insert(p.as_str().to_string(), e);
    }
    Ok(store
        .manifest
        .rows()
        .into_iter()
        .filter(|r| !unreadable.contains_key(r.path.as_str()))
        .map(|r| (r.path.as_str().to_string(), r.size, r.hash))
        .collect())
}
