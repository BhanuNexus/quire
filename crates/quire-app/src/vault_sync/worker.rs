use super::{
    ALREADY_SYNCING, Arc, AtomicBool, AtomicU64, Duration, FolderTransport, HttpTransport, Instant, Link, LockError, Msg, Ordering, Path,
    PathBuf, Receiver, Report, Sender, Session, SyncConfig, SyncEvent, SyncStatus, Vault, VaultKey, folder, lock_sync, read_key, secrets,
    sync_dir, token_name,
};
use quire_base::dates;

pub struct SyncWorker {
    tx: Sender<Msg>,
    rx: Receiver<SyncEvent>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for SyncWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SyncWorker")
    }
}

impl Drop for SyncWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        crate::dropped::unheard(self.tx.send(Msg::Stop));
    }
}

pub(super) fn today() -> String {
    dates::today_ymd()
}

pub const APP_POLL: Duration = Duration::from_mins(2);
pub const REMOTE_POLL: Duration = Duration::from_mins(1);

impl SyncWorker {
    pub(super) fn start(
        root: PathBuf,
        vault: Vault,
        cfg: SyncConfig,
        token: String,
        key: VaultKey,
        poll: Duration,
        manifest: Option<quire_vault::changes::Manifest>,
    ) -> Self {
        let (tx, msgs) = crossbeam_channel::unbounded();
        let (events, rx) = crossbeam_channel::unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let known = Arc::new(AtomicU64::new(0));

        {
            let (tx, stop, known) = (tx.clone(), Arc::clone(&stop), Arc::clone(&known));
            match Link::new(&cfg, &token, Some(&sync_dir(&root)), None) {
                Err(_) => std::thread::Builder::new().name("quire-sync-poll".into()).spawn(|| {}).expect("the system starts a thread"),
                Ok(Link::Remote(t)) => std::thread::Builder::new()
                    .name("quire-sync-poll".into())
                    .spawn(move || {
                        let every = if poll > APP_POLL { poll } else { REMOTE_POLL };
                        let mut last = t.fingerprint().ok();
                        crate::dropped::unheard(tx.send(Msg::Remote));
                        while !stop.load(Ordering::Relaxed) {
                            for _ in 0..every.as_secs() {
                                if stop.load(Ordering::Relaxed) {
                                    return;
                                }
                                std::thread::sleep(Duration::from_secs(1));
                            }
                            let now = t.fingerprint().ok();
                            if now.is_some() && now != last {
                                last = now;
                                crate::dropped::unheard(tx.send(Msg::Remote));
                            }
                        }
                    })
                    .expect("the system starts a thread"),
                Ok(Link::Server(mut http)) => {
                    let (server, space) = (cfg.server.clone(), cfg.space.clone());
                    std::thread::Builder::new()
                        .name("quire-sync-poll".into())
                        .spawn(move || {
                            while !stop.load(Ordering::Relaxed) {
                                match http.wait(known.load(Ordering::Relaxed), 25) {
                                    Ok(latest) if latest > known.load(Ordering::Relaxed) => {
                                        crate::dropped::unheard(tx.send(Msg::Remote));
                                        std::thread::sleep(Duration::from_millis(300));
                                    }
                                    Ok(_) => {}
                                    Err(_) => {
                                        if let Some(t) = secrets::store().get(&token_name(&space)) {
                                            http = HttpTransport::new(&server, space.clone(), &t);
                                        }
                                        std::thread::sleep(Duration::from_secs(15));
                                    }
                                }
                            }
                        })
                        .expect("the system starts a thread")
                }
                Ok(Link::Folder(dir)) => {
                    let lane =
                        cfg.folder.as_ref().map(|r| FolderTransport::lane(r, &cfg.space, cfg.device.clone(), None, folder::SHARED_LANE));
                    std::thread::Builder::new()
                        .name("quire-sync-poll".into())
                        .spawn(move || {
                            let print = |d: &FolderTransport| d.fingerprint() ^ lane.as_ref().map_or(0, |l| l.fingerprint().rotate_left(1));
                            let mut last = print(&dir);
                            crate::dropped::unheard(tx.send(Msg::Remote));
                            while !stop.load(Ordering::Relaxed) {
                                std::thread::sleep(Duration::from_secs(2));
                                let now = print(&dir);
                                if now != last {
                                    last = now;
                                    crate::dropped::unheard(tx.send(Msg::Remote));
                                }
                            }
                        })
                        .expect("the system starts a thread")
                }
            };
        }

        let worker_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("quire-sync".into())
            .spawn(move || {
                let stop = worker_stop;
                let mut told = false;
                let since = Instant::now();
                let lock = loop {
                    match lock_sync(&root) {
                        Ok(l) => break l,
                        Err(e) => {
                            let quiet = matches!(e, LockError::Busy { in_this_process: true }) && since.elapsed() < Duration::from_secs(3);
                            if !quiet && !told {
                                let what = match &e {
                                    LockError::Busy { .. } => {
                                        SyncStatus::Elsewhere(format!("{ALREADY_SYNCING}. This one takes over when it stops."))
                                    }
                                    LockError::Io(_) => SyncStatus::Error(e.to_string()),
                                };
                                crate::dropped::unheard(events.send(SyncEvent::Status(what)));
                                told = true;
                            }
                            let wait = if quiet { Duration::from_millis(200) } else { Duration::from_secs(5) };
                            if matches!(msgs.recv_timeout(wait), Ok(Msg::Stop)) || stop.load(Ordering::Relaxed) {
                                return;
                            }
                        }
                    }
                };
                let mut session = match Session::open(root, vault, cfg, &token, key, lock, manifest) {
                    Ok(s) => s,
                    Err(e) => {
                        crate::dropped::unheard(events.send(SyncEvent::Status(SyncStatus::Error(e))));
                        return;
                    }
                };
                if let Some(notice) = session.too_old() {
                    crate::dropped::unheard(events.send(SyncEvent::Status(SyncStatus::Error(notice))));
                    return;
                }
                let mut wait = Duration::ZERO;
                loop {
                    match msgs.recv_timeout(wait) {
                        Ok(Msg::Stop) => return,
                        Ok(Msg::Nudge) => {
                            std::thread::sleep(Duration::from_millis(800));
                            while let Ok(m) = msgs.try_recv() {
                                if matches!(m, Msg::Stop) {
                                    return;
                                }
                            }
                        }
                        Ok(Msg::Compact) => {
                            crate::dropped::unheard(events.send(SyncEvent::Status(SyncStatus::Syncing)));
                            session.refresh_keys();
                            let said = match &session.key_stuck {
                                Some(why) => format!("Compaction waits: {why}"),
                                None => session.compact(true).unwrap_or_else(|e| format!("Compaction failed: {e}")),
                            };
                            crate::dropped::unheard(events.send(SyncEvent::Notice(said)));
                        }
                        Ok(Msg::Remote) | Err(_) => {}
                    }
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    crate::dropped::unheard(events.send(SyncEvent::Status(SyncStatus::Syncing)));
                    let pass = session.pass(poll);
                    if matches!(pass.status, SyncStatus::Synced(_)) {
                        session.maybe_compact();
                    }
                    known.store(session.engine.state.cursor, Ordering::Relaxed);
                    if let Some(r) = pass.report {
                        crate::dropped::unheard(events.send(SyncEvent::Report(r)));
                    }
                    wait = pass.again;
                    crate::dropped::unheard(events.send(SyncEvent::Status(pass.status)));
                }
            })
            .expect("the system starts a thread");
        Self { tx, rx, stop, thread: Some(thread) }
    }

