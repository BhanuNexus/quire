// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_base::dates;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, bounded};
use quire_index::{Index, QuickOpenHit, SearchHit};
use quire_vault::lock::{self, FolderKey, Kdf};
use quire_vault::{LockedFolderState, NotePath, Vault, VaultError, VaultEvent};

use crate::Command;
use crate::decor::StatusItem;
use crate::document::Document;
use crate::workspace::{NoticeLevel, UiRequest, Workspace};

const KDF: Kdf = if cfg!(test) { Kdf::TEST } else { Kdf::DEFAULT };

enum Done {
    Locked { folder: String, recovery: Option<String>, remember: bool, conflicts: usize },
    Unlocked { folder: String, id: String },
    Rekeyed { folder: String, recovery: Option<String>, remembered: bool },
    Failed { folder: String, error: String, recovery: Option<String>, what: Conversion },
    KeyReady { folder: String, recovery: String, remembered: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conversion {
    Lock,
    UnlockForGood,
    ChangeKey { begun: bool },
}

struct Job {
    label: String,
    folder: String,
    what: Conversion,
    rx: Receiver<Done>,
}

#[derive(Default)]
pub struct SecureState {
    locked_index: Option<Index>,
    pub locked_version: u64,
    building: Option<Receiver<Index>>,
    indexed: HashMap<NotePath, u64>,
    last_input: Option<Instant>,
    job: Option<Job>,
    recovery: Option<(String, lock::zeroize::Zeroizing<String>)>,
    ai_off_applied: bool,
    idle_retry: Option<Instant>,
    lock_waiting: Vec<(String, Instant)>,
    quit_confirmed: bool,
    quit_now: bool,
    opening: Option<Receiver<Opened>>,
    pub show_connections: bool,
    ai_cache: std::cell::Cell<Option<(Instant, bool)>>,
    cross: overlay::CrossCache,
}

impl std::fmt::Debug for SecureState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecureState").field("job", &self.job.as_ref().map(|j| &j.label)).finish_non_exhaustive()
    }
}

impl SecureState {
    pub(crate) const fn reapply_ai_switch(&mut self) {
        self.ai_off_applied = false;
    }
}

pub fn local_record(root: &std::path::Path) -> Option<std::path::PathBuf> {
    quire_agent::approval::default_state_dir(root).map(|d| d.join(lock::LOCAL_RECORD))
}

pub fn open_vault(root: &std::path::Path) -> Result<Vault, String> {
    #[expect(clippy::disallowed_methods, reason = "this is the gate: it opens the vault, then remembers its locked folders")]
    let v = Vault::open_local(root).map_err(|e| e.to_string())?;
    v.remember_locked_folders(local_record(root).as_deref());
    Ok(v)
}

pub(crate) fn open_vault_now(root: &std::path::Path) -> Result<Vault, String> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the gate for the app's first frame: it opens the vault, then applies the locked-folder records"
    )]
    let v = Vault::open_local(root).map_err(|e| e.to_string())?;
    v.remember_locked_records(local_record(root).as_deref());
    Ok(v)
}

struct Opened {
    states: Vec<LockedFolderState>,
    left: Vec<lock::PlainLeft>,
}

pub fn key_missing_text(folder: &str) -> String {
    format!(
        "{folder}/ is locked, but its key file ({}) is missing or was renamed. Quire keeps it locked and writes nothing plain there. \
         Restore the key file (from a backup, git or another device), or unlock it with the recovery key and a new passphrase to make a new one.",
        lock::KEY_FILE
    )
}

pub fn unlock_unfinished_text(folder: &str) -> String {
    format!(
        "Unlocking {folder}/ for good didn't finish, so its notes can't be saved yet. Run “Stop locking a folder…” on it again to finish \
         (it asks for the passphrase). If you didn't start that, someone renamed its key file: rename {} back to {} to keep it locked.",
        lock::UNLOCKING_FILE,
        lock::KEY_FILE
    )
}

fn keychain_name(root: &std::path::Path, id: &str) -> String {
    format!("locked-folder:{}:{id}", quire_agent::approval::vault_key(root))
}

pub fn system_keychain() -> bool {
    crate::secrets::store().kind() == "system keychain"
}

pub fn ai_off(ws: &Workspace) -> bool {
    let cache = &ws.features.secure.ai_cache;
    if let Some((at, off)) = cache.get()
        && at.elapsed() < Duration::from_secs(1)
    {
        return off;
    }
    let off = ws.agent.as_ref().is_some_and(|a| a.policy_state().active().iter().any(|p| p.ai_off()));
    cache.set(Some((Instant::now(), off)));
    off
}

pub(crate) const fn ai_off_applied(ws: &Workspace) -> bool {
    ws.features.secure.ai_off_applied
}

pub(crate) fn save_locked(vault: &Vault, path: &NotePath, base: &str, text: &str) -> quire_vault::Result<bool> {
    if !vault.exists(path) {
        vault.write(path, text)?;
        return Ok(true);
    }
    vault.write_if(path, Some(base), text)
}

pub(crate) fn refuse_export(ws: &mut Workspace) -> bool {
    let locked =
        ws.active_doc().and_then(|d| d.path.clone()).is_some_and(|p| ws.vault.as_ref().is_some_and(|v| v.locked_folder(&p).is_some()));
    if locked {
        ws.notify(
            NoticeLevel::Info,
            "A locked note isn't exported: the file would go to Exports/ unencrypted. Copy as HTML puts it on the clipboard instead.",
        );
    }
    locked
}

pub(crate) fn refuse_ai_for_active(ws: &mut Workspace) -> bool {
    let locked =
        ws.active_doc().and_then(|d| d.path.clone()).is_some_and(|p| ws.vault.as_ref().is_some_and(|v| v.locked_folder(&p).is_some()));
    let provider = ws.settings.ai_provider != "local";
    if locked && provider {
        ws.notify(NoticeLevel::Info, "Writing help through your AI provider is off for locked notes: their text isn't sent anywhere.");
    }
    locked && provider
}

pub(crate) fn resolve_locked(ws: &Workspace, target: &str) -> Option<NotePath> {
    let vault = ws.vault.as_ref()?;
    let notes: Vec<NotePath> = vault.locked_folders().iter().flat_map(|f| vault.locked_notes(&f.folder.path)).collect();
    if notes.is_empty() {
        return None;
    }
    let from = ws.active_doc().and_then(|d| d.path.clone());
    Vault::resolve_among(&notes, target, from.as_ref())
}

