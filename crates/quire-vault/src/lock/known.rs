// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use serde::{Deserialize, Serialize};

use super::{KEY_FILE, LockedFolder, folders_in, is_encrypted_name};
use crate::{NotePath, Result, Storage, VaultError, io_err};

pub const SHARED_RECORD: &str = ".quire/shared/locked-folders.json";
pub const LOCAL_RECORD: &str = "locked-folders.json";

const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownFolder {
    pub folder: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub check: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
    format: u32,
    folders: Vec<KnownFolder>,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

impl Record {
    fn parse(text: &str) -> std::result::Result<Vec<KnownFolder>, String> {
        let damaged = |e: serde_json::Error| {
            format!(
                "is damaged ({e}). Restore it from a backup. If every locked folder still has its {KEY_FILE}, \
                 you can delete it instead, and Quire writes a new one."
            )
        };
        let record: serde_json::Value = serde_json::from_str(text).map_err(damaged)?;
        if record.get("format").and_then(serde_json::Value::as_u64).is_some_and(|f| f > u64::from(FORMAT)) {
            return Err("was written by a newer Quire. Update Quire on this device.".into());
        }
        let record: Self = serde_json::from_value(record).map_err(damaged)?;
        Ok(record.folders.into_iter().filter(|f| valid_folder(&f.folder)).collect())
    }

    fn parse_if_there(path: &str, text: Result<String>) -> Result<Vec<KnownFolder>> {
        match text {
            Ok(text) => Self::parse(&text).map_err(|reason| VaultError::UnreadableLockedFolders { path: path.to_string(), reason }),
            Err(VaultError::NotFound(_)) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    fn of_the_vault(storage: &dyn Storage) -> Result<Vec<KnownFolder>> {
        Self::parse_if_there(SHARED_RECORD, storage.read(&NotePath::new(SHARED_RECORD)))
    }

    fn of_this_device(local: Option<&Path>) -> Result<Vec<KnownFolder>> {
        let Some(local) = local else { return Ok(Vec::new()) };
        let path = local.display().to_string();
        let text = std::fs::read_to_string(local).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound { VaultError::NotFound(path.clone()) } else { io_err(path.clone())(e) }
        });
        Self::parse_if_there(&path, text)
    }

    fn text(folders: &[KnownFolder]) -> String {
        let mut s = serde_json::to_string_pretty(&Self { format: FORMAT, folders: folders.to_vec(), other: serde_json::Map::new() })
            .unwrap_or_else(|_| unreachable!("plain data serializes"));
        s.push('\n');
        s
    }
}

fn valid_folder(f: &str) -> bool {
    !f.is_empty() && !f.contains('\\') && f.split('/').all(|s| !s.is_empty() && !s.starts_with('.'))
}

#[derive(Default)]
struct State {
    folders: Vec<KnownFolder>,
    converting: Vec<String>,
    local: Option<PathBuf>,
}

#[derive(Clone, Default)]
pub struct Known(Arc<RwLock<State>>);

impl std::fmt::Debug for Known {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.folders().iter().map(|k| &k.folder)).finish()
    }
}

impl Known {
    pub fn folders(&self) -> Vec<KnownFolder> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).folders.clone()
    }

    pub fn folder_of(&self, path: &str) -> Option<String> {
        let st = self.0.read().unwrap_or_else(PoisonError::into_inner);
        st.folders.iter().map(|k| LockedFolder { path: k.folder.clone(), unlocking: false }).find(|f| f.contains(path)).map(|f| f.path)
    }

    pub fn contains(&self, folder: &str) -> bool {
        self.0.read().unwrap_or_else(PoisonError::into_inner).folders.iter().any(|k| k.folder == folder)
    }

    pub fn get(&self, folder: &str) -> Option<KnownFolder> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).folders.iter().find(|k| k.folder == folder).cloned()
    }

    pub fn is_converting(&self, folder: &str) -> bool {
        self.0.read().unwrap_or_else(PoisonError::into_inner).converting.iter().any(|c| c == folder)
    }

    fn refusing_plain_writes(&self) -> Vec<String> {
        let st = self.0.read().unwrap_or_else(PoisonError::into_inner);
        st.folders.iter().filter(|k| !st.converting.contains(&k.folder)).map(|k| k.folder.clone()).collect()
    }

    fn local(&self) -> Option<PathBuf> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).local.clone()
    }
}

pub(crate) struct Converting<'a> {
    known: &'a Known,
    storage: &'a dyn Storage,
    folder: String,
}

impl Drop for Converting<'_> {
    fn drop(&mut self) {
        self.known.0.write().unwrap_or_else(PoisonError::into_inner).converting.retain(|c| *c != self.folder);
        self.storage.set_locked_folders(&self.known.refusing_plain_writes());
    }
}

impl crate::Vault {
    pub fn known_locked(&self) -> &Known {
        &self.known
    }

    pub fn remember_locked_folders(&self, local: Option<&Path>) -> Result<()> {
        match self.storage.list() {
            Ok(listing) => self.remember_locked_folders_in(local, &listing),
            Err(_) => self.remember_locked_records(local),
        }
    }

    pub fn remember_locked_records(&self, local: Option<&Path>) -> Result<()> {
        let shared = Record::of_the_vault(self.storage.as_ref())?;
        let mine = Record::of_this_device(local)?;
        {
            let mut st = self.known.0.write().unwrap_or_else(PoisonError::into_inner);
            for k in mine.into_iter().chain(shared) {
                if !st.folders.iter().any(|o| o.folder == k.folder) {
                    st.folders.push(k);
                }
            }
            st.folders.sort_by(|a, b| a.folder.cmp(&b.folder));
            if local.is_some() {
                st.local = local.map(Path::to_path_buf);
            }
        }
        self.storage.set_locked_folders(&self.known.refusing_plain_writes());
        Ok(())
    }

