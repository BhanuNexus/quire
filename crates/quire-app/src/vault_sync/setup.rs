use super::{
    ALREADY_SYNCING, APP_POLL, Arc, DeviceId, DeviceRemoved, FolderTransport, Hardening, HeldDeletes, HttpTransport, KDF, KeySet, LastPass,
    Link, LockError, Path, PathBuf, Receiver, RecoveryKey, RemoteSecret, RemoteTransport, Selection, Session, SettingsSync, SpaceId,
    SyncConfig, SyncLock, SyncStatus, SyncTarget, SyncVaultInfo, SyncWorker, UnreadableConfig, VaultKey, Workspace, WrappedKey, folder,
    harden, journal, key_name, lock_sync, open_parts, remote, remote_dir, secrets, sync_dir, sync_folder_root, sync_test, token_name,
    vault_and_device_named_in_config,
};

pub(super) fn in_background<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::Builder::new()
        .name("quire-sync-setup".into())
        .spawn(move || {
            crate::dropped::unheard(tx.send(f()));
        })
        .expect("the system starts a thread");
    rx
}

#[derive(Debug, Default)]
pub struct SyncHandle {
    pub(super) worker: Option<SyncWorker>,
    pub status: SyncStatus,
    pub config: Option<SyncConfig>,
    pub(super) removal: std::sync::Mutex<Removal>,
    pub(super) setup: SetupJob,
    pub(super) held_back_said: std::collections::BTreeSet<String>,
    pub held: Option<HeldDeletes>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupKind {
    List,
    Create,
    Join,
}

pub(super) enum SetupResult {
    Listed(Result<Vec<SyncVaultInfo>, String>),
    Created(Result<String, String>),
    Joined(Result<(), String>),
}

pub enum SetupDone {
    Listed(Result<Vec<SyncVaultInfo>, String>),
    Created(String),
    Joined,
    Failed(SetupKind, String),
}

impl std::fmt::Debug for SetupDone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Listed(_) => f.write_str("Listed"),
            Self::Created(_) => f.write_str("Created(<recovery key>)"),
            Self::Joined => f.write_str("Joined"),
            Self::Failed(k, _) => write!(f, "Failed({k:?})"),
        }
    }
}

#[derive(Default)]
pub(super) struct SetupJob {
    pub(super) running: Option<(SetupKind, PathBuf, Receiver<SetupResult>)>,
    pub(super) done: Vec<SetupDone>,
}

impl std::fmt::Debug for SetupJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SetupJob").field("running", &self.running.as_ref().map(|r| r.0)).field("done", &self.done).finish()
    }
}

#[derive(Debug, Default)]
pub(super) struct Removal {
    pub(super) running: Option<Receiver<Result<DeviceRemoved, String>>>,
    pub(super) done: Option<Result<DeviceRemoved, String>>,
    pub(super) announced: bool,
}

impl Removal {
    pub(super) fn poll(&mut self) {
        if let Some(rx) = &self.running {
            match rx.try_recv() {
                Ok(r) => {
                    self.done = Some(r);
                    self.running = None;
                    self.announced = false;
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => self.running = None,
                Err(crossbeam_channel::TryRecvError::Empty) => {}
            }
        }
    }
}

pub fn default_device_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .filter(|h| !h.trim().is_empty())
        .unwrap_or_else(|| format!("{} device", std::env::consts::OS))
}

const FILES_BESIDE_THE_RECORDS: [&str; 5] = ["last.json", "folder-seq", "hardening.json", "peers.json", "snapshots-seen.json"];

fn sync_config_for(root: &Path, target: &SyncTarget, space: SpaceId, device_name: &str, sel: &Selection) -> Result<SyncConfig, String> {
    let (server, folder, remote) = match target {
        SyncTarget::Folder(chosen) => (String::new(), Some(sync_folder_root(chosen, root)?), None),
        SyncTarget::Server { url, .. } => (url.trim().to_string(), None, None),
        SyncTarget::Remote { profile, .. } => (String::new(), None, Some(profile.clone())),
    };
    Ok(SyncConfig {
        server,
        folder,
        space,
        device: DeviceId::random().map_err(|e| e.to_string())?,
        device_name: device_name.trim().to_string(),
        shared_state: SettingsSync::default(),
        only: sel.only.clone(),
        exclude: sel.exclude.clone(),
        remote,
    })
}