impl Workspace {
    pub fn locked_folders(&self) -> Vec<LockedFolderState> {
        self.vault.as_ref().map_or_default(Vault::locked_folders)
    }

    pub fn locked_folder_of(&self, path: &NotePath) -> Option<lock::LockedFolder> {
        let plain = lock::plain_name(path).unwrap_or_else(|| path.clone());
        self.vault.as_ref()?.locked_folder(&plain)
    }

    pub fn locked_folder_cached(&self, path: &NotePath) -> Option<String> {
        self.vault.as_ref()?.known_locked().folder_of(path.as_str())
    }

    pub fn known_locked_folders(&self) -> Vec<(String, bool)> {
        let Some(v) = &self.vault else { return Vec::new() };
        v.known_locked().folders().into_iter().map(|k| (k.folder.clone(), v.keys().is_unlocked(&k.folder))).collect()
    }

    pub fn locked_pass_pending(&self) -> bool {
        self.features.secure.opening.is_some()
    }

    pub fn is_locked_folder(&self, folder: &str) -> bool {
        self.locked_folder_cached(&NotePath::new(format!("{folder}/x"))).is_some_and(|f| f == folder)
    }

    pub fn is_unlocked(&self, folder: &str) -> bool {
        self.vault.as_ref().is_some_and(|v| v.keys().is_unlocked(folder))
    }

    pub fn note_user_activity(&mut self) {
        self.features.secure.last_input = Some(Instant::now());
    }

    pub fn unlock_folder(&mut self, folder: &str, passphrase: &str, remember: bool) -> Result<(), String> {
        let vault = self.vault.clone().ok_or("No vault is open")?;
        let key = vault.unlock(folder, passphrase).map_err(|e| unlock_error(&vault, folder, &e))?;
        if remember {
            self.remember_key(folder, &key)?;
        }
        self.after_unlock(folder);
        Ok(())
    }

    pub fn unlock_with_recovery_key(&mut self, folder: &str, recovery: &str, new_passphrase: Option<&str>) -> Result<(), String> {
        let vault = self.vault.clone().ok_or("No vault is open")?;
        let key = FolderKey::from_recovery_key(recovery).map_err(|e| e.to_string())?;
        vault.unlock_with_key(folder, key.clone()).map_err(|e| unlock_error(&vault, folder, &e))?;
        if let Some(p) = new_passphrase {
            vault.change_passphrase(folder, Some(key), p, crate::history_ops::now_ms()).map_err(|e| e.to_string())?;
        }
        self.after_unlock(folder);
        Ok(())
    }

    fn after_unlock(&mut self, folder: &str) {
        self.features.secure.last_input = Some(Instant::now());
        let f = lock::LockedFolder { path: folder.to_string(), unlocking: false };
        for d in &mut self.docs {
            if d.conflict && d.pending_merge.is_none() && d.path.as_ref().is_some_and(|p| f.contains(p.as_str())) {
                d.conflict = false;
            }
        }
        self.rebuild_locked_index();
        self.recheck_locked_docs();
        let n = self.vault.as_ref().map_or(0, |v| v.locked_notes(folder).len());
        self.notify(NoticeLevel::Info, format!("Unlocked {folder}/ ({n} note{})", if n == 1 { "" } else { "s" }));
        if let Some(v) = self.vault.clone() {
            let f = folder.to_string();
            std::thread::Builder::new()
                .name("quire-lock-history".into())
                .spawn(move || {
                    let mut left = None;
                    let mut notes = v.locked_notes(&f);
                    match v.history_paths_under(&f) {
                        Ok(p) => notes.extend(p),
                        Err(e) => left = Some(e),
                    }
                    for note in notes {
                        left = v.rehome_history(&note, &note).err().or(left);
                    }
                    if let Some(e) = left {
                        v.tell_once(&NotePath::new(&f), || {
                            format!("Some old versions of notes in {f}/ on this computer couldn't be encrypted and are still plain text: {e}. Unlock the folder again to retry.")
                        });
                    }
                })
                .expect("the system starts a thread");
        }
        if let Some(v) = &self.vault
            && let Some(left) = lock::plain_left(v).into_iter().find(|p| p.folder == folder)
        {
            plain_left_notice(self, &left);
        }
    }

    pub fn lock_folder_now(&mut self, folder: &str) -> Option<usize> {
        if self.features.canvas.unsaved_in(folder) {
            if !self.is_lock_waiting(folder) {
                self.features.canvas.save_now += 1;
                self.features.secure.lock_waiting.push((folder.to_string(), Instant::now()));
            }
            return None;
        }
        let open = self.docs_in(folder);
        for id in &open {
            self.save(*id);
        }
        for id in &open {
            if self.doc(*id).is_some_and(Document::is_dirty) && !self.keep_unsaved_copy(*id) {
                let title = self.doc(*id).map_or_default(Document::title);
                self.notify(NoticeLevel::Warn, format!("{folder}/ stays unlocked: “{title}” has edits that couldn't be saved."));
                return None;
            }
        }
        let mut closed = 0;
        for id in open {
            if self.doc(id).is_some_and(|d| !d.is_dirty()) {
                self.close(id);
                closed += 1;
            }
        }
        if let Some(v) = &self.vault {
            v.lock_folder_now(folder);
        }
        self.forget_unlocked_text();
        self.rebuild_locked_index();
        Some(closed)
    }

    fn is_lock_waiting(&self, folder: &str) -> bool {
        self.features.secure.lock_waiting.iter().any(|(f, _)| f == folder)
    }

    fn docs_in(&self, folder: &str) -> Vec<crate::document::DocId> {
        let f = lock::LockedFolder { path: folder.to_string(), unlocking: false };
        self.docs.iter().filter(|d| d.path.as_ref().is_some_and(|p| f.contains(p.as_str()))).map(|d| d.id).collect()
    }