    pub fn start_headless(root: &Path, poll: Duration) -> Result<Self, String> {
        let (vault, cfg, token, key) = open_parts(root)?;
        Ok(Self::start(root.to_path_buf(), vault, cfg, token, key, poll, None))
    }

    pub fn nudge(&self) {
        crate::dropped::unheard(self.tx.send(Msg::Nudge));
    }

    pub fn compact(&self) {
        crate::dropped::unheard(self.tx.send(Msg::Compact));
    }

    pub fn events(&self) -> Vec<SyncEvent> {
        self.rx.try_iter().collect()
    }

    pub fn next_event(&self, timeout: Duration) -> Option<SyncEvent> {
        self.rx.recv_timeout(timeout).ok()
    }

    pub fn stop_and_wait(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        crate::dropped::unheard(self.tx.send(Msg::Stop));
        if let Some(t) = self.thread.take() {
            #[expect(clippy::let_underscore_must_use, reason = "the thread is over either way")]
            let _ = t.join();
        }
    }
}

pub(super) fn open_parts(root: &Path) -> Result<(Vault, SyncConfig, String, VaultKey), String> {
    let cfg = SyncConfig::load(root).ok_or("Sync isn't set up for this vault. Run `quire-cli sync join` first.")?;
    let vault = crate::secure_state::open_vault(root)?;
    let store = secrets::store();
    let token = if cfg.folder.is_some() { Some(String::new()) } else { store.get(&token_name(&cfg.space)) };
    let key = read_key(&cfg.space);
    if cfg.remote.is_some() && token.is_none() && key.is_some() {
        return Err(format!(
            "This device is missing the storage credentials ({}). Enter them again: `quire-cli sync credentials`, or Settings → Sync.",
            secrets::store().kind()
        ));
    }
    match (token, key) {
        (Some(t), Some(k)) => Ok((vault, cfg, t, k)),
        _ => Err(format!("This device is missing the sync key ({}). Join the vault again.", secrets::store().kind())),
    }
}

