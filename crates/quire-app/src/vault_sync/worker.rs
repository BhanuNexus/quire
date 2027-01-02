use super::{
    ALREADY_SYNCING, Arc, AtomicBool, AtomicU64, Duration, FolderTransport, HttpTransport, Instant, Link, LockError, Msg, Ordering, Path,
    PathBuf, Receiver, RemoteTransport, Report, Sender, Session, SpaceId, SyncConfig, SyncEvent, SyncLock, SyncStatus, Vault, VaultKey,
    folder, lock_sync, read_key, secrets, sync_dir, token_name,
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

const SERVER_LONG_POLL_S: u64 = 25;
const SERVER_RETRY: Duration = Duration::from_secs(15);
const LET_THE_PULL_START: Duration = Duration::from_millis(300);
const FOLDER_POLL: Duration = Duration::from_secs(2);
const GATHER_EDITS_FOR: Duration = Duration::from_millis(800);
const OWN_PREVIOUS_SYNC_MAY_FINISH_FOR: Duration = Duration::from_secs(3);

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new().name(name.into()).spawn(work).expect("the system starts a thread")
}

struct OtherDevices {
    tx: Sender<Msg>,
    stop: Arc<AtomicBool>,
}

impl OtherDevices {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn changed_something(&self) {
        crate::dropped::unheard(self.tx.send(Msg::Remote));
    }