    fn keep_unsaved_copy(&mut self, id: crate::document::DocId) -> bool {
        let (Some(vault), Some(doc)) = (self.vault.clone(), self.doc(id)) else { return false };
        let Some(path) = doc.path.clone() else { return false };
        let Some(f) = vault.locked_folder(&path).filter(|f| !f.unlocking && vault.keys().is_unlocked(&f.path)) else { return false };
        let text = doc.text().to_string();
        let stamp = dates::now_fmt("%Y-%m-%d %H.%M");
        let Ok(copy) = vault.unique_path(path.folder(), &format!("{} (unsaved {stamp})", path.stem())) else { return false };
        match vault.write_if(&copy, None, &text) {
            Ok(true) if vault.read(&copy).is_ok_and(|t| t == text) => {
                if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
                    d.conflict = false;
                    d.pending_merge = None;
                    d.mark_saved(&text);
                }
                self.notify(
                    NoticeLevel::Warn,
                    format!(
                        "“{}” couldn't be saved before {}/ was locked: your edits are in “{}”, encrypted.",
                        path.stem(),
                        f.path,
                        copy.stem()
                    ),
                );
                true
            }
            _ => false,
        }
    }

    pub fn lock_all_now(&mut self) -> Vec<String> {
        let unlocked = self.vault.as_ref().map_or_default(|v| v.keys().unlocked());
        unlocked.into_iter().filter(|f| self.lock_folder_now(f).is_some()).collect()
    }

    fn lock_idle(&mut self) -> Vec<String> {
        let unlocked = self.vault.as_ref().map_or_default(|v| v.keys().unlocked());
        let mut locked = Vec::new();
        for f in unlocked {
            if self.is_lock_waiting(&f) {
                continue;
            }
            let open = self.docs_in(&f);
            for id in &open {
                self.save(*id);
            }
            if open.iter().any(|id| self.doc(*id).is_some_and(Document::is_dirty)) {
                self.features.secure.idle_retry = Some(Instant::now() + Duration::from_mins(1));
                self.notify(
                    NoticeLevel::Warn,
                    format!("{f}/ wasn't locked after the idle time: a note in it has edits that couldn't be saved yet. Save or close it."),
                );
                continue;
            }
            if self.lock_folder_now(&f).is_some() {
                locked.push(f);
            }
        }
        locked
    }

    fn forget_unlocked_text(&mut self) {
        self.clear_note_caches();
        self.features.decor_generation += 1;
    }

    pub fn unsaveable_locked_notes(&self) -> Vec<String> {
        let Some(v) = &self.vault else { return Vec::new() };
        self.docs
            .iter()
            .filter(|d| d.is_dirty())
            .filter(|d| d.path.as_ref().and_then(|p| v.locked_folder(p)).is_some_and(|f| !f.unlocking && !v.keys().is_unlocked(&f.path)))
            .map(Document::title)
            .collect()
    }

    pub const fn confirm_quit(&mut self) {
        self.features.secure.quit_confirmed = true;
        self.features.secure.quit_now = true;
    }

    pub const fn quit_confirmed(&self) -> bool {
        self.features.secure.quit_confirmed
    }

    pub const fn take_quit_request(&mut self) -> bool {
        std::mem::replace(&mut self.features.secure.quit_now, false)
    }

    pub(crate) fn keep_unsaved_locked(&mut self) {
        let Some(v) = self.vault.clone() else { return };
        let dirty: Vec<_> = self
            .docs
            .iter()
            .filter(|d| d.is_dirty() && d.path.as_ref().is_some_and(|p| v.locked_folder(p).is_some()))
            .map(|d| d.id)
            .collect();
        for id in dirty {
            self.keep_unsaved_copy(id);
        }
    }

    pub fn start_locking(&mut self, folder: &str, passphrase: &str, remember: bool) -> Result<(), String> {
        let vault = self.vault.clone().ok_or("No vault is open")?;
        let folder = folder.trim().trim_matches('/').to_string();
        if let Some(why) = lock::refuse_to_lock(&vault, &folder) {
            return Err(why);
        }
        if self.features.secure.job.is_some() {
            return Err("A folder is already being converted; wait for it to finish.".into());
        }
        self.save_open_notes();
        let pass = passphrase.to_string();
        let (tx, rx) = bounded(1);
        let f = folder.clone();
        std::thread::Builder::new()
            .name("quire-lock".into())
            .spawn(move || {
                let pass = lock::zeroize::Zeroizing::new(pass);
                let failed = |folder, error: VaultError, recovery| Done::Failed {
                    folder,
                    error: error.to_string(),
                    recovery,
                    what: Conversion::Lock,
                };
                let done = match lock::begin_lock(&vault, &f, Some(&pass), KDF, crate::history_ops::now_ms()) {
                    Err(e) => failed(f, e, None),
                    Ok(recovery) => match lock::lock_folder(&vault, &f, Some(&pass), KDF, crate::history_ops::now_ms()) {
                        Ok(r) => Done::Locked { folder: f, recovery, remember, conflicts: r.conflicts.len() },
                        Err(e) => failed(f, e, recovery),
                    },
                };
                crate::dropped::unheard(tx.send(done));
            })
            .expect("the system starts a thread");
        self.features.secure.job = Some(Job { label: format!("Locking {folder}/…"), folder, what: Conversion::Lock, rx });
        Ok(())
    }

    pub fn start_unlocking_for_good(&mut self, folder: &str, passphrase: Option<&str>) -> Result<(), String> {
        let vault = self.vault.clone().ok_or("No vault is open")?;
        let folder = folder.trim().trim_matches('/').to_string();
        if self.features.secure.job.is_some() {
            return Err("A folder is already being converted; wait for it to finish.".into());
        }
        if !vault.keys().is_unlocked(&folder) {
            let p = passphrase.ok_or_else(|| format!("{folder}/ is locked; enter its passphrase."))?;
            vault.unlock(&folder, p).map_err(|e| unlock_error(&vault, &folder, &e))?;
        }
        self.save_open_notes();
        let id = vault.key_file(&folder).map_or_default(|(_, kf)| kf.folder_id);
        let (tx, rx) = bounded(1);
        let f = folder.clone();
        std::thread::Builder::new()
            .name("quire-unlock".into())
            .spawn(move || {
                let done = match lock::unlock_folder_permanently(&vault, &f, None) {
                    Ok(_) => Done::Unlocked { folder: f, id },
                    Err(e) => Done::Failed { folder: f, error: e.to_string(), recovery: None, what: Conversion::UnlockForGood },
                };
                crate::dropped::unheard(tx.send(done));
            })
            .expect("the system starts a thread");
        self.features.secure.job = Some(Job { label: format!("Decrypting {folder}/…"), folder, what: Conversion::UnlockForGood, rx });
        Ok(())
    }

    pub fn lock_job(&self) -> Option<&str> {
        self.features.secure.job.as_ref().map(|j| j.label.as_str())
    }

    pub fn take_recovery_key(&mut self) -> Option<(String, String)> {
        self.features.secure.recovery.take().map(|(f, k)| (f, k.to_string()))
    }

    pub fn folder_recovery_key(&self, folder: &str, passphrase: &str) -> Result<String, String> {
        let vault = self.vault.clone().ok_or("No vault is open")?;
        let (_, kf) = vault.key_file(folder).map_err(|e| unlock_error(&vault, folder, &e))?;
        let key = kf.unwrap_key(passphrase).map_err(|e| match e {
            lock::LockError::WrongPassphrase => "Wrong passphrase.".to_string(),
            e => e.to_string(),
        })?;
        Ok(key.recovery_key())
    }

    pub fn keep_both_copies(&mut self, folder: &str) -> Result<usize, String> {
        let vault = self.vault.clone().ok_or("No vault is open")?;
        let kept = lock::keep_both(&vault, folder).map_err(|e| e.to_string())?;
        self.rebuild_locked_index();
        self.notify(
            NoticeLevel::Info,
            format!("Kept {} plain cop{} in {folder}/, now encrypted", kept.len(), if kept.len() == 1 { "y" } else { "ies" }),
        );
        Ok(kept.len())
    }

    pub fn change_folder_passphrase(&mut self, folder: &str, current_or_recovery: &str, new: &str) -> Result<(), String> {
        let vault = self.vault.clone().ok_or("No vault is open")?;
        let key = if let Ok(k) = FolderKey::from_recovery_key(current_or_recovery) {
            k
        } else {
            let (_, kf) = vault.key_file(folder).map_err(|e| e.to_string())?;
            kf.unwrap_key(current_or_recovery).map_err(|e| match e {
                lock::LockError::WrongPassphrase => "Wrong passphrase.".to_string(),
                e => e.to_string(),
            })?
        };
        vault.change_passphrase(folder, Some(key), new, crate::history_ops::now_ms()).map_err(|e| e.to_string())?;
        self.notify(NoticeLevel::Info, format!("{folder}/ has a new passphrase"));
        Ok(())
    }

    pub fn start_changing_key(&mut self, folder: &str, current_or_recovery: &str, new: &str) -> Result<(), String> {
        let vault = self.vault.clone().ok_or("No vault is open")?;
        let folder = folder.trim().trim_matches('/').to_string();
        if self.features.secure.job.is_some() {
            return Err("A folder is already being converted; wait for it to finish.".into());
        }
        if new.chars().count() < lock::MIN_PASSPHRASE {
            return Err("The passphrase must be at least 8 characters.".into());
        }
        let (_, kf) = vault.key_file(&folder).map_err(|e| unlock_error(&vault, &folder, &e))?;
        let key = match FolderKey::from_recovery_key(current_or_recovery) {
            Ok(k) => k,
            Err(_) => kf.unwrap_key(current_or_recovery).map_err(|e| match e {
                lock::LockError::WrongPassphrase => format!("Wrong passphrase.{}", rekey_unfinished(&vault, &folder).unwrap_or_default()),
                e => e.to_string(),
            })?,
        };
        vault.unlock_with_key(&folder, key).map_err(|e| unlock_error(&vault, &folder, &e))?;
        self.save_open_notes();
        let remembered = self.remembers_folder(&folder);
        let new = lock::zeroize::Zeroizing::new(new.to_string());
        let (tx, rx) = bounded(2);
        let f = folder.clone();
        std::thread::Builder::new()
            .name("quire-lock-key".into())
            .spawn(move || run_key_change(&vault, f, &new, remembered, &tx))
            .expect("the system starts a thread");
        let what = Conversion::ChangeKey { begun: false };
        self.features.secure.job = Some(Job { label: format!("Changing the key of {folder}/…"), folder, what, rx });
        Ok(())
    }

    fn remember_new_key(&mut self, folder: &str) {
        if let Some((_, key)) = self.vault.as_ref().and_then(|v| v.keys().get(folder))
            && let Err(e) = self.remember_key(folder, &key)
        {
            self.notify(NoticeLevel::Warn, e);
        }
    }

    pub fn remembers_folder(&self, folder: &str) -> bool {
        let (Some(root), Some(v)) = (self.vault_root(), &self.vault) else { return false };
        v.key_file(folder).is_ok_and(|(_, kf)| crate::secrets::store().get(&keychain_name(root, &kf.folder_id)).is_some())
    }

    pub fn forget_folder_key(&self, folder: &str) -> Result<(), String> {
        let (Some(root), Some(v)) = (self.vault_root().map(std::path::Path::to_path_buf), self.vault.clone()) else {
            return Ok(());
        };
        let (_, kf) = v.key_file(folder).map_err(|e| e.to_string())?;
        crate::secrets::store().delete(&keychain_name(&root, &kf.folder_id))
    }

    fn remember_key(&self, folder: &str, key: &FolderKey) -> Result<(), String> {
        if !system_keychain() {
            return Err("This computer has no system keychain Quire can use, so the folder can't unlock automatically.".into());
        }
        let root = self.vault_root().ok_or("No vault is open")?.to_path_buf();
        let (_, kf) = self.vault.as_ref().ok_or("No vault is open")?.key_file(folder).map_err(|e| e.to_string())?;
        crate::secrets::store().set(&keychain_name(&root, &kf.folder_id), &lock::zeroize::Zeroizing::new(key.to_hex()))
    }

    pub fn locked_search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        self.features.secure.locked_index.as_ref().map_or_default(|ix| ix.search(query, limit))
    }

    pub fn locked_quick_open(&self, query: &str, limit: usize) -> Vec<QuickOpenHit> {
        self.features.secure.locked_index.as_ref().map_or_default(|ix| ix.quick_open(query, limit))
    }

    fn rebuild_locked_index(&mut self) {
        self.forget_overlay_links();
        let st = &mut self.features.secure;
        st.indexed.clear();
        st.locked_version += 1;
        let Some(vault) = self.vault.clone() else {
            st.locked_index = None;
            return;
        };
        let unlocked = vault.keys().unlocked();
        if unlocked.is_empty() {
            st.locked_index = None;
            st.building = None;
            return;
        }
        if let Some(ix) = st.locked_index.as_mut() {
            let gone: Vec<NotePath> =
                ix.paths().into_iter().filter(|p| vault.locked_folder(p).is_none_or(|f| !vault.keys().is_unlocked(&f.path))).collect();
            if !gone.is_empty() {
                for p in &gone {
                    ix.remove_no_refresh(p);
                }
                ix.refresh();
            }
        }
        let (tx, rx) = bounded(1);
        std::thread::Builder::new()
            .name("quire-lock-folders".into())
            .spawn(move || {
                let mut ix = Index::new();
                for f in &unlocked {
                    for p in vault.locked_notes(f) {
                        if let Ok(text) = vault.read(&p) {
                            ix.insert_record(quire_index::NoteRecord::from_source(p, &text), text);
                        }
                    }
                }
                ix.refresh();
                crate::dropped::unheard(tx.send(ix));
            })
            .expect("the system starts a thread");
        st.building = Some(rx);
    }

    fn recheck_locked_docs(&mut self) {
        let Some(vault) = self.vault.clone() else { return };
        let open: Vec<NotePath> = self.docs.iter().filter_map(|d| d.path.clone()).filter(|p| vault.locked_folder(p).is_some()).collect();
        for p in open {
            if let Ok(content) = vault.read(&p) {
                self.absorb_external_change(&p, &content);
            }
        }
    }

    pub(crate) fn apply_ai_switch(&mut self) {
        let off = ai_off(self);
        if off == self.features.secure.ai_off_applied {
            return;
        }
        self.features.secure.ai_off_applied = off;
        if off {
            let mut local = self.settings.clone();
            local.ai_provider = "local".into();
            local.embeddings = "lsa".into();
            self.assistant = crate::ai::make_assistant(&local);
            self.chat = None;
            self.chat_generation += 1;
            self.index.set_embedder(None);
            self.refresh_job_chat();
            self.notify(NoticeLevel::Info, "AI is off for this vault: no agent or AI provider can use it.");
        } else {
            self.apply_ai_settings();
        }
    }

    pub fn set_ai_off(&mut self, off: bool) -> Result<(), String> {
        let store = self.agent.clone().ok_or("No vault is open")?;
        let text = store.vault().storage().read(&NotePath::new(quire_agent::policy::POLICY_PATH)).ok();
        let mut doc = quire_agent::policy_edit::PolicyDoc::parse(text.as_deref())?;
        doc.set_ai_off(off);
        store.write_policy(&doc.text())?;
        self.features.secure.ai_cache.set(None);
        self.apply_ai_switch();
        Ok(())
    }
}