pub fn sync_once_at(root: &Path) -> Result<Report, String> {
    sync_pass_at(root, false, &mut |_, _| {})
}

pub fn sync_once_with(root: &Path, verify: bool, progress: &mut dyn FnMut(usize, usize)) -> Result<Report, String> {
    sync_pass_at(root, verify, progress)
}

pub fn sync_verify_at(root: &Path) -> Result<Report, String> {
    sync_pass_at(root, true, &mut |_, _| {})
}

fn sync_pass_at(root: &Path, verify: bool, progress: &mut dyn FnMut(usize, usize)) -> Result<Report, String> {
    let (vault, cfg, token, key) = open_parts(root)?;
    let lock = lock_sync(root).map_err(|e| match e {
        LockError::Busy { .. } => format!("{ALREADY_SYNCING}; it keeps this vault in sync, nothing to do here."),
        LockError::Io(_) => e.to_string(),
    })?;
    let mut session = Session::new(root.to_path_buf(), vault, cfg, &token, key, lock)?;
    session.verify = verify;
    if let Some(notice) = session.too_old() {
        return Err(notice);
    }
    let mut all = Report::default();
    let mut sent = 0;
    loop {
        let pass = session.pass(APP_POLL);
        let report = pass.report.unwrap_or_default();
        let more = report.more_to_send();
        sent += report.pushed;
        if more {
            progress(sent, sent + report.left);
        }
        let status = if more && matches!(pass.status, SyncStatus::Syncing) { SyncStatus::Synced(Instant::now()) } else { pass.status };
        match status {
            SyncStatus::Synced(_) | SyncStatus::Waiting(_) => {}
            SyncStatus::Syncing => return Err("a note changed while syncing, or other devices were busy; run it again".into()),
            SyncStatus::Offline(e) | SyncStatus::Error(e) | SyncStatus::Elsewhere(e) => return Err(e),
            SyncStatus::Off => return Err("sync is off".into()),
        }
        all.pulled += report.pulled;
        all.pushed += report.pushed;
        all.merged.extend(report.merged);
        all.conflict_copies.extend(report.conflict_copies);
        all.kept_over_delete.extend(report.kept_over_delete);
        all.held_back.extend(report.held_back);
        all.skipped.extend(report.skipped);
        all.notices.extend(report.notices);
        if !more {
            return Ok(all);
        }
        session.verify = false;
    }
}