fn enroll_this_device(url: &str, server_token: &str, cfg: &SyncConfig) -> Result<String, String> {
    HttpTransport::enroll(url.trim(), &cfg.space, server_token.trim(), &cfg.device).map_err(|e| e.to_string())
}

fn refuse_to_replace_a_newer_config(root: &Path) -> Result<(), String> {
    match SyncConfig::load(root) {
        Err(newer @ UnreadableConfig::Newer) => Err(newer.into()),
        _ => Ok(()),
    }
}

pub fn sync_create_at(
    root: &Path,
    target: &SyncTarget,
    passphrase: &str,
    device_name: &str,
    selection: &Selection,
) -> Result<RecoveryKey, String> {
    create_at(root, target, passphrase, device_name, selection).map(|(rk, _)| rk)
}

fn create_at(
    root: &Path,
    target: &SyncTarget,
    passphrase: &str,
    device_name: &str,
    selection: &Selection,
) -> Result<(RecoveryKey, SyncConfig), String> {
    super::check_passphrase(passphrase)?;
    refuse_to_replace_a_newer_config(root)?;
    let key = VaultKey::generate().map_err(|e| e.to_string())?;
    let cfg = sync_config_for(root, target, SpaceId::random().map_err(|e| e.to_string())?, device_name, selection)?;
    let wrapped = WrappedKey::wrap(&key, passphrase, KDF).map_err(|e| e.to_string())?;
    let access = match (target, &cfg.folder) {
        (SyncTarget::Remote { secret, .. }, _) => {
            let store = target.store()?.ok_or("No storage")?;
            remote::create_space(&*store, &cfg.space, &wrapped).map_err(|e| e.to_string())?;
            Some(secret.to_json())
        }
        (_, Some(dir)) => {
            folder::create_space(dir, &cfg.space, &wrapped).map_err(|e| e.to_string())?;
            None
        }
        (SyncTarget::Server { url, token }, None) => {
            HttpTransport::check_protocol(url.trim()).map_err(|e| e.to_string())?;
            HttpTransport::new(url.trim(), cfg.space.clone(), token.trim()).create_space(&wrapped).map_err(|e| e.to_string())?;
            Some(enroll_this_device(url, token, &cfg)?)
        }
        (SyncTarget::Folder(_), None) => return Err("No sync folder".into()),
    };
    if let Some(access) = &access {
        secrets::store().set(&token_name(&cfg.space), access)?;
    }
    harden::store_keys(&cfg.space, &KeySet::new(&key))?;
    remove_sync_files(root)?;
    cfg.save(root)?;
    Hardening::default().save(root)?;
    Ok((key.recovery_key(), cfg))
}

pub fn sync_join_at(
    root: &Path,
    target: &SyncTarget,
    space: &SpaceId,
    secret: &str,
    device_name: &str,
    selection: &Selection,
) -> Result<(), String> {
    refuse_to_replace_a_newer_config(root)?;
    let cfg = sync_config_for(root, target, space.clone(), device_name, selection)?;
    let (wrapped, records, access) = match (target, &cfg.folder) {
        (SyncTarget::Remote { secret, .. }, _) => {
            let store = target.store()?.ok_or("No storage")?;
            let records = RemoteTransport::new(Arc::clone(&store), space, cfg.device.clone(), None).and_then(|t| t.key_records());
            (remote::wrapped_key(&*store, space), records, Some(secret.to_json()))
        }
        (_, Some(dir)) => {
            let records = FolderTransport::new(dir, space, cfg.device.clone(), None).key_records();
            (folder::wrapped_key(dir, space), Ok(records), None)
        }
        (SyncTarget::Server { url, token }, None) => {
            HttpTransport::check_protocol(url.trim()).map_err(|e| e.to_string())?;
            let own_token = enroll_this_device(url, token, &cfg)?;
            let server = HttpTransport::new(url.trim(), space.clone(), &own_token);
            (server.wrapped_key(), server.key_records(), Some(own_token))
        }
        (SyncTarget::Folder(_), None) => return Err("No sync folder".into()),
    };
    let wrapped = match wrapped {
        Ok(w) => Some(w),
        Err(_) if VaultKey::from_recovery_key(secret).is_ok() => None,
        Err(e) => return Err(e.to_string()),
    };
    let records = records.map_err(|e| e.to_string())?;
    let keys = harden::join_keys(wrapped.as_ref(), &records, secret)?;
    turn_sync_off(root)?;
    remove_record(root)?;
    if let Some(access) = &access {
        secrets::store().set(&token_name(&cfg.space), access)?;
    }
    harden::store_keys(&cfg.space, &keys)?;
    cfg.save(root)?;
    Hardening::default().save(root)?;
    crate::dropped::leftover(std::fs::remove_file(sync_dir(root).join("folder-seq")));
    crate::dropped::leftover(std::fs::remove_dir_all(remote_dir(root)));
    Ok(())
}