fn rekey_unfinished(vault: &Vault, folder: &str) -> Option<String> {
    vault.key_file(folder).ok().filter(|(_, kf)| kf.rotating).map(|_| {
        format!(
            " A key change of {folder}/ didn't finish: it opens only with the new passphrase chosen then, or the new recovery key shown then \
             (the old ones no longer open it). Once unlocked, change its key again to finish."
        )
    })
}

fn run_key_change(vault: &Vault, f: String, new: &str, remembered: bool, tx: &crossbeam_channel::Sender<Done>) {
    let failed = |folder, error: VaultError, begun| Done::Failed {
        folder,
        error: error.to_string(),
        recovery: None,
        what: Conversion::ChangeKey { begun },
    };
    let done = match lock::begin_change_key(vault, &f, new, crate::history_ops::now_ms()) {
        Err(e) => failed(f, e, false),
        Ok(rk) => {
            crate::dropped::unheard(tx.send(Done::KeyReady { folder: f.clone(), recovery: rk, remembered }));
            match lock::finish_change_key(vault, &f) {
                Ok(_) => Done::Rekeyed { folder: f, recovery: None, remembered: false },
                Err(e) => failed(f, e, true),
            }
        }
    };
    crate::dropped::unheard(tx.send(done));
}

fn unlock_error(vault: &Vault, folder: &str, e: &VaultError) -> String {
    let hint = || rekey_unfinished(vault, folder).unwrap_or_default();
    match e {
        VaultError::Locked(m) if m.contains("wrong passphrase") => format!("Wrong passphrase.{}", hint()),
        VaultError::Damaged { reason, .. } if reason.contains("recovery key") => format!("That key doesn't open this folder.{}", hint()),
        VaultError::NotFound(m) if m.contains("no encrypted file") => format!("{m}."),
        VaultError::NotFound(_) if vault.known_locked().contains(folder) => key_missing_text(folder),
        VaultError::NotFound(_) => format!("{folder}/ isn't a locked folder (its key file, {}, is missing).", lock::KEY_FILE),
        e => e.to_string(),
    }
}