    pub fn remember_locked_folders_in(&self, local: Option<&Path>, listing: &[NotePath]) -> Result<()> {
        let shared = Record::of_the_vault(self.storage.as_ref())?;
        let local = local.map(Path::to_path_buf).or_else(|| self.known.local());
        let local = local.as_deref();
        let mine = Record::of_this_device(local)?;
        let on_disk = folders_in(listing);
        let mut all: Vec<KnownFolder> = Vec::new();
        for f in on_disk.iter().filter(|f| !f.unlocking) {
            if let Ok((_, kf)) = self.key_file(&f.path) {
                all.push(KnownFolder { folder: f.path.clone(), id: kf.folder_id.clone(), check: kf.check });
            }
        }
        let has_a_key_file = |folder: &str| on_disk.iter().any(|f| f.path == folder);
        for k in mine.iter().chain(&shared).chain(&self.known.folders()) {
            if all.iter().any(|a| a.folder == k.folder) {
                continue;
            }
            let encrypted = listing
                .iter()
                .any(|p| is_encrypted_name(p.as_str()) && LockedFolder { path: k.folder.clone(), unlocking: false }.contains(p.as_str()));
            let in_shared = shared.iter().any(|s| s.folder == k.folder);
            let something_of_it_is_left = has_a_key_file(&k.folder) || in_shared || encrypted;
            if something_of_it_is_left {
                all.push(k.clone());
            }
        }
        let maybe_outer = all.clone();
        all.retain(|k| !maybe_outer.iter().any(|o| LockedFolder { path: o.folder.clone(), unlocking: false }.contains(&k.folder)));
        all.sort_by(|a, b| a.folder.cmp(&b.folder));
        {
            let mut st = self.known.0.write().unwrap_or_else(PoisonError::into_inner);
            st.folders.clone_from(&all);
            if local.is_some() {
                st.local = local.map(Path::to_path_buf);
            }
        }
        self.write_shared_record(&shared, &all);
        self.write_local_record(&mine);
        self.storage.set_locked_folders(&self.known.refusing_plain_writes());
        Ok(())
    }

    pub(crate) fn check_locked_records_are_readable(&self) -> Result<()> {
        Record::of_the_vault(self.storage.as_ref())?;
        Record::of_this_device(self.known.local().as_deref())?;
        Ok(())
    }

    pub fn note_locked_folder(&self, folder: &str) -> Result<()> {
        let (f, kf) = self.key_file(folder)?;
        if f.unlocking {
            return Ok(());
        }
        let k = KnownFolder { folder: f.path, id: kf.folder_id, check: kf.check };
        let before = self.known.folders();
        {
            let mut st = self.known.0.write().unwrap_or_else(PoisonError::into_inner);
            st.folders.retain(|o| o.folder != k.folder);
            st.folders.push(k);
            st.folders.sort_by(|a, b| a.folder.cmp(&b.folder));
        }
        self.save_known_over(&before);
        Ok(())
    }

    pub(crate) fn forget_locked_folder(&self, folder: &str) {
        let before = self.known.folders();
        self.known.0.write().unwrap_or_else(PoisonError::into_inner).folders.retain(|k| k.folder != folder);
        self.save_known_over(&before);
    }

    pub(crate) fn converting(&self, folder: &str) -> Converting<'_> {
        self.known.0.write().unwrap_or_else(PoisonError::into_inner).converting.push(folder.to_string());
        self.storage.set_locked_folders(&self.known.refusing_plain_writes());
        Converting { known: &self.known, storage: self.storage.as_ref(), folder: folder.to_string() }
    }

    fn save_known_over(&self, before: &[KnownFolder]) {
        if let Ok(shared) = Record::of_the_vault(self.storage.as_ref()) {
            let now = self.known.folders();
            let only_other_devices_knew = |s: &&KnownFolder| !before.iter().any(|b| b.folder == s.folder);
            let mut merged: Vec<KnownFolder> = shared.iter().filter(only_other_devices_knew).cloned().collect();
            merged.retain(|m| !now.iter().any(|n| n.folder == m.folder));
            merged.extend(now);
            merged.sort_by(|a, b| a.folder.cmp(&b.folder));
            self.write_shared_record(&shared, &merged);
        }
        if let Ok(mine) = Record::of_this_device(self.known.local().as_deref()) {
            self.write_local_record(&mine);
        }
        self.storage.set_locked_folders(&self.known.refusing_plain_writes());
    }

    fn write_shared_record(&self, before: &[KnownFolder], now: &[KnownFolder]) {
        if before == now {
            return;
        }
        let p = NotePath::new(SHARED_RECORD);
        #[expect(
            clippy::let_underscore_must_use,
            reason = "best effort: this process remembers the folder either way, and this device's own record \
                      is the one nobody else can change"
        )]
        let _ = if now.is_empty() { self.storage.remove(&p) } else { self.storage.write_atomic(&p, &Record::text(now)) };
    }

    fn write_local_record(&self, before: &[KnownFolder]) {
        let now = self.known.folders();
        if let Some(local) = self.known.local()
            && before != now.as_slice()
        {
            #[expect(clippy::let_underscore_must_use, reason = "best effort: this process remembers the folder either way")]
            let _ = quire_base::fs::write_atomic(&local, Record::text(&now).as_bytes(), quire_base::fs::Options::STATE);
        }
    }
}
