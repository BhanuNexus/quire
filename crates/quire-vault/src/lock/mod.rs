// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod convert;
pub mod format;
mod known;
mod ring;

pub use convert::{
    ConvertReport, PlainLeft, begin_change_key, begin_lock, change_key, finish_change_key, keep_both, lock_folder, plain_left,
    plain_left_in, refuse_to_lock, unlock_folder_permanently,
};
pub use format::{FolderId, FolderKey, Header, Kdf, KeyFile, Kind, LockError, MIN_PASSPHRASE};
pub use known::{Known, KnownFolder, LOCAL_RECORD, SHARED_RECORD};
pub use ring::KeyRing;
pub use zeroize;

use crate::{NotePath, Storage};

pub const KEY_FILE: &str = "quire-lock.json";
pub const UNLOCKING_FILE: &str = "quire-lock.unlocking.json";
pub const EXT: &str = ".qenc";

pub fn is_encrypted_name(path: &str) -> bool {
    path.len() > EXT.len() && path.get(path.len() - EXT.len()..).is_some_and(|e| e.eq_ignore_ascii_case(EXT))
}

pub fn is_key_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == KEY_FILE || name == UNLOCKING_FILE
}

pub fn stored(path: &NotePath) -> NotePath {
    NotePath::new(format!("{}{EXT}", path.as_str()))
}

pub fn plain_name(path: &NotePath) -> Option<NotePath> {
    is_encrypted_name(path.as_str()).then(|| NotePath::new(&path.as_str()[..path.as_str().len() - EXT.len()]))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedFolder {
    pub path: String,
    pub unlocking: bool,
}

impl LockedFolder {
    pub fn key_file(&self) -> NotePath {
        NotePath::join(&self.path, if self.unlocking { UNLOCKING_FILE } else { KEY_FILE })
    }

    pub fn contains(&self, path: &str) -> bool {
        path.strip_prefix(self.path.as_str()).is_some_and(|rest| rest.starts_with('/'))
    }
}

pub fn folder_of(storage: &(impl Storage + ?Sized), path: &str) -> Option<LockedFolder> {
    folder_of_with(path, |p| storage.exists(&NotePath::new(p)))
}

pub fn folder_of_with(path: &str, exists: impl Fn(&str) -> bool) -> Option<LockedFolder> {
    let folder = path.rsplit_once('/').map(|(f, _)| f)?;
    let mut end = 0;
    for seg in folder.split('/') {
        end += seg.len();
        let prefix = &folder[..end];
        end += 1;
        if seg.is_empty() || seg.starts_with('.') {
            return None;
        }
        if exists(&format!("{prefix}/{KEY_FILE}")) {
            return Some(LockedFolder { path: prefix.to_string(), unlocking: false });
        }
        if exists(&format!("{prefix}/{UNLOCKING_FILE}")) {
            return Some(LockedFolder { path: prefix.to_string(), unlocking: true });
        }
    }
    None
}

pub fn folders_in(listing: &[NotePath]) -> Vec<LockedFolder> {
    let mut out: Vec<LockedFolder> = listing
        .iter()
        .filter_map(|p| {
            let (folder, name) = p.as_str().rsplit_once('/')?;
            match name {
                KEY_FILE => Some(LockedFolder { path: folder.to_string(), unlocking: false }),
                UNLOCKING_FILE => Some(LockedFolder { path: folder.to_string(), unlocking: true }),
                _ => None,
            }
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path).then(a.unlocking.cmp(&b.unlocking)));
    out.dedup_by(|a, b| a.path == b.path);
    let all = out.clone();
    out.retain(|f| !all.iter().any(|o| o.contains(&f.path)));
    out
}

pub fn in_any(folders: &[LockedFolder], path: &str) -> bool {
    folders.iter().any(|f| f.contains(path))
}

fn is_in_a_hidden_folder_at_the_top(path: &str) -> bool {
    path.split('/').next().is_some_and(|s| s.starts_with('.'))
}

pub fn refuses_plain(path: &str, exists: impl Fn(&str) -> bool, known: &[String]) -> Option<LockedFolder> {
    if is_encrypted_name(path) || is_in_a_hidden_folder_at_the_top(path) {
        return None;
    }
    let remembered = known.iter().find(|k| LockedFolder { path: (*k).clone(), unlocking: false }.contains(path));
    let f = match (folder_of_with(path, &exists), remembered) {
        (Some(f), _) if !f.unlocking => f,
        (_, Some(k)) => LockedFolder { path: k.clone(), unlocking: false },
        (Some(_), None) => return None,
        (None, None) => {
            let has_an_encrypted_copy = exists(&format!("{path}{EXT}"));
            if !has_an_encrypted_copy {
                return None;
            }
            LockedFolder { path: path.rsplit_once('/').map_or_else(String::new, |(d, _)| d.to_string()), unlocking: false }
        }
    };
    let is_the_folders_own_key_file = is_key_file(path) && path.rsplit_once('/').is_some_and(|(dir, _)| dir == f.path);
    if is_the_folders_own_key_file {
        return None;
    }
    Some(f)
}

#[cfg(test)]
mod tests;