pub(crate) fn tick(ws: &mut Workspace, now: Instant) -> bool {
    let mut changed = false;
    ws.apply_ai_switch();
    if let Some(o) = ws.features.secure.opening.as_ref().and_then(|rx| rx.try_recv().ok()) {
        ws.features.secure.opening = None;
        opened(ws, &o);
        changed = true;
    }
    let done = ws.features.secure.job.as_ref().and_then(|j| match j.rx.try_recv() {
        Ok(d) => Some(d),
        Err(crossbeam_channel::TryRecvError::Empty) => None,
        Err(crossbeam_channel::TryRecvError::Disconnected) => {
            let what = match j.what {
                Conversion::ChangeKey { .. } => {
                    let begun = ws.vault.as_ref().is_some_and(|v| v.key_file(&j.folder).is_ok_and(|(_, kf)| kf.rotating));
                    Conversion::ChangeKey { begun }
                }
                w => w,
            };
            Some(Done::Failed { folder: j.folder.clone(), error: "it stopped unexpectedly".into(), recovery: None, what })
        }
    });
    if let Some(done) = done {
        changed = true;
        if let Done::KeyReady { folder, recovery, remembered } = done {
            if remembered {
                ws.remember_new_key(&folder);
            }
            ws.features.secure.recovery = Some((folder, recovery.into()));
            ws.request_ui(UiRequest::Feature(Command::ChangeFolderPassphrase));
        } else {
            ws.features.secure.job = None;
            finished(ws, done);
        }
    }
    if let Some(ix) = ws.features.secure.building.as_ref().and_then(|rx| rx.try_recv().ok()) {
        let st = &mut ws.features.secure;
        st.building = None;
        st.locked_index = Some(ix);
        st.locked_version += 1;
        changed = true;
    }
    if ws.features.secure.locked_index.is_some() {
        let edited: Vec<(NotePath, u64, String)> = ws
            .docs
            .iter()
            .filter_map(|d| {
                let p = d.path.clone()?;
                let rev = d.revision();
                let v = ws.vault.as_ref()?;
                let unlocked = v.locked_folder(&p).is_some_and(|f| v.keys().is_unlocked(&f.path));
                (ws.features.secure.indexed.get(&p) != Some(&rev) && unlocked).then(|| (p, rev, d.text().to_string()))
            })
            .collect();
        for (p, rev, text) in edited {
            let st = &mut ws.features.secure;
            if let Some(ix) = st.locked_index.as_mut() {
                ix.upsert(p.clone(), &text);
                ix.refresh();
            }
            st.indexed.insert(p, rev);
            st.locked_version += 1;
        }
    }
    if let Some(vault) = ws.vault.clone() {
        let stuck: Vec<usize> = ws
            .docs
            .iter()
            .enumerate()
            .filter(|(_, d)| d.is_dirty() && !d.conflict)
            .filter(|(_, d)| {
                d.path.as_ref().and_then(|p| vault.locked_folder(p)).is_some_and(|f| !f.unlocking && !vault.keys().is_unlocked(&f.path))
            })
            .map(|(i, _)| i)
            .collect();
        for i in stuck {
            ws.docs[i].conflict = true;
            let (title, folder) = (ws.docs[i].title(), ws.docs[i].path.as_ref().map_or_default(|p| p.folder().to_string()));
            ws.notify(
                NoticeLevel::Warn,
                format!(
                    "“{title}” is in {folder}/, which is locked now. Unlock it to save your edits; they're kept until then (Quire asks before quitting)."
                ),
            );
            changed = true;
        }
    }
    changed |= lock_when_saved(ws);
    if let Some(at) = idle_deadline(ws)
        && now >= at
    {
        ws.features.secure.idle_retry = None;
        let locked = ws.lock_idle();
        if !locked.is_empty() {
            let mins = ws.settings.security.lock_after_idle_minutes;
            ws.notify(NoticeLevel::Info, format!("Locked {} after {mins} minutes without use", folders_words(&locked)));
            changed = true;
        }
    }
    changed
}

