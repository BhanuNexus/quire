// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::lock::{self, FolderKey, KeyFile, KeyRing, Kind, LockError, LockedFolder};
use crate::{NotePath, RenameReport, Result, Vault, VaultError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedFolderState {
    pub folder: LockedFolder,
    pub unlocked: bool,
    pub key_missing: bool,
}

const FILES_A_RECOVERY_KEY_IS_TRIED_ON: usize = 8;

pub(crate) fn damaged(path: &NotePath, e: &LockError) -> VaultError {
    VaultError::Damaged { path: path.to_string(), reason: e.to_string() }
}

impl Vault {
    pub const fn keys(&self) -> &KeyRing {
        &self.keys
    }

    #[must_use]
    pub fn without_keys(&self) -> Self {
        Self { keys: KeyRing::new(), ..self.clone() }
    }

    pub fn locked_folder(&self, p: &NotePath) -> Option<LockedFolder> {
        match lock::folder_of(self.storage.as_ref(), p.as_str()) {
            Some(f) if self.someone_else_renamed_the_key_file(&f) => Some(LockedFolder { path: f.path, unlocking: false }),
            Some(f) => Some(f),
            None => self.known.folder_of(p.as_str()).map(|path| LockedFolder { path, unlocking: false }),
        }
    }

    fn someone_else_renamed_the_key_file(&self, f: &LockedFolder) -> bool {
        f.unlocking && self.known.contains(&f.path) && !self.known.is_converting(&f.path)
    }

    pub fn locked_folders(&self) -> Vec<LockedFolderState> {
        self.locked_folders_in(&self.storage.list().unwrap_or_default())
    }

    pub fn locked_folders_in(&self, listing: &[NotePath]) -> Vec<LockedFolderState> {
        let on_disk = lock::folders_in(listing);
        let mut out: Vec<LockedFolderState> = on_disk
            .iter()
            .map(|f| {
                let refused = self.someone_else_renamed_the_key_file(f);
                let folder = LockedFolder { path: f.path.clone(), unlocking: f.unlocking && !refused };
                LockedFolderState { unlocked: self.keys.is_unlocked(&f.path), folder, key_missing: refused }
            })
            .collect();
        for k in self.known.folders() {
            if !on_disk.iter().any(|f| f.path == k.folder || f.contains(&k.folder)) {
                let folder = LockedFolder { path: k.folder.clone(), unlocking: false };
                out.push(LockedFolderState { unlocked: self.keys.is_unlocked(&k.folder), folder, key_missing: true });
            }
        }
        out.sort_by(|a, b| a.folder.path.cmp(&b.folder.path));
        out
    }

    pub fn locked_files(&self, folder: &str) -> Vec<NotePath> {
        let f = LockedFolder { path: folder.trim_matches('/').to_string(), unlocking: false };
        let mut v: Vec<NotePath> = self
            .storage
            .list()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| f.contains(p.as_str()) && !lock::is_key_file(p.as_str()))
            .map(|p| lock::plain_name(&p).unwrap_or(p))
            .collect();
        v.sort();
        v.dedup();
        v
    }

    pub fn locked_notes(&self, folder: &str) -> Vec<NotePath> {
        self.locked_files(folder).into_iter().filter(NotePath::is_markdown).collect()
    }

    pub fn read_file(&self, p: &NotePath) -> Result<Vec<u8>> {
        match self.locked_folder(p) {
            Some(f) => self.read_locked(&f, p),
            None => self.storage.read_bytes(p),
        }
    }

    pub fn write_file(&self, p: &NotePath, bytes: &[u8]) -> Result<()> {
        match self.locked_folder(p) {
            Some(f) => self.write_locked(&f, p, bytes),
            None => self.storage.write_bytes_atomic(p, bytes),
        }
    }

    pub fn key_file(&self, folder: &str) -> Result<(LockedFolder, KeyFile)> {
        let folder = folder.trim_matches('/');
        for (name, unlocking) in [(lock::KEY_FILE, false), (lock::UNLOCKING_FILE, true)] {
            let p = NotePath::join(folder, name);
            match self.storage.read(&p) {
                Ok(text) => {
                    let kf = KeyFile::parse(&text).map_err(|e| damaged(&p, &e))?;
                    return Ok((LockedFolder { path: folder.to_string(), unlocking }, kf));
                }
                Err(VaultError::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Err(VaultError::NotFound(format!("{folder}/{}", lock::KEY_FILE)))
    }

    pub fn unlock(&self, folder: &str, passphrase: &str) -> Result<FolderKey> {
        let (f, kf) = self.key_file(folder)?;
        let key = kf.unwrap_key(passphrase).map_err(|e| match e {
            LockError::WrongPassphrase => VaultError::Locked(format!("{} (wrong passphrase)", f.path)),
            e => damaged(&f.key_file(), &e),
        })?;
        let id = kf.id().map_err(|e| damaged(&f.key_file(), &e))?;
        let previous = kf.previous(&key).map_err(|e| damaged(&f.key_file(), &e))?;
        self.keys.insert(&f.path, id, key.clone());
        self.keys.set_previous(&f.path, previous);
        Ok(key)
    }

    pub(crate) fn open_sealed(
        &self,
        folder: &str,
        kind: Kind,
        id: lock::FolderId,
        key: &FolderKey,
        data: &[u8],
    ) -> std::result::Result<Vec<u8>, LockError> {
        match key.open(kind, id, data) {
            Err(LockError::Damaged) => match self.keys.previous(folder) {
                #[expect(clippy::map_err_ignore, reason = "the current key's error is reported; the previous key is only a fallback")]
                Some(prev) => prev.open(kind, id, data).map_err(|_| LockError::Damaged),
                None => Err(LockError::Damaged),
            },
            r => r,
        }
    }

    pub fn unlock_with_key(&self, folder: &str, key: FolderKey) -> Result<()> {
        let folder = folder.trim_matches('/');
        match self.key_file(folder) {
            Ok((f, kf)) => {
                kf.check_key(&key).map_err(|e| damaged(&f.key_file(), &e))?;
                let id = kf.id().map_err(|e| damaged(&f.key_file(), &e))?;
                let previous = kf.previous(&key).map_err(|e| damaged(&f.key_file(), &e))?;
                self.keys.insert(&f.path, id, key);
                self.keys.set_previous(&f.path, previous);
            }
            Err(VaultError::NotFound(_)) if self.known.contains(folder) => {
                let id = self.check_key_without_key_file(folder, &key)?;
                self.keys.insert(folder, id, key);
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }

    pub fn lock_folder_now(&self, folder: &str) -> bool {
        self.keys.remove(folder.trim_matches('/'))
    }

    pub fn change_passphrase(&self, folder: &str, key: Option<FolderKey>, passphrase: &str, now_ms: i64) -> Result<()> {
        let folder = folder.trim_matches('/');
        let key = key.or_else(|| self.keys.get(folder).map(|(_, k)| k)).ok_or_else(|| VaultError::Locked(folder.to_string()))?;
        let (path, kf) = match self.key_file(folder) {
            Ok((f, mut kf)) => {
                kf.rewrap(&key, passphrase).map_err(|e| damaged(&f.key_file(), &e))?;
                (f.key_file(), kf)
            }
            Err(VaultError::NotFound(_)) => {
                let id = self.check_key_without_key_file(folder, &key)?;
                let p = NotePath::join(folder, lock::KEY_FILE);
                (p.clone(), KeyFile::new(id, &key, passphrase, lock::Kdf::DEFAULT, now_ms).map_err(|e| damaged(&p, &e))?)
            }
            Err(e) => return Err(e),
        };
        self.storage.write_atomic(&path, &kf.to_json())?;
        #[expect(
            clippy::let_underscore_must_use,
            reason = "the record only backs up the key file, which is written and read back; an error here must not report a lock or key change that happened as failed"
        )]
        let _ = self.note_locked_folder(folder);
        Ok(())
    }

    fn check_key_without_key_file(&self, folder: &str, key: &FolderKey) -> Result<lock::FolderId> {
        let inside = LockedFolder { path: folder.to_string(), unlocking: false };
        let encrypted: Vec<NotePath> = self
            .storage
            .list()?
            .into_iter()
            .filter(|p| inside.contains(p.as_str()) && lock::is_encrypted_name(p.as_str()))
            .take(FILES_A_RECOVERY_KEY_IS_TRIED_ON)
            .collect();
        let bad = || damaged(&NotePath::join(folder, lock::KEY_FILE), &LockError::BadRecoveryKey);
        let known = self.known.get(folder);
        if !encrypted.is_empty() {
            for p in &encrypted {
                let Ok(bytes) = self.storage.read_bytes(p) else { continue };
                let Ok(h) = lock::format::Header::parse(&bytes) else { continue };
                if known.as_ref().is_some_and(|k| k.id != h.folder.to_hex()) {
                    continue;
                }
                if key.open(Kind::File, h.folder, &bytes).is_ok() {
                    return Ok(h.folder);
                }
            }
            return Err(bad());
        }
        match known.filter(|k| !k.check.is_empty()) {
            Some(k) => {
                let id = lock::FolderId::from_hex(&k.id).ok_or_else(bad)?;
                if key.matches_check(&k.check) { Ok(id) } else { Err(bad()) }
            }
            None => Err(VaultError::NotFound(format!(
                "{folder}/{} is missing, and the folder has no encrypted file to check the recovery key against; restore the key file from a backup",
                lock::KEY_FILE
            ))),
        }
    }

    pub(crate) fn read_locked(&self, f: &LockedFolder, p: &NotePath) -> Result<Vec<u8>> {
        if !f.unlocking && !self.keys.is_unlocked(&f.path) {
            return Err(VaultError::Locked(f.path.clone()));
        }
        let stored = lock::stored(p);
        if f.unlocking {
            match self.storage.read_bytes(p) {
                Ok(b) => return Ok(b),
                Err(VaultError::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let data = match self.storage.read_bytes(&stored) {
            Ok(d) => d,
            Err(VaultError::NotFound(_)) if f.unlocking => return Err(VaultError::NotFound(p.to_string())),
            Err(VaultError::NotFound(_)) => return self.storage.read_bytes(p),
            Err(e) => return Err(e),
        };
        let (id, key) = self.keys.get(&f.path).ok_or_else(|| VaultError::Locked(f.path.clone()))?;
        self.open_sealed(&f.path, Kind::File, id, &key, &data).map_err(|e| damaged(&stored, &e))
    }

    pub(crate) fn key_for_writing(&self, folder: &str) -> Result<(lock::FolderId, FolderKey)> {
        let (id, key) = self.keys.get(folder).ok_or_else(|| VaultError::Locked(folder.to_string()))?;
        let path = NotePath::join(folder, lock::KEY_FILE);
        let bytes = match self.storage.read_bytes(&path) {
            Ok(b) => b,
            Err(VaultError::NotFound(_)) => return Ok((id, key)),
            Err(e) => return Err(e),
        };
        let key_file_digest = <sha2::Sha256 as sha2::Digest>::digest(&bytes).to_vec();
        if self.keys.is_confirmed(folder, &key_file_digest) {
            return Ok((id, key));
        }
        let kf = KeyFile::parse(&crate::storage::decode(&bytes)).map_err(|e| damaged(&path, &e))?;
        if kf.check_key(&key).is_err() || kf.id().ok() != Some(id) {
            return Err(VaultError::Locked(format!(
                "{folder} (its key was changed elsewhere: unlock it again with its current passphrase)"
            )));
        }
        self.keys.confirm(folder, key_file_digest);
        Ok((id, key))
    }

    pub(crate) fn write_locked(&self, f: &LockedFolder, p: &NotePath, bytes: &[u8]) -> Result<()> {
        if f.unlocking {
            return self.storage.write_bytes_atomic(p, bytes);
        }
        let (id, key) = self.key_for_writing(&f.path)?;
        let stored = lock::stored(p);
        let had_encrypted = self.storage.exists(&stored);
        let sealed = key.seal(Kind::File, id, bytes).map_err(|e| damaged(&stored, &e))?;
        self.storage.write_bytes_atomic(&stored, &sealed)?;
        let left_by_an_interrupted_conversion = !had_encrypted && self.storage.exists(p);
        if left_by_an_interrupted_conversion {
            self.storage.remove(p)?;
        }
        Ok(())
    }

    pub(crate) fn write_locked_if(&self, f: &LockedFolder, p: &NotePath, expected: Option<&str>, content: &str) -> Result<bool> {
        if f.unlocking {
            let now = match self.read_locked(f, p) {
                Ok(b) => Some(crate::storage::decode(&b).into_owned()),
                Err(VaultError::NotFound(_)) => None,
                Err(e) => return Err(e),
            };
            if now.as_deref() != expected {
                return Ok(false);
            }
            self.write_locked(f, p, content.as_bytes())?;
            return Ok(true);
        }
        let (id, key) = self.key_for_writing(&f.path)?;
        let stored = lock::stored(p);
        let raw = match self.storage.read_bytes(&stored) {
            Ok(b) => Some(b),
            Err(VaultError::NotFound(_)) => None,
            Err(e) => return Err(e),
        };
        let plain_leftover = if raw.is_none() {
            match self.storage.read_bytes(p) {
                Ok(b) => Some(b),
                Err(VaultError::NotFound(_)) => None,
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        let now = match (&raw, &plain_leftover) {
            (Some(b), _) => Some(self.open_sealed(&f.path, Kind::File, id, &key, b).map_err(|e| damaged(&stored, &e))?),
            (None, Some(b)) => Some(b.clone()),
            (None, None) => None,
        };
        let now = now.as_deref().map(crate::storage::decode);
        if now.as_deref() != expected {
            return Ok(false);
        }
        let sealed = key.seal(Kind::File, id, content.as_bytes()).map_err(|e| damaged(&stored, &e))?;
        if !self.storage.write_bytes_if(&stored, &|cur| cur == raw.as_deref(), &sealed)? {
            return Ok(false);
        }
        if let Some(b) = plain_leftover
            && self.storage.read_bytes(p).is_ok_and(|now| now == b)
        {
            self.storage.remove(p)?;
        }
        Ok(true)
    }

    pub(crate) fn move_locked(&self, from: &NotePath, to: &NotePath) -> Result<RenameReport> {
        let (src, dst) = (self.locked_folder(from), self.locked_folder(to));
        if let (Some(a), Some(b)) = (&src, &dst)
            && a.path == b.path
            && !self.storage.exists(from)
        {
            self.storage.rename(&lock::stored(from), &lock::stored(to))?;
            self.move_history_or_tell(from, to);
            return Ok(RenameReport { old_path: from.clone(), new_path: to.clone(), updated: vec![] });
        }
        let bytes = self.read_file(from)?;
        if self.exists(to) {
            return Err(VaultError::Exists(to.to_string()));
        }
        self.write_file(to, &bytes)?;
        if self.read_file(to)? != bytes {
            return Err(VaultError::Damaged { path: to.to_string(), reason: "the copy didn't read back the same".into() });
        }
        self.rehome_history(from, to)?;
        match &src {
            Some(_) => self.trash(from)?,
            None => self.storage.remove(from)?,
        }
        Ok(RenameReport { old_path: from.clone(), new_path: to.clone(), updated: vec![] })
    }
}