    fn watch_storage(self, storage: Box<RemoteTransport>, every: Duration) {
        spawn("quire-sync-poll", move || {
            let mut last = storage.fingerprint().ok();
            self.changed_something();
            while !self.stopped() {
                for _ in 0..every.as_secs() {
                    if self.stopped() {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                let now = storage.fingerprint().ok();
                if now.is_some() && now != last {
                    last = now;
                    self.changed_something();
                }
            }
        });
    }

    fn watch_server(self, mut server: HttpTransport, url: String, space: SpaceId, pulled_to: Arc<AtomicU64>) {
        spawn("quire-sync-poll", move || {
            while !self.stopped() {
                match server.wait(pulled_to.load(Ordering::Relaxed), SERVER_LONG_POLL_S) {
                    Ok(latest) if latest > pulled_to.load(Ordering::Relaxed) => {
                        self.changed_something();
                        std::thread::sleep(LET_THE_PULL_START);
                    }
                    Ok(_) => {}
                    Err(_) => {
                        if let Some(token_kept_now) = secrets::store().get(&token_name(&space)) {
                            server = HttpTransport::new(&url, space.clone(), &token_kept_now);
                        }
                        std::thread::sleep(SERVER_RETRY);
                    }
                }
            }
        });
    }

    fn watch_folder(self, notes: Box<FolderTransport>, cfg: &SyncConfig) {
        let settings = cfg.folder.as_ref().map(|dir| FolderTransport::lane(dir, &cfg.space, cfg.device.clone(), None, folder::SHARED_LANE));
        spawn("quire-sync-poll", move || {
            let fingerprint = || notes.fingerprint() ^ settings.as_ref().map_or(0, |lane| lane.fingerprint().rotate_left(1));
            let mut last = fingerprint();
            self.changed_something();
            while !self.stopped() {
                std::thread::sleep(FOLDER_POLL);
                let now = fingerprint();
                if now != last {
                    last = now;
                    self.changed_something();
                }
            }
        });
    }
}

struct SyncLoop {
    msgs: Receiver<Msg>,
    events: Sender<SyncEvent>,
    stop: Arc<AtomicBool>,
    pulled_to: Arc<AtomicU64>,
}

impl SyncLoop {
    fn tell(&self, event: SyncEvent) {
        crate::dropped::unheard(self.events.send(event));
    }

    fn say(&self, status: SyncStatus) {
        self.tell(SyncEvent::Status(status));
    }

    fn wait_for_the_lock(&self, root: &Path) -> Option<SyncLock> {
        let mut told = false;
        let since = Instant::now();
        loop {
            let e = match lock_sync(root) {
                Ok(lock) => return Some(lock),
                Err(e) => e,
            };
            let quiet = matches!(e, LockError::Busy { in_this_process: true }) && since.elapsed() < OWN_PREVIOUS_SYNC_MAY_FINISH_FOR;
            if !quiet && !told {
                self.say(match &e {
                    LockError::Busy { .. } => SyncStatus::Elsewhere(format!("{ALREADY_SYNCING}. This one takes over when it stops.")),
                    LockError::Io(_) => SyncStatus::Error(e.to_string()),
                });
                told = true;
            }
            let wait = if quiet { Duration::from_millis(200) } else { Duration::from_secs(5) };
            if matches!(self.msgs.recv_timeout(wait), Ok(Msg::Stop)) || self.stop.load(Ordering::Relaxed) {
                return None;
            }
        }
    }

    fn told_to_stop_while_gathering_edits(&self) -> bool {
        std::thread::sleep(GATHER_EDITS_FOR);
        while let Ok(msg) = self.msgs.try_recv() {
            if matches!(msg, Msg::Stop) {
                return true;
            }
        }
        false
    }

    fn compact(&self, session: &mut Session) {
        self.say(SyncStatus::Syncing);
        session.refresh_keys();
        let said = match &session.key_stuck {
            Some(why) => format!("Compaction waits: {why}"),
            None => session.compact(true).unwrap_or_else(|e| format!("Compaction failed: {e}")),
        };
        self.tell(SyncEvent::Notice(said));
    }

    fn run(&self, mut session: Session, poll: Duration) {
        if let Some(notice) = session.too_old() {
            self.say(SyncStatus::Error(notice));
            return;
        }
        let mut wait = Duration::ZERO;
        loop {
            match self.msgs.recv_timeout(wait) {
                Ok(Msg::Stop) => return,
                Ok(Msg::Nudge) => {
                    if self.told_to_stop_while_gathering_edits() {
                        return;
                    }
                }
                Ok(Msg::Compact) => self.compact(&mut session),
                Ok(Msg::Remote) | Err(_) => {}
            }
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            self.say(SyncStatus::Syncing);
            let pass = session.pass(poll);
            if matches!(pass.status, SyncStatus::Synced(_)) {
                session.maybe_compact();
            }
            self.pulled_to.store(session.engine.state.cursor, Ordering::Relaxed);
            if let Some(report) = pass.report {
                self.tell(SyncEvent::Report(report));
            }
            wait = pass.again;
            self.say(pass.status);
        }
    }
}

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
        let pulled_to = Arc::new(AtomicU64::new(0));

        let watcher = OtherDevices { tx: tx.clone(), stop: Arc::clone(&stop) };
        match Link::new(&cfg, &token, Some(&sync_dir(&root)), None) {
            Err(_) => {}
            Ok(Link::Remote(storage)) => watcher.watch_storage(storage, if poll > APP_POLL { poll } else { REMOTE_POLL }),
            Ok(Link::Server(server)) => watcher.watch_server(server, cfg.server.clone(), cfg.space.clone(), Arc::clone(&pulled_to)),
            Ok(Link::Folder(folder)) => watcher.watch_folder(folder, &cfg),
        }

        let sync_loop = SyncLoop { msgs, events, stop: Arc::clone(&stop), pulled_to };
        let thread = spawn("quire-sync", move || {
            let Some(lock) = sync_loop.wait_for_the_lock(&root) else { return };
            match Session::open(root, vault, cfg, &token, key, lock, manifest) {
                Ok(session) => sync_loop.run(session, poll),
                Err(e) => sync_loop.say(SyncStatus::Error(e)),
            }
        });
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
        add_to(&mut all, report);
        if !more {
            return Ok(all);
        }
        session.verify = false;
    }
}

fn add_to(total: &mut Report, more: Report) {
    total.pulled += more.pulled;
    total.pushed += more.pushed;
    total.merged.extend(more.merged);
    total.conflict_copies.extend(more.conflict_copies);
    total.kept_over_delete.extend(more.kept_over_delete);
    total.held_back.extend(more.held_back);
    total.skipped.extend(more.skipped);
    total.notices.extend(more.notices);
}