const DRAWING_SAVE_WAIT: Duration = Duration::from_secs(5);

fn lock_when_saved(ws: &mut Workspace) -> bool {
    let waiting = std::mem::take(&mut ws.features.secure.lock_waiting);
    let mut changed = false;
    for (folder, since) in waiting {
        if ws.features.canvas.unsaved_in(&folder) {
            if since.elapsed() < DRAWING_SAVE_WAIT {
                ws.features.secure.lock_waiting.push((folder, since));
            } else {
                ws.notify(
                    NoticeLevel::Warn,
                    format!(
                        "{folder}/ stays unlocked: a drawing in it has edits that couldn't be saved, or changed elsewhere and waits for you to choose what to keep."
                    ),
                );
                ws.features.secure.idle_retry = Some(Instant::now() + Duration::from_mins(1));
                changed = true;
            }
        } else if ws.lock_folder_now(&folder).is_some() {
            ws.notify(NoticeLevel::Info, format!("Locked {folder}/"));
            changed = true;
        }
    }
    changed
}

fn folders_words(f: &[String]) -> String {
    f.iter().map(|f| format!("{f}/")).collect::<Vec<_>>().join(", ")
}

pub(crate) fn last_activity(ws: &Workspace) -> Option<Instant> {
    let typed = ws.docs.iter().filter_map(Document::last_edit).max();
    ws.features.secure.last_input.into_iter().chain(typed).max()
}

fn idle_deadline(ws: &Workspace) -> Option<Instant> {
    let mins = ws.settings.security.lock_after_idle_minutes;
    if mins == 0 || ws.vault.as_ref().is_none_or(|v| v.keys().is_empty()) {
        return None;
    }
    let typed = ws.docs.iter().filter_map(Document::last_edit).max();
    let last = ws.features.secure.last_input.into_iter().chain(typed).max()?;
    let at = last + Duration::from_secs(u64::from(mins) * 60);
    Some(ws.features.secure.idle_retry.map_or(at, |r| r.max(at)))
}

fn finished(ws: &mut Workspace, done: Done) {
    match done {
        Done::Locked { folder, recovery, remember, conflicts } => {
            if let Some(v) = ws.vault.clone() {
                for p in v.locked_notes(&folder) {
                    ws.index.remove(p);
                }
                forget_derived(ws, &folder);
                if remember
                    && let Some((_, key)) = v.keys().get(&folder)
                    && let Err(e) = ws.remember_key(&folder, &key)
                {
                    ws.notify(NoticeLevel::Warn, e);
                }
            }
            if let Some(rk) = recovery {
                ws.features.secure.recovery = Some((folder.clone(), rk.into()));
                ws.request_ui(UiRequest::Feature(Command::LockFolder));
            }
            ws.rebuild_locked_index();
            ws.notify(NoticeLevel::Info, format!("{folder}/ is locked: its notes are encrypted on disk"));
            if conflicts > 0
                && let Some(left) = ws.vault.as_ref().and_then(|v| lock::plain_left(v).into_iter().find(|l| l.folder == folder))
            {
                plain_left_notice(ws, &left);
            }
        }
        Done::KeyReady { .. } => {}
        Done::Rekeyed { folder, recovery, remembered } => {
            if remembered {
                ws.remember_new_key(&folder);
            }
            ws.notify(
                NoticeLevel::Info,
                format!("{folder}/ has a new key and passphrase: every file was encrypted again. Old copies of its key file and the old recovery key no longer open it."),
            );
            if let Some(rk) = recovery {
                ws.features.secure.recovery = Some((folder, rk.into()));
                ws.request_ui(UiRequest::Feature(Command::ChangeFolderPassphrase));
            }
            ws.rebuild_locked_index();
            ws.recheck_locked_docs();
        }
        Done::Unlocked { folder, id } => {
            if let Some(root) = ws.vault_root() {
                let store = crate::secrets::store();
                if let Err(e) = store.delete(&keychain_name(root, &id)) {
                    let why = format!("The old key of {folder}/ is still in the {}: {e}", store.kind());
                    ws.notify(NoticeLevel::Warn, why);
                }
            }
            ws.reload_index();
            ws.rebuild_locked_index();
            ws.notify(NoticeLevel::Info, format!("{folder}/ is an ordinary folder again (the encrypted files are in the trash)"));
        }
        Done::Failed { folder, error, recovery, what } => {
            ws.rebuild_locked_index();
            ws.recheck_locked_docs();
            ws.notify(NoticeLevel::Error, failed_text(&folder, &error, recovery.is_some(), what));
            if let Some(rk) = recovery {
                ws.features.secure.recovery = Some((folder, rk.into()));
                ws.request_ui(UiRequest::Feature(Command::LockFolder));
            }
        }
    }
}

