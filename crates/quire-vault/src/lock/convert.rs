// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::format::{FolderId, FolderKey, Kdf, KeyFile, Kind};
use super::{KEY_FILE, LockedFolder, UNLOCKING_FILE, is_encrypted_name, is_key_file, plain_name, stored};
use crate::locked::damaged;
use crate::{NotePath, Result, Vault, VaultError};

#[derive(Clone, Default, PartialEq, Eq)]
pub struct ConvertReport {
    pub files: usize,
    pub history: usize,
    pub recovery_key: Option<String>,
    pub conflicts: Vec<NotePath>,
}

impl std::fmt::Debug for ConvertReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConvertReport")
            .field("files", &self.files)
            .field("history", &self.history)
            .field("recovery_key", &self.recovery_key.as_ref().map(|_| "<hidden>"))
            .field("conflicts", &self.conflicts)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlainLeft {
    pub folder: String,
    pub files: Vec<NotePath>,
    pub conflicts: Vec<NotePath>,
}

pub fn refuse_to_lock(vault: &Vault, folder: &str) -> Option<String> {
    let folder = folder.trim().trim_matches('/');
    if folder.is_empty() {
        return Some("The whole vault can't be locked; choose a folder.".into());
    }
    if !quire_base::path::Rule::VaultFolder.accepts(folder) {
        return Some(format!("{folder}/ is a hidden or app folder."));
    }
    let tpl = vault.config.templates_folder.trim_matches('/');
    if folder.eq_ignore_ascii_case(tpl) || folder.to_lowercase().starts_with(&format!("{}/", tpl.to_lowercase())) {
        return Some("The templates folder can't be locked (templates are read to make new notes).".into());
    }
    let all = vault.storage().list().unwrap_or_default();
    let inside = LockedFolder { path: folder.to_string(), unlocking: false };
    for f in super::folders_in(&all) {
        if f.path == folder {
            return None;
        }
        if f.contains(folder) {
            return Some(format!("{folder}/ is inside the locked folder {}/.", f.path));
        }
        if inside.contains(&f.path) {
            return Some(format!("{folder}/ contains the locked folder {}/.", f.path));
        }
    }
    if all.iter().any(|p| inside.contains(p.as_str()) && p.file_name().starts_with("quire-lock") && !is_key_file(p.as_str())) {
        return Some(format!("{folder}/ holds a copy of a locked folder's key file; resolve it first."));
    }
    None
}

fn stored_files(vault: &Vault, folder: &str) -> Result<Vec<NotePath>> {
    let f = LockedFolder { path: folder.to_string(), unlocking: false };
    Ok(vault.storage().list()?.into_iter().filter(|p| f.contains(p.as_str())).collect())
}

const PASSES_BEFORE_A_KEY_CHANGE_GIVES_UP: usize = 3;
const WRITES_TRIED_WHILE_A_SAVE_RACES: usize = 2;