pub fn sync_set_remote_secret_at(root: &Path, secret: &RemoteSecret) -> Result<String, String> {
    let cfg = SyncConfig::required(root)?;
    let profile = cfg.remote.as_ref().ok_or("This vault doesn't sync through S3 or WebDAV")?;
    let summary = remote::probe(&*profile.open(secret)?).map_err(|e| e.to_string())?.summary();
    secrets::store().set(&token_name(&cfg.space), &secret.to_json())?;
    Ok(summary)
}

pub fn sync_stop_at(root: &Path) -> Result<(), String> {
    let named = vault_and_device_named_in_config(root);
    turn_sync_off(root).map_err(|e| format!("{e}. This vault still syncs on this device."))?;
    let records_removed = remove_sync_files(root);
    let secrets_forgotten = named.map_or(Ok(()), |(space, device)| forget_sync_secrets(&space, device.as_ref()));
    let problems: Vec<String> = [records_removed, secrets_forgotten].into_iter().filter_map(Result::err).collect();
    if problems.is_empty() { Ok(()) } else { Err(problems.join("; ")) }
}

fn forget_sync_secrets(space: &SpaceId, device: Option<&DeviceId>) -> Result<(), String> {
    let store = secrets::store();
    remove_sync_secrets(space)
        .and_then(|()| device.map_or(Ok(()), |device| store.delete(&harden::device_secret_name(device))))
        .map_err(|e| format!("Sync is off on this device, but the vault's sync key is still in the {}: {e}", store.kind()))
}

fn remove_sync_secrets(space: &SpaceId) -> Result<(), String> {
    let store = secrets::store();
    store.delete(&token_name(space))?;
    store.delete(&key_name(space))
}

fn turn_sync_off(root: &Path) -> Result<(), String> {
    let config = sync_dir(root).join(super::CONFIG_FILE);
    journal::gone(&config, std::fs::remove_file(&config))
}

fn remove_record(root: &Path) -> Result<(), String> {
    journal::remove(root).map_err(|e| format!("Sync is off on this device, but its old record is still there: {e}"))
}

fn remove_sync_files(root: &Path) -> Result<(), String> {
    let dir = sync_dir(root);
    turn_sync_off(root)?;
    remove_record(root)?;
    for f in FILES_BESIDE_THE_RECORDS {
        crate::dropped::leftover(std::fs::remove_file(dir.join(f)));
    }
    crate::dropped::leftover(std::fs::remove_dir_all(remote_dir(root)));
    Ok(())
}