fn failed_text(folder: &str, error: &str, key_shown: bool, what: Conversion) -> String {
    match what {
        Conversion::Lock => {
            let key = if key_shown {
                "Its recovery key is shown now: store it."
            } else {
                "To see its recovery key, use “Show a locked folder's recovery key…”."
            };
            format!(
                "Locking {folder}/ stopped: {error}. No plain file was removed before its encrypted copy was checked. \
                 Run “Lock a folder…” on it again to finish. {key}"
            )
        }
        Conversion::UnlockForGood => format!(
            "Decrypting {folder}/ stopped: {error}. Every note in it still opens, and it opens with its passphrase as before. \
             Run “Stop locking a folder…” on it again to finish; until then, notes in it can't be saved after Quire restarts."
        ),
        Conversion::ChangeKey { begun: false } => format!(
            "Changing the key of {folder}/ stopped before anything changed: {error}. Its passphrase and recovery key are as before."
        ),
        Conversion::ChangeKey { begun: true } => format!(
            "Changing the key of {folder}/ stopped: {error}. Every note in it still opens, but only with the new passphrase you chose \
             and the new recovery key (shown when the change began; with the new passphrase, “Show a locked folder's recovery key…” \
             shows it again); the old passphrase and recovery key no longer open it. \
             To finish, run “Change a locked folder's passphrase…” with “Also change the folder's key”, giving the new passphrase as the current one."
        ),
    }
}

fn plain_left_notice(ws: &mut Workspace, left: &lock::PlainLeft) {
    let s = |n: usize| if n == 1 { "" } else { "s" };
    if !left.files.is_empty() {
        let n = left.files.len();
        ws.notify(
            NoticeLevel::Warn,
            format!(
                "{}/ is locked but holds {n} file{} that aren't encrypted. Run “Lock a folder” on it again to encrypt them.",
                left.folder,
                s(n)
            ),
        );
    }
    if !left.conflicts.is_empty() {
        let n = left.conflicts.len();
        let first = left.conflicts[0].file_name();
        ws.notify(
            NoticeLevel::Warn,
            format!(
                "{}/ has {n} plain file{} next to its encrypted version ({first}). Quire shows the encrypted one and never saves over either. \
                 Run “Lock a folder…” on it again: that finishes a lock that was interrupted. Plain files that still differ can then be kept \
                 as well (“Keep both” encrypts them under a new name).",
                left.folder,
                s(n)
            ),
        );
    }
}

pub(crate) fn forget_derived(ws: &mut Workspace, folder: &str) {
    if let Some(agent) = ws.agent.clone() {
        let n = agent.forget_suggestions_under(folder);
        if n > 0 {
            ws.notify(NoticeLevel::Info, format!("Removed {n} agent suggestion{} about notes in {folder}/", if n == 1 { "" } else { "s" }));
        }
    }
    ws.index.purge_cache();
    let left = ws.vault_root().map_or_default(clear_caches);
    if let Some(first) = left.first() {
        let why = format!(
            "Quire couldn't delete {}, which may hold text of the notes in {folder}/ from before it was locked. Delete it yourself; Quire makes it again when needed.",
            first.display()
        );
        ws.notify(NoticeLevel::Warn, why);
    }
}

pub(crate) fn refuse_while_converting(ws: &Workspace) -> Result<(), String> {
    match &ws.features.secure.job {
        Some(j) => Err(format!("{} Wait for it to finish before you open something else.", j.label)),
        None => Ok(()),
    }
}

pub fn clear_caches(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let cache = root.join(".quire").join("cache");
    let mut left = Vec::new();
    let mut note = |path: std::path::PathBuf, removed: std::io::Result<()>| {
        if removed.is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound) {
            left.push(path);
        }
    };
    for dir in ["served", "claims", "contradict", "pdf-text", "ocr"] {
        let path = cache.join(dir);
        let removed = std::fs::remove_dir_all(&path);
        note(path, removed);
    }
    for e in std::fs::read_dir(cache.join("index")).into_iter().flatten().flatten() {
        if e.file_name() != "writer.lock" {
            note(e.path(), std::fs::remove_file(e.path()));
        }
    }
    for e in std::fs::read_dir(&cache).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let f16 = std::path::Path::new(&name).extension().is_some_and(|e| e.eq_ignore_ascii_case("f16"));
        if name == "embeddings.bin" || name == "stale.json" || (name.starts_with("vectors-") && f16) {
            note(e.path(), std::fs::remove_file(e.path()));
        }
    }
    left
}

pub(crate) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    let busy = ws.features.secure.job.is_some()
        || ws.features.secure.building.is_some()
        || ws.features.secure.opening.is_some()
        || !ws.features.secure.lock_waiting.is_empty();
    let poll = busy.then(|| Instant::now() + Duration::from_millis(100));
    poll.into_iter().chain(idle_deadline(ws)).min()
}

pub(crate) fn run(ws: &mut Workspace, cmd: Command) -> Option<UiRequest> {
    match cmd {
        Command::LockNow => {
            let locked = ws.lock_all_now();
            let waiting: Vec<String> = ws.features.secure.lock_waiting.iter().map(|(f, _)| f.clone()).collect();
            let text = if !waiting.is_empty() {
                format!("Saving drawings, then locking {}", folders_words(&waiting))
            } else if locked.is_empty() {
                "No folder is unlocked".to_string()
            } else {
                format!("Locked {}", folders_words(&locked))
            };
            ws.notify(NoticeLevel::Info, text);
            None
        }
        Command::AgentConnections => {
            ws.features.secure.show_connections = true;
            Some(UiRequest::Feature(Command::AgentConnections))
        }
        _ => Some(UiRequest::Feature(cmd)),
    }
}

pub(crate) const fn available(ws: &Workspace, cmd: Command) -> bool {
    match cmd {
        Command::AgentConnections => ws.agent.is_some(),
        _ => ws.vault.is_some(),
    }
}