fn journal_path(id: FolderId) -> NotePath {
    NotePath::new(format!(".quire/lock/{}.json", id.to_hex()))
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Journal {
    format: u32,
    folder: String,
    #[serde(rename = "files")]
    tags_by_plain_path: std::collections::BTreeMap<String, String>,
}

impl Journal {
    fn load(vault: &Vault, id: FolderId, folder: &str) -> Self {
        vault
            .storage()
            .read(&journal_path(id))
            .ok()
            .and_then(|t| serde_json::from_str::<Self>(&t).ok())
            .filter(|j| j.folder == folder)
            .unwrap_or_else(|| Self { format: 1, folder: folder.to_string(), tags_by_plain_path: std::collections::BTreeMap::new() })
    }

    fn save(&self, vault: &Vault, id: FolderId) -> Result<()> {
        let text = serde_json::to_string(self).unwrap_or_else(|_| unreachable!("plain data serializes"));
        vault.storage().write_atomic(&journal_path(id), &text)
    }
}

pub fn begin_lock(vault: &Vault, folder: &str, passphrase: Option<&str>, kdf: Kdf, now_ms: i64) -> Result<Option<String>> {
    let folder = folder.trim().trim_matches('/').to_string();
    if let Some(why) = refuse_to_lock(vault, &folder) {
        return Err(VaultError::InvalidName(why));
    }
    if vault.storage().exists(&NotePath::join(&folder, UNLOCKING_FILE)) {
        return Err(VaultError::InvalidName(format!("{folder}/ is being unlocked for good; finish that first.")));
    }
    if vault.known_locked().contains(&folder) && vault.key_file(&folder).is_err() {
        return Err(VaultError::Locked(format!(
            "{folder} (its key file {KEY_FILE} is missing: restore it, or unlock with the recovery key to make a new one)"
        )));
    }
    vault.check_locked_records_are_readable()?;
    let key_path = NotePath::join(&folder, KEY_FILE);
    if vault.storage().exists(&key_path) {
        #[expect(clippy::let_underscore_must_use, reason = "already locked: its key file keeps it locked; the record only backs that up")]
        let _ = vault.note_locked_folder(&folder);
        return Ok(None);
    }
    let pass = passphrase.ok_or_else(|| VaultError::Locked(folder.clone()))?;
    let id = FolderId::generate().map_err(|e| damaged(&key_path, &e))?;
    let key = FolderKey::generate().map_err(|e| damaged(&key_path, &e))?;
    let kf = KeyFile::new(id, &key, pass, kdf, now_ms).map_err(|e| damaged(&key_path, &e))?;
    vault.storage().write_atomic(&key_path, &kf.to_json())?;
    let (_, stored) = vault.key_file(&folder)?;
    let again = stored.unwrap_key(pass).map_err(|e| damaged(&key_path, &e))?;
    stored.check_key(&again).map_err(|e| damaged(&key_path, &e))?;
    vault.keys().insert(&folder, id, key.clone());
    vault.note_locked_folder(&folder)?;
    Ok(Some(key.recovery_key()))
}

pub fn lock_folder(vault: &Vault, folder: &str, passphrase: Option<&str>, kdf: Kdf, now_ms: i64) -> Result<ConvertReport> {
    let folder = folder.trim().trim_matches('/').to_string();
    let mut report = ConvertReport { recovery_key: begin_lock(vault, &folder, passphrase, kdf, now_ms)?, ..ConvertReport::default() };
    let key_path = NotePath::join(&folder, KEY_FILE);
    let (_, kf) = vault.key_file(&folder)?;
    let id = kf.id().map_err(|e| damaged(&key_path, &e))?;
    let key = match (vault.keys().get(&folder), passphrase) {
        (Some((_, k)), _) => {
            kf.check_key(&k).map_err(|e| damaged(&key_path, &e))?;
            k
        }
        (None, Some(p)) => vault.unlock(&folder, p)?,
        (None, None) => return Err(VaultError::Locked(folder)),
    };
    let sealed = seal_plain_files(vault, &folder, id, &key, &mut report)?;
    remove_sealed_plain_files(vault, &key, &sealed, &mut report)?;
    if vault.storage().exists(&journal_path(id)) {
        vault.storage().remove(&journal_path(id))?;
    }
    report.history += rehome_all_history(vault, &folder)?;
    report.conflicts.sort();
    report.conflicts.dedup();
    Ok(report)
}

struct PlainFileSealed {
    plain: NotePath,
    tag: String,
}

fn seal_plain_files(
    vault: &Vault,
    folder: &str,
    id: FolderId,
    key: &FolderKey,
    report: &mut ConvertReport,
) -> Result<Vec<PlainFileSealed>> {
    let mut journal = Journal::load(vault, id, folder);
    let plain: Vec<NotePath> =
        stored_files(vault, folder)?.into_iter().filter(|p| !is_encrypted_name(p.as_str()) && !is_key_file(p.as_str())).collect();
    let mut verified = Vec::with_capacity(plain.len());
    for p in plain {
        let bytes = match vault.storage().read_bytes(&p) {
            Ok(b) => b,
            Err(VaultError::NotFound(_)) => continue,
            Err(e) => return Err(e),
        };
        let tag = key.tag(&bytes);
        let enc = stored(&p);
        let existing = match vault.storage().read_bytes(&enc) {
            Ok(b) => Some(b),
            Err(VaultError::NotFound(_)) => None,
            Err(e) => return Err(e),
        };
        let is_the_original_this_device_sealed = journal.tags_by_plain_path.get(p.as_str()) == Some(&tag);
        match existing.as_ref().map(|b| vault.open_sealed(folder, Kind::File, id, key, b)) {
            Some(Ok(sealed_text)) if sealed_text == bytes => {}
            Some(Ok(_newer_edit_from_another_device)) if is_the_original_this_device_sealed => {}
            Some(_) if !is_the_original_this_device_sealed => {
                report.conflicts.push(p);
                continue;
            }
            None | Some(_) => {
                journal.tags_by_plain_path.insert(p.as_str().to_string(), tag.clone());
                journal.save(vault, id)?;
                let sealed = key.seal(Kind::File, id, &bytes).map_err(|e| damaged(&enc, &e))?;
                let a_newer_save_landed = !vault.storage().write_bytes_if(&enc, &|cur| cur == existing.as_deref(), &sealed)?;
                if a_newer_save_landed {
                    if vault.storage().exists(&p) {
                        report.conflicts.push(p);
                    }
                    continue;
                }
                let back = vault.storage().read_bytes(&enc)?;
                if key.open(Kind::File, id, &back).map_err(|e| damaged(&enc, &e))? != bytes {
                    return Err(VaultError::Damaged {
                        path: enc.to_string(),
                        reason: "the encrypted copy didn't read back the same".into(),
                    });
                }
            }
        }
        verified.push(PlainFileSealed { plain: p, tag });
        report.files += 1;
    }
    Ok(verified)
}

fn remove_sealed_plain_files(vault: &Vault, key: &FolderKey, sealed: &[PlainFileSealed], report: &mut ConvertReport) -> Result<()> {
    for PlainFileSealed { plain, tag } in sealed {
        match vault.storage().read_bytes(plain) {
            Ok(now) if key.tag(&now) == *tag => vault.storage().remove(plain)?,
            Ok(_changed_since) => report.conflicts.push(plain.clone()),
            Err(VaultError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn keep_both(vault: &Vault, folder: &str) -> Result<Vec<NotePath>> {
    let folder = folder.trim().trim_matches('/').to_string();
    let f = vault.locked_folder(&NotePath::join(&folder, "x")).filter(|f| f.path == folder && !f.unlocking);
    let f = f.ok_or_else(|| VaultError::InvalidName(format!("{folder}/ isn't a locked folder")))?;
    if !vault.keys().is_unlocked(&folder) {
        return Err(VaultError::Locked(folder));
    }
    let mut out = Vec::new();
    let conflicts = plain_left(vault).into_iter().filter(|l| l.folder == folder).flat_map(|l| l.conflicts).collect::<Vec<_>>();
    for p in conflicts {
        let bytes = vault.storage().read_bytes(&p)?;
        let the_encrypted_copy_says_the_same = vault.read_file(&p).is_ok_and(|enc| enc == bytes);
        if the_encrypted_copy_says_the_same {
            if vault.storage().read_bytes(&p).is_ok_and(|now| now == bytes) {
                vault.storage().remove(&p)?;
            }
            continue;
        }
        let to = copy_name(vault, &p, "plain copy");
        vault.write_locked(&f, &to, &bytes)?;
        if vault.read_file(&to)? != bytes {
            return Err(VaultError::Damaged { path: to.to_string(), reason: "the encrypted copy didn't read back the same".into() });
        }
        if vault.storage().read_bytes(&p).is_ok_and(|now| now == bytes) {
            vault.storage().remove(&p)?;
        }
        out.push(to);
    }
    Ok(out)
}

fn rehome_all_history(vault: &Vault, folder: &str) -> Result<usize> {
    let notes_there_now = vault.locked_notes(folder);
    let notes_with_history = vault.history_paths_under(folder)?;
    notes_there_now.iter().chain(&notes_with_history).map(|note| vault.rehome_history(note, note)).sum()
}

pub fn unlock_folder_permanently(vault: &Vault, folder: &str, passphrase: Option<&str>) -> Result<ConvertReport> {
    let folder = folder.trim().trim_matches('/').to_string();
    vault.check_locked_records_are_readable()?;
    let (f, kf) = vault.key_file(&folder)?;
    let id = kf.id().map_err(|e| damaged(&f.key_file(), &e))?;
    let key = match (vault.keys().get(&folder), passphrase) {
        (Some((_, k)), _) => k,
        (None, Some(p)) => vault.unlock(&folder, p)?,
        (None, None) => return Err(VaultError::Locked(folder)),
    };
    kf.check_key(&key).map_err(|e| damaged(&f.key_file(), &e))?;
    let _converting = vault.converting(&folder);
    let unlocking = NotePath::join(&folder, UNLOCKING_FILE);
    if !f.unlocking {
        vault.storage().rename(&NotePath::join(&folder, KEY_FILE), &unlocking)?;
    }
    let mut report = ConvertReport::default();
    report.history += rehome_all_history(vault, &folder)?;
    let encrypted: Vec<NotePath> = stored_files(vault, &folder)?.into_iter().filter(|p| is_encrypted_name(p.as_str())).collect();
    for enc in &encrypted {
        let Some(plain) = plain_name(enc) else { continue };
        let data = match vault.storage().read_bytes(enc) {
            Ok(d) => d,
            Err(VaultError::NotFound(_)) => continue,
            Err(e) => return Err(e),
        };
        let bytes = vault.open_sealed(&folder, Kind::File, id, &key, &data).map_err(|e| damaged(enc, &e))?;
        let mut written = None;
        for _ in 0..WRITES_TRIED_WHILE_A_SAVE_RACES {
            let target = match vault.storage().read_bytes(&plain) {
                Ok(now) if now == bytes => break,
                Ok(_) => copy_name(vault, &plain, "encrypted copy"),
                Err(VaultError::NotFound(_)) => plain.clone(),
                Err(e) => return Err(e),
            };
            if vault.storage().write_bytes_if(&target, &|cur| cur.is_none(), &bytes)? {
                written = Some(target);
                break;
            }
        }
        let Some(target) = written else {
            if vault.storage().read_bytes(&plain).is_ok_and(|now| now == bytes) {
                continue;
            }
            return Err(VaultError::InvalidName(format!("{plain} kept changing while it was decrypted; run it again to finish.")));
        };
        if vault.storage().read_bytes(&target)? != bytes {
            return Err(VaultError::Damaged { path: target.to_string(), reason: "the plain copy didn't read back the same".into() });
        }
        if target != plain {
            report.conflicts.push(target);
        }
        report.files += 1;
    }
    for enc in &encrypted {
        if plain_name(enc).is_some_and(|p| vault.storage().exists(&p)) && vault.storage().exists(enc) {
            vault.storage().trash(enc)?;
        }
    }
    vault.storage().trash(&unlocking)?;
    vault.forget_locked_folder(&folder);
    vault.keys().remove(&folder);
    Ok(report)
}

pub fn change_key(vault: &Vault, folder: &str, passphrase: &str, now_ms: i64) -> Result<ConvertReport> {
    let recovery = begin_change_key(vault, folder, passphrase, now_ms)?;
    let mut report = finish_change_key(vault, folder)?;
    report.recovery_key = Some(recovery);
    Ok(report)
}

pub fn begin_change_key(vault: &Vault, folder: &str, passphrase: &str, now_ms: i64) -> Result<String> {
    let folder = folder.trim().trim_matches('/').to_string();
    let (f, kf) = vault.key_file(&folder)?;
    if f.unlocking {
        return Err(VaultError::InvalidName(format!("{folder}/ is being unlocked for good; finish that first.")));
    }
    let key_path = f.key_file();
    let id = kf.id().map_err(|e| damaged(&key_path, &e))?;
    let (_, current) = vault.keys().get(&folder).ok_or_else(|| VaultError::Locked(folder.clone()))?;
    kf.check_key(&current).map_err(|e| damaged(&key_path, &e))?;
    let next = if kf.rotating {
        vault.keys().previous(&folder).ok_or_else(|| VaultError::Locked(folder.clone()))?;
        if passphrase.is_empty() || kf.unwrap_key(passphrase).is_ok() {
            return Ok(current.recovery_key());
        }
        let mut next = kf.clone();
        next.rewrap(&current, passphrase).map_err(|e| damaged(&key_path, &e))?;
        next
    } else {
        if let Some(prev) = vault.keys().previous(&folder) {
            bring_to_key(vault, &folder, id, &prev, &current).map_err(|e| why_a_new_key_change_did_not_start(&folder, &e))?;
        }
        let new = FolderKey::generate().map_err(|e| damaged(&key_path, &e))?;
        let mut next = KeyFile::new(id, &new, passphrase, kf.kdf, now_ms).map_err(|e| damaged(&key_path, &e))?;
        next.created = kf.created;
        next.other.clone_from(&kf.other);
        next.set_previous(&new, &current).map_err(|e| damaged(&key_path, &e))?;
        next.rotating = true;
        next
    };
    let as_read = kf.to_json();
    let still_as_read =
        |cur: Option<&[u8]>| cur.is_some_and(|c| KeyFile::parse(&String::from_utf8_lossy(c)).is_ok_and(|k| k.to_json() == as_read));
    if !vault.storage().write_bytes_if(&key_path, &still_as_read, next.to_json().as_bytes())? {
        return Err(VaultError::InvalidName(format!("{folder}/'s key file changed meanwhile (another device?); try again.")));
    }
    let (_, stored_kf) = vault.key_file(&folder)?;
    let again = stored_kf.unwrap_key(passphrase).map_err(|e| damaged(&key_path, &e))?;
    stored_kf.check_key(&again).map_err(|e| damaged(&key_path, &e))?;
    if !kf.rotating {
        vault.keys().insert(&folder, id, again.clone());
        vault.keys().set_previous(&folder, Some(current));
    }
    #[expect(
        clippy::let_underscore_must_use,
        reason = "the record only backs up the key file, which is written and read back; an error here must not report a lock or key change that happened as failed"
    )]
    let _ = vault.note_locked_folder(&folder);
    Ok(again.recovery_key())
}

pub fn finish_change_key(vault: &Vault, folder: &str) -> Result<ConvertReport> {
    let folder = folder.trim().trim_matches('/').to_string();
    let (f, kf) = vault.key_file(&folder)?;
    let key_path = f.key_file();
    let id = kf.id().map_err(|e| damaged(&key_path, &e))?;
    let (_, new) = vault.keys().get(&folder).ok_or_else(|| VaultError::Locked(folder.clone()))?;
    kf.check_key(&new).map_err(|e| damaged(&key_path, &e))?;
    let mut report = ConvertReport::default();
    if !kf.rotating {
        return Ok(report);
    }
    let old = vault.keys().previous(&folder).ok_or_else(|| VaultError::Locked(folder.clone()))?;
    let (files, history) = bring_to_key(vault, &folder, id, &old, &new)?;
    report.files += files;
    report.history += history;
    let before = vault.storage().read_bytes(&key_path)?;
    let mut done = KeyFile::parse(&crate::storage::decode(&before)).map_err(|e| damaged(&key_path, &e))?;
    let another_device_changed_it = done.check_key(&new).is_err() || !done.rotating;
    if another_device_changed_it {
        return Err(VaultError::InvalidName(format!(
            "{folder}/'s key file changed while its key was being changed (another device?); unlock it again and check its key."
        )));
    }
    done.rotating = false;
    if !vault.storage().write_bytes_if(&key_path, &|cur| cur == Some(before.as_slice()), done.to_json().as_bytes())? {
        return Err(VaultError::InvalidName(format!(
            "{folder}/'s key file changed while its key was being changed (another device?); run it again to finish."
        )));
    }
    #[expect(
        clippy::let_underscore_must_use,
        reason = "the record only backs up the key file, which is written and read back; an error here must not report a lock or key change that happened as failed"
    )]
    let _ = vault.note_locked_folder(&folder);
    Ok(report)
}

fn why_a_new_key_change_did_not_start(folder: &str, e: &VaultError) -> VaultError {
    let unchanged = "The folder's key, passphrase and recovery key were not changed. Files that were still under the key from before \
                     the last key change may already have been encrypted again with the current key; they read the same.";
    VaultError::InvalidName(match e {
        VaultError::Damaged { path, reason } => format!(
            "{path} opens with neither the current key of {folder}/ nor its previous one ({reason}), so its key wasn't changed. \
             {unchanged} Restore that file from version history or from another device, or move it out of the folder, then change \
             the key again."
        ),
        e => format!("{folder}/'s key wasn't changed: {e}. {unchanged} Run the key change again."),
    })
}

fn bring_to_key(vault: &Vault, folder: &str, id: FolderId, old: &FolderKey, new: &FolderKey) -> Result<(usize, usize)> {
    let mut files = 0;
    let mut passes = 0;
    loop {
        files += reseal_files(vault, folder, id, old, new)?;
        let not_under_the_new_key = stored_files(vault, folder)?
            .into_iter()
            .filter(|p| is_encrypted_name(p.as_str()))
            .filter(|p| match vault.storage().read_bytes(p) {
                Ok(d) => new.open(Kind::File, id, &d).is_err(),
                Err(VaultError::NotFound(_)) => false,
                Err(_) => true,
            })
            .count();
        if not_under_the_new_key == 0 {
            break;
        }
        passes += 1;
        if passes == PASSES_BEFORE_A_KEY_CHANGE_GIVES_UP {
            return Err(VaultError::InvalidName(format!(
                "{not_under_the_new_key} file{} in {folder}/ kept changing or couldn't be read while its key was changed; run it again to finish",
                if not_under_the_new_key == 1 { "" } else { "s" }
            )));
        }
    }
    let mut notes = vault.locked_notes(folder);
    notes.extend(vault.history_paths_under(folder)?);
    notes.sort();
    notes.dedup();
    let mut history = 0;
    for note in notes {
        history += vault.reseal_history(&note, id, old, new)?;
    }
    Ok((files, history))
}

fn reseal_files(vault: &Vault, folder: &str, id: FolderId, old: &FolderKey, new: &FolderKey) -> Result<usize> {
    let mut n = 0;
    for enc in stored_files(vault, folder)?.into_iter().filter(|p| is_encrypted_name(p.as_str())) {
        let data = match vault.storage().read_bytes(&enc) {
            Ok(d) => d,
            Err(VaultError::NotFound(_)) => continue,
            Err(e) => return Err(e),
        };
        if new.open(Kind::File, id, &data).is_ok() {
            continue;
        }
        let plain = old.open(Kind::File, id, &data).map_err(|e| damaged(&enc, &e))?;
        let sealed = new.seal(Kind::File, id, &plain).map_err(|e| damaged(&enc, &e))?;
        if vault.storage().write_bytes_if(&enc, &|cur| cur == Some(data.as_slice()), &sealed)? {
            let back = match vault.storage().read_bytes(&enc) {
                Ok(b) => b,
                Err(VaultError::NotFound(_)) => continue,
                Err(e) => return Err(e),
            };
            if new.open(Kind::File, id, &back).ok() != Some(plain) {
                let no_save_replaced_it_since = back == sealed;
                if no_save_replaced_it_since {
                    return Err(VaultError::Damaged {
                        path: enc.to_string(),
                        reason: "the encrypted copy didn't read back the same".into(),
                    });
                }
                continue;
            }
            n += 1;
        }
    }
    Ok(n)
}

fn copy_name(vault: &Vault, p: &NotePath, what: &str) -> NotePath {
    let (stem, ext) = match p.file_name().rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (p.file_name().to_string(), String::new()),
    };
    let mut n = 1;
    loop {
        let name = if n == 1 { format!("{stem} ({what}){ext}") } else { format!("{stem} ({what} {n}){ext}") };
        let c = NotePath::join(p.folder(), &name);
        if !vault.storage().exists(&c) && !vault.storage().exists(&stored(&c)) {
            return c;
        }
        n += 1;
    }
}