pub fn sync_move_at(root: &Path, target: &SyncTarget, passphrase: &str, force: bool) -> Result<(RecoveryKey, Option<String>), String> {
    let cfg = SyncConfig::required(root)?;
    super::check_passphrase(passphrase)?;
    sync_test(target)?;
    let lock = lock_sync(root).map_err(|e| match e {
        LockError::Busy { .. } => format!("{ALREADY_SYNCING}. Stop it first, then move the vault."),
        LockError::Io(_) => e.to_string(),
    })?;
    let LastPassBeforeMove { problem, unsent, session } = last_pass(root, lock);
    let unsent = match unsent {
        Some(0) => None,
        Some(n) => Some(format!("{n} change(s) made here haven't")),
        None if problem.is_some() && cfg.remote.is_some() => Some("Changes made here may not have".to_string()),
        None => None,
    };
    if let Some(what) = unsent.filter(|_| !force) {
        return Err(format!(
            "{what} reached {} yet ({}). Move when it's reachable, or force the move: they're in your notes and go to the new place either way, but devices still on the old place won't get them.",
            cfg.transport_label(),
            problem.as_deref().unwrap_or("not uploaded")
        ));
    }
    let _lock_if_the_session_gave_it_up = if session.is_none() { Some(lock_sync(root).map_err(|e| e.to_string())?) } else { None };
    let _session_holding_the_lock = session;
    let (rk, mut new) = create_at(root, target, passphrase, &cfg.device_name, &cfg.selection())?;
    if new.space != cfg.space {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "keys of the vault moved away from, which nothing here reads; the new recovery key must come back"
        )]
        let _ = remove_sync_secrets(&cfg.space);
    }
    new.shared_state = cfg.shared_state;
    let unshared = new.save(root).err().map(|e| format!("the new vault doesn't sync vault settings yet; turn that on again: {e}"));
    let problems: Vec<String> = problem.into_iter().chain(unshared).collect();
    Ok((rk, (!problems.is_empty()).then(|| problems.join("; "))))
}

struct LastPassBeforeMove {
    problem: Option<String>,
    unsent: Option<usize>,
    session: Option<Session>,
}

fn last_pass(root: &Path, lock: SyncLock) -> LastPassBeforeMove {
    let mut session =
        match open_parts(root).and_then(|(vault, cfg, token, key)| Session::new(root.to_path_buf(), vault, cfg, &token, key, lock)) {
            Ok(s) => s,
            Err(e) => return LastPassBeforeMove { problem: Some(e), unsent: None, session: None },
        };
    let pass = session.pass(APP_POLL);
    let problem = match pass.status {
        SyncStatus::Synced(_) | SyncStatus::Waiting(_) => None,
        SyncStatus::Syncing => Some("a note changed while syncing, or other devices were busy".into()),
        SyncStatus::Offline(e) | SyncStatus::Error(e) | SyncStatus::Elsewhere(e) => Some(e),
        SyncStatus::Off => Some("sync is off".into()),
    };
    let unsent = match &session.link {
        Link::Remote(t) => t.unsent(),
        _ => Some(0),
    };
    LastPassBeforeMove { problem, unsent, session: Some(session) }
}

pub fn sync_set_selection_at(root: &Path, selection: &Selection) -> Result<(), String> {
    let mut cfg = SyncConfig::required(root)?;
    let _lock = lock_sync(root).map_err(|e| match e {
        LockError::Busy { .. } => {
            format!(
                "{ALREADY_SYNCING}. Stop it first (quit the app, or stop `quire-cli sync watch` / `serve --sync`), then change the folders."
            )
        }
        LockError::Io(_) => e.to_string(),
    })?;
    cfg.only.clone_from(&selection.only);
    cfg.exclude.clone_from(&selection.exclude);
    cfg.save(root)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncSummary {
    pub config: SyncConfig,
    pub has_secrets: bool,
    pub tracked: usize,
    pub outside: usize,
    pub last: Option<LastPass>,
}

pub fn sync_summary_at(root: &Path) -> Result<Option<SyncSummary>, String> {
    let Some(config) = SyncConfig::load(root)? else { return Ok(None) };
    let state = journal::peek(root);
    let store = secrets::store();
    let has_secrets =
        store.get(&key_name(&config.space)).is_some() && (config.folder.is_some() || store.get(&token_name(&config.space)).is_some());
    let live: Vec<&quire_sync::Tracked> = state.files.values().filter(|t| !t.deleted).collect();
    Ok(Some(SyncSummary {
        tracked: live.len(),
        outside: live.iter().filter(|t| t.outside).count(),
        has_secrets,
        last: LastPass::load(root),
        config,
    }))
}

pub fn sync_list(target: &SyncTarget) -> Result<Vec<SyncVaultInfo>, String> {
    Workspace::sync_list(target)
}