pub(crate) fn vault_event(ws: &mut Workspace, ev: &VaultEvent) {
    let Some(vault) = ws.vault.clone() else { return };
    if let Some(job) = &ws.features.secure.job
        && (lock::LockedFolder { path: job.folder.clone(), unlocking: false }).contains(ev.path().as_str())
    {
        return;
    }
    match ev {
        VaultEvent::AttachmentChanged(p) => {
            if lock::is_key_file(p.as_str()) {
                let folder = p.folder().to_string();
                let new = !vault.known_locked().contains(&folder);
                let stale =
                    vault.keys().get(&folder).is_some_and(|(_, k)| vault.key_file(&folder).is_ok_and(|(_, kf)| kf.check_key(&k).is_err()));
                if stale {
                    key_changed_elsewhere(ws, &folder);
                }
                if vault.note_locked_folder(&folder).is_ok() && new {
                    forget_derived(ws, &folder);
                }
                for n in vault.locked_notes(&folder) {
                    ws.index.remove(n);
                }
                ws.rebuild_locked_index();
                return;
            }
            let Some(plain) = lock::plain_name(p) else { return };
            let Some(f) = vault.locked_folder(&plain) else { return };
            if !vault.keys().is_unlocked(&f.path) || !plain.is_markdown() {
                return;
            }
            if let Ok(content) = vault.read(&plain) {
                if !ws.docs.iter().any(|d| d.path.as_ref() == Some(&plain) && d.matches_disk(&content)) {
                    ws.history.keep(&vault, &plain, &content, crate::history_ops::now_ms(), true);
                }
                ws.absorb_external_change(&plain, &content);
                let st = &mut ws.features.secure;
                if let Some(ix) = st.locked_index.as_mut() {
                    ix.upsert(plain.clone(), &content);
                    ix.refresh();
                    st.locked_version += 1;
                }
                st.indexed.remove(&plain);
            }
        }
        VaultEvent::AttachmentRemoved(p) => {
            let folder = p.folder();
            if lock::is_key_file(p.as_str())
                && ws.features.secure.job.is_none()
                && vault.locked_folders().iter().any(|f| f.folder.path == folder && f.key_missing)
            {
                ws.notify(NoticeLevel::Warn, key_missing_text(folder));
            }
            if let Some(plain) = lock::plain_name(p) {
                let st = &mut ws.features.secure;
                if let Some(ix) = st.locked_index.as_mut() {
                    ix.remove(&plain);
                    st.locked_version += 1;
                }
            }
        }
        VaultEvent::Changed(_) | VaultEvent::Removed(_) => {}
    }
}

fn key_changed_elsewhere(ws: &mut Workspace, folder: &str) {
    let Some(vault) = ws.vault.clone() else { return };
    if let (Some(root), Ok((_, kf))) = (ws.vault_root().map(std::path::Path::to_path_buf), vault.key_file(folder))
        && let Some(hex) = crate::secrets::store().get(&keychain_name(&root, &kf.folder_id)).map(lock::zeroize::Zeroizing::new)
        && let Some(key) = FolderKey::from_hex(&hex)
        && vault.unlock_with_key(folder, key).is_ok()
    {
        ws.notify(NoticeLevel::Info, format!("{folder}/ got a new key elsewhere; the key this computer keeps opens it."));
        return;
    }
    let clean: Vec<_> = ws.docs_in(folder).into_iter().filter(|id| ws.doc(*id).is_some_and(|d| !d.is_dirty())).collect();
    for id in clean {
        ws.close(id);
    }
    vault.lock_folder_now(folder);
    ws.forget_unlocked_text();
    ws.rebuild_locked_index();
    ws.notify(
        NoticeLevel::Warn,
        format!(
            "{folder}/ got a new key elsewhere (another device or the command line). Unlock it again with its current passphrase; \
             edits not saved yet stay open until then."
        ),
    );
}

pub(crate) fn vault_opened(ws: &mut Workspace) {
    ws.features.secure = SecureState::default();
    if !ws.deferred_start {
        start_pass(ws);
    }
}

pub(crate) fn start_pass(ws: &mut Workspace) {
    let Some(vault) = ws.vault.clone() else { return };
    let local = ws.vault_root().and_then(local_record);
    let (tx, rx) = bounded(1);
    std::thread::Builder::new()
        .name("quire-lock-scan".into())
        .spawn(move || {
            let listing = vault.storage().list().unwrap_or_default();
            vault.remember_locked_folders_in(local.as_deref(), &listing);
            let states = vault.locked_folders_in(&listing);
            let left = if states.is_empty() { Vec::new() } else { lock::plain_left_in(&vault, &listing) };
            crate::dropped::unheard(tx.send(Opened { states, left }));
        })
        .expect("the system starts a thread");
    ws.features.secure.opening = Some(rx);
}

fn opened(ws: &mut Workspace, o: &Opened) {
    let Some(vault) = ws.vault.clone() else { return };
    if o.states.is_empty() {
        return;
    }
    if let Some(root) = ws.vault_root().map(std::path::Path::to_path_buf) {
        let store = crate::secrets::store();
        for f in o.states.iter().filter(|f| !f.unlocked) {
            let Ok((_, kf)) = vault.key_file(&f.folder.path) else { continue };
            if let Some(hex) = store.get(&keychain_name(&root, &kf.folder_id)).map(lock::zeroize::Zeroizing::new)
                && let Some(key) = FolderKey::from_hex(&hex)
                && vault.unlock_with_key(&f.folder.path, key).is_err()
            {
                ws.notify(NoticeLevel::Warn, format!("The key this computer kept for {}/ no longer opens it.", f.folder.path));
            }
        }
    }
    for f in o.states.iter().filter(|f| f.key_missing) {
        let unlocking = vault.storage().exists(&NotePath::join(&f.folder.path, lock::UNLOCKING_FILE));
        let text = if unlocking { unlock_unfinished_text(&f.folder.path) } else { key_missing_text(&f.folder.path) };
        ws.notify(NoticeLevel::Warn, text);
    }
    for left in &o.left {
        plain_left_notice(ws, left);
    }
    if !vault.keys().is_empty() {
        ws.rebuild_locked_index();
    }
}

pub(crate) fn status(ws: &Workspace, out: &mut Vec<StatusItem>) {
    if let Some(j) = &ws.features.secure.job {
        out.push(StatusItem {
            owner: crate::commands::Owner::Secure,
            text: j.label.clone(),
            tooltip: "Encrypting or decrypting a folder. Quire keeps working meanwhile.".into(),
            command: None,
            warn: false,
        });
    }
    let unlocked = ws.vault.as_ref().map_or_default(|v| v.keys().unlocked());
    if !unlocked.is_empty() {
        out.push(StatusItem {
            owner: crate::commands::Owner::Secure,
            text: format!("🔓 {}", folders_words(&unlocked)),
            tooltip: "Unlocked locked folders. Click to lock them now.".into(),
            command: Some(Command::LockNow),
            warn: false,
        });
    }
}

mod overlay;

#[cfg(test)]
mod tests;