pub fn plain_left(vault: &Vault) -> Vec<PlainLeft> {
    plain_left_in(vault, &vault.storage().list().unwrap_or_default())
}

pub fn plain_left_in(vault: &Vault, all: &[NotePath]) -> Vec<PlainLeft> {
    vault
        .locked_folders_in(all)
        .into_iter()
        .map(|s| s.folder)
        .filter(|f| !f.unlocking)
        .filter_map(|f| {
            let (mut files, mut conflicts) = (Vec::new(), Vec::new());
            for p in all.iter().filter(|p| f.contains(p.as_str()) && !is_encrypted_name(p.as_str()) && !is_key_file(p.as_str())) {
                if all.binary_search(&stored(p)).is_ok() || vault.storage().exists(&stored(p)) {
                    conflicts.push(p.clone());
                } else {
                    files.push(p.clone());
                }
            }
            (!files.is_empty() || !conflicts.is_empty()).then_some(PlainLeft { folder: f.path, files, conflicts })
        })
        .collect()
}

#[cfg(test)]
mod debug_tests {
    use super::ConvertReport;

    #[test]
    fn debug_leaves_the_recovery_key_out() {
        let r = ConvertReport { files: 2, recovery_key: Some("RK-SECRET-123".into()), ..Default::default() };
        let text = format!("{r:?}");
        assert!(text.contains("files: 2") && !text.contains("RK-SECRET-123"), "{text}");
    }
}
