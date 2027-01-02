use std::cell::RefCell;
use std::collections::HashMap;

use super::{NotePath, Path, PathBuf, SyncConfig, SyncState, Vault, folder, journal, sync_dir};

pub(super) const PARTIAL_DEVICE: &str = "partial_device";
pub(super) const REMOTE_DEVICE: &str = "remote_device";

pub(super) const CONFIG_FILE: &str = "config.json";
pub(super) const WHOLE_VAULT_STATE_FILE: &str = "state.json";
pub(super) const PARTIAL_STATE_FILE: &str = "state-partial.json";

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

#[cfg(feature = "bench-hooks")]
pub fn bench_write_013_state(root: &Path) -> Result<usize, String> {
    let cfg = SyncConfig::load(root).ok_or("Sync isn't set up for this vault.")?;
    let _lock = lock_sync(root).map_err(|e| e.to_string())?;
    journal::write_013(root, state_file(&cfg))
}

pub(super) fn icloud_stub(path: &str) -> String {
    match path.rsplit_once('/') {
        Some((dir, name)) => format!("{dir}/.{name}.icloud"),
        None => format!(".{path}.icloud"),
    }
}

pub(super) fn state_file(cfg: &SyncConfig) -> &'static str {
    if cfg.selection().is_everything() { WHOLE_VAULT_STATE_FILE } else { PARTIAL_STATE_FILE }
}

pub(super) fn load_state(root: &Path, cfg: &SyncConfig) -> SyncState {
    journal::peek(root, state_file(cfg))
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

pub(super) const SHARED_STATE_FILE: &str = "state-shared.json";

pub(super) fn runs_shared_lane(root: &Path, cfg: &SyncConfig) -> bool {
    let Some(dir) = &cfg.folder else { return false };
    cfg.shared_state || (folder::lane_exists(dir, &cfg.space, folder::SHARED_LANE) && !journal::exists(root, SHARED_STATE_FILE))
}
