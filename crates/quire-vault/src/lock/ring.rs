// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::{Arc, PoisonError, RwLock};

use super::format::{FolderId, FolderKey};

struct Unlocked {
    folder: String,
    id: FolderId,
    key: FolderKey,
    previous: Option<FolderKey>,
    confirmed_by_key_file: Option<Vec<u8>>,
}

#[derive(Clone, Default)]
#[expect(clippy::vec_box, reason = "boxed so that keys never move when the list grows (no copies left in freed memory)")]
pub struct KeyRing(Arc<RwLock<Vec<Box<Unlocked>>>>);

impl std::fmt::Debug for KeyRing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.unlocked()).finish()
    }
}

impl KeyRing {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, folder: &str, id: FolderId, key: FolderKey) {
        let mut v = self.0.write().unwrap_or_else(PoisonError::into_inner);
        v.retain(|u| u.folder != folder);
        v.push(Box::new(Unlocked { folder: folder.to_string(), id, key, previous: None, confirmed_by_key_file: None }));
    }

    pub(crate) fn is_confirmed(&self, folder: &str, key_file_digest: &[u8]) -> bool {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|u| u.folder == folder && u.confirmed_by_key_file.as_deref() == Some(key_file_digest))
    }

    pub(crate) fn confirm(&self, folder: &str, key_file_digest: Vec<u8>) {
        let mut v = self.0.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(u) = v.iter_mut().find(|u| u.folder == folder) {
            u.confirmed_by_key_file = Some(key_file_digest);
        }
    }

    pub fn set_previous(&self, folder: &str, previous: Option<FolderKey>) {
        let mut v = self.0.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(u) = v.iter_mut().find(|u| u.folder == folder) {
            u.previous = previous;
        }
    }

    pub fn previous(&self, folder: &str) -> Option<FolderKey> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).iter().find(|u| u.folder == folder).and_then(|u| u.previous.clone())
    }

    pub fn previous_by_id(&self, id: FolderId) -> Option<FolderKey> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).iter().find(|u| u.id == id).and_then(|u| u.previous.clone())
    }

    pub fn remove(&self, folder: &str) -> bool {
        let mut v = self.0.write().unwrap_or_else(PoisonError::into_inner);
        let before = v.len();
        v.retain(|u| u.folder != folder);
        before != v.len()
    }

    pub fn clear(&self) {
        self.0.write().unwrap_or_else(PoisonError::into_inner).clear();
    }

    pub fn unlocked(&self) -> Vec<String> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).iter().map(|u| u.folder.clone()).collect()
    }

    pub fn is_unlocked(&self, folder: &str) -> bool {
        self.0.read().unwrap_or_else(PoisonError::into_inner).iter().any(|u| u.folder == folder)
    }

    pub fn get(&self, folder: &str) -> Option<(FolderId, FolderKey)> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).iter().find(|u| u.folder == folder).map(|u| (u.id, u.key.clone()))
    }

    pub fn by_id(&self, id: FolderId) -> Option<FolderKey> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).iter().find(|u| u.id == id).map(|u| u.key.clone())
    }

    pub fn is_empty(&self) -> bool {
        self.0.read().unwrap_or_else(PoisonError::into_inner).is_empty()
    }
}
