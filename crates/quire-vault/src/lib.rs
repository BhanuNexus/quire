// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]
#![warn(clippy::let_underscore_must_use, clippy::map_err_ignore)]

pub mod changes;
mod hash;
mod history;
mod history_pack;
mod leftovers;
pub mod lock;
mod locked;
mod note;
pub mod prefs;
mod refactor;
mod storage;
pub mod templates;
mod trash;
mod vault;
mod watch;

pub use hash::ContentHash;
pub use history::{Snapshot, retained};
pub use leftovers::LeftoverSweep;
pub use locked::LockedFolderState;
pub use note::{NotePath, sanitize_title};
pub use prefs::{PrefsError, VaultPrefs};
pub use quire_base::fs::replace_file;
pub use refactor::{LinkRewrite, rewrite_links};
pub use storage::{FileStat, LocalFs, MemFs, SingleFile, Storage};
pub use templates::{TemplateVars, expand_template};
pub use trash::{EmptiedTrash, TrashContents};
pub use vault::{RenameReport, Vault, VaultConfig};
pub use watch::{VaultEvent, VaultWatcher};

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("io error on {path}: {source}")]
    Io { path: String, source: std::io::Error },
    #[error("note not found: {0}")]
    NotFound(String),
    #[error("a note named {0} already exists")]
    Exists(String),
    #[error("invalid name: {0}")]
    InvalidName(String),
    #[error("watcher error: {0}")]
    Watch(String),
    #[error("{0}/ is locked")]
    Locked(String),
    #[error("{path} can't be decrypted: {reason}")]
    Damaged { path: String, reason: String },
    #[error("Quire can't tell which folders are locked, because its list of them, {path}, {reason}")]
    UnreadableLockedFolders { path: String, reason: String },
}

pub type Result<T> = std::result::Result<T, VaultError>;

pub(crate) fn io_err(path: impl Into<String>) -> impl FnOnce(std::io::Error) -> VaultError {
    let path = path.into();
    move |source| VaultError::Io { path, source }
}
