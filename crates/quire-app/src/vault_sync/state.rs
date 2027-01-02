use std::cell::RefCell;
use std::collections::HashMap;

use super::{NotePath, Path, PathBuf, SyncState, Vault, sync_dir};

pub(super) const CONFIG_FILE: &str = "config.json";

pub const ALREADY_SYNCING: &str = "Quire is already syncing this vault (the app or `quire-cli serve`)";

#[derive(Debug)]
pub struct SyncLock {
    _file: std::fs::File,
    root: PathBuf,
}

static LOCKED_HERE: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

fn locked_here() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    LOCKED_HERE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Drop for SyncLock {
    fn drop(&mut self) {
        let mut here = locked_here();
        if let Some(i) = here.iter().position(|r| *r == self.root) {
            here.swap_remove(i);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockError {
    Busy { in_this_process: bool },
    Io(String),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy { .. } => f.write_str(ALREADY_SYNCING),
            Self::Io(e) => write!(f, "can't lock the sync state: {e}"),
        }
    }
}

pub fn lock_sync(root: &Path) -> Result<SyncLock, LockError> {
    let dir = sync_dir(root);
    std::fs::create_dir_all(&dir).map_err(|e| LockError::Io(e.to_string()))?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("lock"))
        .map_err(|e| LockError::Io(e.to_string()))?;
    let key = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    match file.try_lock() {
        Ok(()) => {
            locked_here().push(key.clone());
            Ok(SyncLock { _file: file, root: key })
        }
        Err(std::fs::TryLockError::WouldBlock) => Err(LockError::Busy { in_this_process: locked_here().contains(&key) }),
        Err(std::fs::TryLockError::Error(e)) => Err(LockError::Io(e.to_string())),
    }
}

pub(super) fn icloud_stub(path: &str) -> String {
    match path.rsplit_once('/') {
        Some((dir, name)) => format!("{dir}/.{name}.icloud"),
        None => format!(".{path}.icloud"),
    }
}

pub(super) fn scrub_locked_text(vault: &Vault, state: &mut SyncState) {
    let locked = locked_by_folder(vault);
    let empty = quire_sync::Print::of("");
    for t in state.files.values_mut() {
        if locked(&t.path) && t.base != empty && (t.deleted || !vault.storage().exists(&NotePath::new(&t.path))) {
            t.base = empty;
            t.disk = None;
        }
        if let Some(k) = t.kept.as_mut().filter(|k| locked(&k.path)) {
            k.base = empty;
        }
    }
    for (p, left) in &mut state.left {
        if locked(p) {
            left.base = None;
        }
    }
}

pub(super) fn locked_by_folder(vault: &Vault) -> impl Fn(&str) -> bool + '_ {
    let folders = RefCell::new(HashMap::<String, bool>::new());
    move |path| {
        if quire_sync::engine::is_attachment(path) {
            return false;
        }
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        if let Some(locked) = folders.borrow().get(folder) {
            return *locked;
        }
        let locked = vault.locked_folder(&NotePath::new(path)).is_some();
        folders.borrow_mut().insert(folder.to_string(), locked);
        locked
    }
}
