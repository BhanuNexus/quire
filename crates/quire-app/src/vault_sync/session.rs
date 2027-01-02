use quire_sync::SyncError;

use super::journal::{Journal, PackBases};
use super::{
    Arc, BTreeMap, Deserialize, DeviceSecret, Duration, Engine, FolderTransport, HELD_DELETES, Hardening, HeldDeletes, HttpTransport,
    Instant, KeySet, ObjectStore, Path, PathBuf, Pins, RemoteProfile, RemoteSecret, RemoteTransport, Report, SHARED_STATE_FILE, Serialize,
    SpaceAdmin, SyncConfig, SyncLock, SyncStatus, Transport, Vault, VaultKey, VaultStore, begin_pass, folder, harden, in_locked_folder,
    runs_shared_lane, scrub_locked_text, secrets, state_file, sync_dir, today, token_name,
};

const DEVICE_TOKEN_PREFIX: &str = "qd_";
const COMPACT_EVERY_S: i64 = 24 * 3600;
const LAST_PASS_FILE: &str = "last.json";
const LAST_PASS_FORMAT: u32 = 1;

pub(super) enum Msg {
    Nudge,
    Remote,
    Compact,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncEvent {
    Status(SyncStatus),
    Report(Report),
    Notice(String),
}

pub(super) enum Link {
    Server(HttpTransport),
    Folder(Box<FolderTransport>),
    Remote(Box<RemoteTransport>),
}

pub(super) fn remote_dir(root: &Path) -> PathBuf {
    sync_dir(root).join("remote")
}

fn open_store(profile: &RemoteProfile, secret: &str) -> Result<Arc<dyn ObjectStore>, String> {
    profile.open(&RemoteSecret::from_json(secret)?)
}

impl Link {
    pub(super) fn new(cfg: &SyncConfig, token: &str, state_dir: Option<&Path>, root: Option<&Path>) -> Result<Self, String> {
        if let Some(profile) = &cfg.remote {
            let store = open_store(profile, token)?;
            let mirror = root.map(remote_dir);
            let t = RemoteTransport::new(store, &cfg.space, cfg.device.clone(), mirror.as_deref()).map_err(|e| e.to_string())?;
            return Ok(Self::Remote(Box::new(t)));
        }
        Ok(match &cfg.folder {
            Some(dir) => Self::Folder(Box::new(FolderTransport::new(dir, &cfg.space, cfg.device.clone(), state_dir))),
            None => Self::Server(HttpTransport::new(&cfg.server, cfg.space.clone(), token)),
        })
    }

    pub(super) fn transport(&self) -> &dyn Transport {
        match self {
            Self::Server(t) => t,
            Self::Folder(t) => &**t,
            Self::Remote(t) => &**t,
        }
    }

    pub(super) fn with_keys(self, keys: &KeySet) -> Self {
        match self {
            Self::Folder(t) => Self::Folder(Box::new(t.with_keys(keys.clone()))),
            Self::Remote(t) => Self::Remote(Box::new(t.with_keys(keys.clone()))),
            s @ Self::Server(_) => s,
        }
    }

    pub(super) fn admin(&self) -> &dyn SpaceAdmin {
        match self {
            Self::Server(t) => t,
            Self::Folder(t) => &**t,
            Self::Remote(t) => &**t,
        }
    }
}

pub(super) struct Session {
    root: PathBuf,
    vault: Vault,
    cfg: SyncConfig,
    key: VaultKey,
    pub(super) link: Link,
    pub(super) engine: Engine,
    store: VaultStore,
    journal: Journal,
    bases: PackBases,
    shared_lane: Option<SharedLane>,
    agent: quire_agent::AgentStore,
    keys: KeySet,
    secret: Option<DeviceSecret>,
    pins: Pins,
    published_own_key: bool,
    key_news: bool,
    pub(super) key_stuck: Option<String>,
    compaction_looked_at: bool,
    notices: Vec<String>,
    new_key_not_stored: bool,
    keys_not_saved: Option<String>,
    verified_at: i64,
    pub(super) verify: bool,
    shares_manifest: bool,
    last_pass_was_quiet: bool,
    manifest_saved: Instant,
    _lock: SyncLock,
}

struct SharedLane {
    transport: FolderTransport,
    engine: Engine,
    store: VaultStore,
    journal: Journal,
    bases: PackBases,
}

pub(super) struct Pass {
    pub(super) status: SyncStatus,
    pub(super) report: Option<Report>,
    pub(super) again: Duration,
}

impl Session {
    pub(super) fn new(root: PathBuf, vault: Vault, cfg: SyncConfig, token: &str, key: VaultKey, lock: SyncLock) -> Result<Self, String> {
        Self::open(root, vault, cfg, token, key, lock, None)
    }

    pub(super) fn open(
        root: PathBuf,
        vault: Vault,
        cfg: SyncConfig,
        token: &str,
        key: VaultKey,
        lock: SyncLock,
        manifest: Option<quire_vault::changes::Manifest>,
    ) -> Result<Self, String> {
        let keys = harden::keyset(&cfg.space, &key);
        let link = Link::new(&cfg, token, Some(&sync_dir(&root)), Some(&root))?.with_keys(&keys);
        let opened = Journal::open(&root, state_file(&cfg))?;
        let verified_at = opened.journal.verified_at();
        let engine = Engine::new(cfg.space.clone(), cfg.device.clone(), cfg.device_name.clone(), keys.clone(), opened.state)
            .with_bases(Box::new(opened.bases.clone()));
        let (selection, selection_warnings) = cfg.selection_with_warnings();
        let shares_manifest = manifest.is_some();
        let store = match manifest {
            Some(m) => VaultStore::with_manifest(vault.clone(), m),
            None => VaultStore::new(vault.clone()),
        };
        let store =
            if cfg.folder.is_some() { store.notes_only() } else { store.with_shared_state(cfg.shared_state) }.with_selection(selection);
        let mut device = crate::device::this_device();
        if !cfg.device_name.trim().is_empty() {
            device.name = cfg.device_name.trim().to_string();
        }
        let agent = quire_agent::AgentStore::open(&vault, device, Arc::new(quire_agent::SystemClock));
        let secret = harden::device_secret(&cfg.device).ok();
        let pins = harden::load_pins(&root);
        Ok(Self {
            root,
            vault,
            cfg,
            key,
            link,
            engine,
            store,
            journal: opened.journal,
            bases: opened.bases,
            shared_lane: None,
            agent,
            keys,
            secret,
            pins,
            published_own_key: false,
            key_news: false,
            key_stuck: None,
            compaction_looked_at: false,
            new_key_not_stored: false,
            keys_not_saved: None,
            notices: opened.notices.into_iter().chain(selection_warnings).collect(),
            verified_at,
            verify: false,
            shares_manifest,
            last_pass_was_quiet: true,
            manifest_saved: Instant::now(),
            _lock: lock,
        })
    }

    pub(super) fn refresh_keys(&mut self) {
        self.keys_not_saved = None;
        if let Link::Server(_) = &self.link
            && !Hardening::load(&self.root).device_token
        {
            self.enroll();
        }
        let mut hardening = Hardening::load(&self.root);
        if let Err(why) = self.raise_level_floor(&mut hardening) {
            self.key_stuck = Some(why);
            return;
        }
        self.key_news |= match &self.link {
            Link::Remote(t) => t.take_key_news(),
            _ => true,
        };
        if !self.key_news && self.published_own_key {
            return;
        }
        let Some(secret) = self.secret.clone() else { return };
        if !self.published_own_key {
            self.publish_self(&secret, &self.keys.clone());
        }
        let pins_before = self.pins.clone();
        let Ok(fresh) = quire_sync::admin::refresh_keys_trusting(
            self.link.admin(),
            &self.cfg.space,
            &self.cfg.device,
            Some(&secret),
            &self.keys,
            &mut self.pins,
            &hardening.trust,
        ) else {
            return;
        };
        self.key_news = false;
        if self.pins != pins_before
            && let Err(e) = harden::save_pins(&self.root, &self.pins)
        {
            self.pins = pins_before;
            self.key_news = true;
            self.keys_not_saved = Some(e);
        }
        if fresh.keys.current() > self.keys.current() || self.new_key_not_stored {
            self.take_new_key(&secret, &fresh.keys);
        }
        self.use_keys(&fresh);
        self.key_stuck = fresh.stuck.map(|(_, why)| quire_sync::admin::stuck_notice(&why));
    }

    fn raise_level_floor(&mut self, hardening: &mut Hardening) -> Result<(), String> {
        match self.link.admin().level() {
            Ok(level) if level < hardening.level => return Err(folder::LOWERED.to_string()),
            Ok(level) if level > hardening.level => {
                hardening.level = level;
                self.keys_not_saved = hardening.save(&self.root).err();
            }
            Err(quire_sync::TransportError::Refused(why)) if why == folder::LOWERED => return Err(why),
            Ok(_) | Err(_) => {}
        }
        match &self.link {
            Link::Folder(t) => t.set_floor(hardening.level),
            Link::Remote(t) => t.set_floor(hardening.level),
            Link::Server(_) => {}
        }
        if let Some(lane) = &self.shared_lane {
            lane.transport.set_floor(hardening.level);
        }
        Ok(())
    }

    fn publish_self(&mut self, secret: &DeviceSecret, keys: &KeySet) {
        let lane_ends = self
            .shared_lane
            .as_ref()
            .and_then(|lane| lane.transport.own_end().ok())
            .map_or_default(|end| BTreeMap::from([(folder::SHARED_LANE.to_string(), end)]));
        let published = quire_sync::admin::publish_self(
            self.link.admin(),
            &self.cfg.space,
            &self.cfg.device,
            secret,
            &self.cfg.device_name,
            keys,
            &lane_ends,
        );
        self.published_own_key = !matches!(published, Err(quire_sync::TransportError::Offline(_)));
    }

    fn take_new_key(&mut self, secret: &DeviceSecret, keys: &KeySet) {
        let stored = harden::store_keys(&self.cfg.space, keys);
        self.new_key_not_stored = stored.is_err();
        self.key_news |= self.new_key_not_stored;
        if let Err(e) = stored {
            self.keys_not_saved = Some(format!("the vault's new key: {e}"));
        }
        if let Some(key) = keys.current_raw() {
            self.key = key.clone();
        }
        self.publish_self(secret, keys);
    }

    fn use_keys(&mut self, fresh: &quire_sync::keyring::Resolved) {
        self.keys = fresh.keys.clone();
        self.engine.set_keys(fresh.keys.clone());
        let admin = self.link.admin();
        admin.set_removed(harden::removed_lanes(&fresh.removed, harden::NOTES_LANE));
        admin.set_rules(fresh.rules(harden::NOTES_LANE));
        if let Some(lane) = self.shared_lane.as_mut() {
            lane.transport.set_keys(fresh.keys.clone());
            lane.transport.set_removed(harden::removed_lanes(&fresh.removed, folder::SHARED_LANE));
            lane.transport.set_rules(fresh.rules(folder::SHARED_LANE));
            lane.engine.set_keys(fresh.keys.clone());
        }
    }

    fn enroll(&mut self) {
        let store = secrets::store();
        let Some(token) = store.get(&token_name(&self.cfg.space)) else { return };
        if token.starts_with(DEVICE_TOKEN_PREFIX) {
            let mut h = Hardening::load(&self.root);
            h.device_token = true;
            #[expect(clippy::let_underscore_must_use, reason = "noted again the next time sync starts")]
            let _ = h.save(&self.root);
            return;
        }
        let Ok(own) = HttpTransport::enroll(&self.cfg.server, &self.cfg.space, &token, &self.cfg.device) else { return };
        if store.set(&token_name(&self.cfg.space), &own).is_err() {
            return;
        }
        let mut h = Hardening::load(&self.root);
        h.device_token = true;
        if h.save(&self.root).is_ok() {
            self.link = Link::Server(HttpTransport::new(&self.cfg.server, self.cfg.space.clone(), &own));
        }
    }

    pub(super) fn compact(&self, force: bool) -> Result<String, String> {
        let mut h = Hardening::load(&self.root);
        let policy = h.policy();
        h.last_compact = quire_base::time::now_ms().div_euclid(1000);
        #[expect(clippy::let_underscore_must_use, reason = "not noted, the next start compacts again")]
        let _ = h.save(&self.root);
        let out = match &self.link {
            Link::Server(_) => return Ok("A sync server compacts its own history (QUIRE_SYNC_KEEP_DAYS on the server).".into()),
            Link::Folder(t) => {
                let c = t.compact(policy, None, force).map_err(|e| e.to_string())?;
                let _ = t.tidy();
                let mut out = harden::describe(&c, "Notes");
                if let Some(lane) = &self.shared_lane {
                    let c = lane.transport.compact(policy, None, force).map_err(|e| e.to_string())?;
                    let _ = lane.transport.tidy();
                    out.push(' ');
                    out.push_str(&harden::describe(&c, "Vault settings"));
                }
                out
            }
            Link::Remote(t) => harden::describe(&t.compact(policy, force).map_err(|e| e.to_string())?, "Notes"),
        };
        Ok(out)
    }

    pub(super) fn maybe_compact(&mut self) {
        if self.compaction_looked_at || matches!(self.link, Link::Server(_)) {
            return;
        }
        self.compaction_looked_at = true;
        let h = Hardening::load(&self.root);
        if quire_base::time::now_ms().div_euclid(1000) - h.last_compact < COMPACT_EVERY_S {
            return;
        }
        #[expect(clippy::let_underscore_must_use, reason = "tried again a day later; \"Compact now\" says what fails")]
        let _ = self.compact(false);
    }

    fn shares_state(&self) -> bool {
        self.cfg.shared_state || self.store.shared || self.shared_lane.is_some() || runs_shared_lane(&self.root, &self.cfg)
    }

    pub(super) fn too_old(&self) -> Option<String> {
        if let Link::Server(_) = &self.link
            && let Ok(n @ quire_sync::Negotiated::TooOld { .. }) = HttpTransport::negotiate(&self.cfg.server)
        {
            return Some(n.notice().unwrap_or_default());
        }
        None
    }

    fn failed_before_syncing(&self, why: String, again: Duration) -> Pass {
        let status = SyncStatus::Error(why);
        note_pass(&self.root, &status, None);
        Pass { status, report: None, again }
    }

    pub(super) fn pass(&mut self, poll: Duration) -> Pass {
        self.refresh_keys();
        if let Some(why) = self.key_stuck.clone() {
            return self.failed_before_syncing(why, poll.max(Duration::from_mins(5)));
        }
        if self.shares_state() {
            export_review(&self.agent);
        }
        let now = crate::history_ops::now_ms();
        let verifying = self.verify || verify_due(self.last_pass_was_quiet, now, self.verified_at);
        self.store.verify_next = verifying;
        self.store.verify_only = verifying.then(|| {
            verify_scope(
                self.engine.state.files.values().filter(|t| !t.deleted && !t.outside).map(|t| t.path.as_str()),
                self.shares_manifest,
            )
        });
        if let Err(e) = begin_pass(&mut self.store) {
            return self.failed_before_syncing(SyncError::List(e).to_string(), poll.min(Duration::from_secs(30)));
        }
        if verifying {
            self.flush_manifest();
            self.verified_at = now;
            self.verify = false;
        }
        let held = HeldDeletes::load(&self.root);
        let mut synced = self.sync_notes(held.as_ref());
        let mut saved = self.save_notes_state();
        if synced.is_ok() {
            self.store.remember_unselected();
        }
        let lane_opened = self.open_shared_lane();
        saved = saved.and(lane_opened);
        if let Ok(report) = synced {
            let (with_lane, lane_saved) = self.sync_shared_lane(report, held.as_ref(), verifying);
            synced = with_lane;
            saved = saved.and(lane_saved);
        }
        let held_list_unsaved = self.keep_held_deletes(&synced, held.as_ref()).err();
        if self.store.shared && !self.cfg.shared_state {
            let noted = self.note_that_settings_are_shared();
            saved = saved.and(noted);
        }
        if synced.is_ok() && self.shares_state() {
            import_review(&self.agent);
        }
        let Pass { status, report, again } = match synced {
            Ok(report) => self.pass_that_synced(report, poll),
            Err(e) => self.pass_that_failed(e, held_list_unsaved, poll),
        };
        let status = match (saved, status) {
            (Err(e), SyncStatus::Synced(_) | SyncStatus::Waiting(_)) => SyncStatus::Error(format!(
                "Couldn't save what sync did in {} ({e}). Your notes are fine; sync tries again.",
                sync_dir(&self.root).display()
            )),
            (Ok(()), SyncStatus::Synced(_) | SyncStatus::Waiting(_)) if !self.store.unreadable().is_empty() => {
                SyncStatus::Error(unreadable_status(&self.store.unreadable()))
            }
            (_, s) => s,
        };
        self.last_pass_was_quiet = report.is_none() && matches!(status, SyncStatus::Synced(_));
        if self.store.manifest().is_dirty() && (self.last_pass_was_quiet || self.manifest_saved.elapsed() >= SAVE_MANIFEST_WHILE_BUSY_EVERY)
        {
            self.flush_manifest();
        }
        note_pass(&self.root, &status, report.as_ref());
        Pass { status, report, again }
    }

    fn sync_notes(&mut self, held: Option<&HeldDeletes>) -> Result<Report, SyncError> {
        self.engine.allowed_deletes = held.map_or_default(HeldDeletes::allowed_now);
        let synced = self.engine.sync(&mut self.store, self.link.transport(), &today());
        self.engine.allowed_deletes.clear();
        let Link::Remote(t) = &self.link else { return synced };
        let uploaded = t.flush();
        let report = synced?;
        uploaded.map_err(SyncError::Transport)?;
        Ok(report)
    }

    fn save_notes_state(&mut self) -> Result<(), String> {
        scrub_locked_text(&self.store.vault, &mut self.engine.state);
        let vault = self.store.vault.clone();
        let locked = move |p: &str| in_locked_folder(&vault, p);
        let committed = self.journal.commit(&self.engine.state, self.verified_at, &locked).map(|_| ());
        self.notices.extend(self.bases.take_notice());
        self.keys_not_saved.take().map_or(Ok(()), Err).and(committed)
    }

    fn open_shared_lane(&mut self) -> Result<(), String> {
        let (root, cfg) = (&self.root, &self.cfg);
        let Some(dir) = &cfg.folder else { return Ok(()) };
        if self.shared_lane.is_some() || !runs_shared_lane(root, cfg) {
            return Ok(());
        }
        let transport = FolderTransport::lane(dir, &cfg.space, cfg.device.clone(), Some(&sync_dir(root)), folder::SHARED_LANE)
            .with_keys(self.keys.clone());
        let opened = Journal::open(root, SHARED_STATE_FILE)?;
        self.notices.extend(opened.notices);
        let engine = Engine::new(cfg.space.clone(), cfg.device.clone(), cfg.device_name.clone(), self.keys.clone(), opened.state)
            .with_bases(Box::new(opened.bases.clone()));
        let store = VaultStore::with_manifest(self.vault.clone(), self.store.manifest().clone()).shared_only();
        self.shared_lane = Some(SharedLane { transport, engine, store, journal: opened.journal, bases: opened.bases });
        Ok(())
    }

    fn sync_shared_lane(
        &mut self,
        mut notes: Report,
        held: Option<&HeldDeletes>,
        verifying: bool,
    ) -> (Result<Report, SyncError>, Result<(), String>) {
        let Some(SharedLane { transport, engine, store, journal, bases }) = self.shared_lane.as_mut() else { return (Ok(notes), Ok(())) };
        engine.allowed_deletes = held.map_or_default(HeldDeletes::allowed_now);
        store.verify_next = verifying;
        let synced = begin_pass(store).map_err(SyncError::List).and_then(|()| engine.sync(store, &*transport, &today()));
        engine.allowed_deletes.clear();
        let saved = journal.commit(&engine.state, journal.verified_at(), &|_: &str| false).map(|_| ());
        self.notices.extend(bases.take_notice());
        if !self.cfg.shared_state {
            self.store.shared = true;
        }
        let with_lane = synced.map(|settings| {
            notes.pulled += settings.pulled;
            notes.pushed += settings.pushed;
            notes.merged.extend(settings.merged);
            notes.conflict_copies.extend(settings.conflict_copies);
            notes.kept_over_delete.extend(settings.kept_over_delete);
            notes.held_back.extend(settings.held_back);
            notes.skipped.extend(settings.skipped);
            notes
        });
        (with_lane, saved)
    }

    fn keep_held_deletes(&self, synced: &Result<Report, SyncError>, held: Option<&HeldDeletes>) -> Result<(), String> {
        match synced {
            Ok(_) if held.is_some() => {
                crate::dropped::leftover(std::fs::remove_file(sync_dir(&self.root).join(HELD_DELETES)));
                Ok(())
            }
            Err(SyncError::ManyDeletes { notes, .. }) => HeldDeletes::new(notes, false).keep(&self.root, held),
            Err(SyncError::SettingsDeletes { notes }) => HeldDeletes::new(notes, true).keep(&self.root, held),
            _ => Ok(()),
        }
    }

    fn note_that_settings_are_shared(&mut self) -> Result<(), String> {
        let noted = SyncConfig::load(&self.root).map_or(Ok(()), |mut now| {
            now.shared_state = true;
            now.save(&self.root)
        });
        self.cfg.shared_state = noted.is_ok();
        noted
    }

    fn pass_that_synced(&mut self, mut report: Report, poll: Duration) -> Pass {
        let (problem, waiting) = match &self.link {
            Link::Folder(t) => (t.problem(), t.waiting()),
            Link::Remote(t) => (t.problem(), t.waiting()),
            Link::Server(_) => (None, None),
        };
        let status = match (problem, waiting) {
            (Some(p), _) => SyncStatus::Error(p),
            (None, Some(w)) => SyncStatus::Waiting(w),
            (None, None) if report.more_to_send() => SyncStatus::Syncing,
            (None, None) => SyncStatus::Synced(Instant::now()),
        };
        let again = match &self.link {
            _ if report.more_to_send() => Duration::from_millis(100),
            Link::Remote(t) if t.more_to_fetch() => Duration::from_secs(1),
            _ => poll,
        };
        report.notices.append(&mut self.notices);
        Pass { status, report: (report.changed_anything() || report.has_news()).then_some(report), again }
    }

    fn pass_that_failed(&self, e: SyncError, held_list_unsaved: Option<String>, poll: Duration) -> Pass {
        let retry = Duration::from_mins(5).min(poll.max(Duration::from_secs(30)));
        let (status, again) = match e {
            SyncError::Transport(quire_sync::TransportError::Offline(e)) => {
                let pending = match &self.link {
                    Link::Remote(t) => t.pending(),
                    _ => None,
                };
                (SyncStatus::Offline(pending.unwrap_or(e)), Duration::from_secs(30).min(poll))
            }
            SyncError::Local { .. } | SyncError::Busy => (SyncStatus::Syncing, Duration::from_secs(2)),
            SyncError::Bases(_) => (SyncStatus::Error(e.to_string()), Duration::from_mins(5).min(poll.max(Duration::from_mins(1)))),
            SyncError::ManyDeletes { .. } | SyncError::SettingsDeletes { .. } => (
                SyncStatus::Error(match held_list_unsaved {
                    Some(why) => format!("{e}. Quire couldn't save the list of them ({why}), so they can't be sent yet; sync tries again."),
                    None => format!(
                        "{e}. If you deleted them on purpose, choose Send these deletes in Settings → Sync (or run `quire-cli sync allow-deletes \"{}\"`). If not, check that the vault's folder is all there (a drive or cloud folder that went missing); sync goes on by itself once the notes are back.",
                        self.root.display()
                    ),
                }),
                retry,
            ),
            e => (SyncStatus::Error(e.to_string()), retry),
        };
        Pass { status, report: None, again }
    }

    fn flush_manifest(&mut self) {
        #[expect(clippy::let_underscore_must_use, reason = "a cache that can't be written costs a slower next start, nothing else")]
        let _ = self.store.manifest().flush();
        self.manifest_saved = Instant::now();
    }
}

const SAVE_MANIFEST_WHILE_BUSY_EVERY: Duration = Duration::from_mins(5);

const VERIFY_EVERY_MS: i64 = 24 * 3_600_000;

pub(super) const fn verify_due(last_pass_was_quiet: bool, now: i64, verified_at: i64) -> bool {
    let age = now.saturating_sub(verified_at);
    (last_pass_was_quiet && age >= VERIFY_EVERY_MS) || age >= 2 * VERIFY_EVERY_MS
}

pub(super) fn verify_scope<'a>(tracked: impl Iterator<Item = &'a str>, shares_manifest: bool) -> std::collections::HashSet<String> {
    tracked.filter(|p| !(shares_manifest && quire_vault::NotePath::new(*p).is_markdown())).map(str::to_string).collect()
}

pub(super) fn unreadable_status(files: &[(String, String)]) -> String {
    let names: Vec<String> = files.iter().take(3).map(|(p, _)| format!("“{p}”")).collect();
    let more = if files.len() > 3 { format!(" and {} more", files.len() - 3) } else { String::new() };
    let why = files.first().map_or_default(|(_, e)| e.as_str());
    format!(
        "Couldn't read {}{more} ({why}), so {} until Quire can read {}. The rest of the vault synced.",
        names.join(", "),
        if files.len() == 1 { "that note doesn't sync" } else { "those notes don't sync" },
        if files.len() == 1 { "it" } else { "them" },
    )
}

impl Drop for Session {
    fn drop(&mut self) {
        #[expect(clippy::let_underscore_must_use, reason = "a cache that can't be written costs a slower next start, nothing else")]
        let _ = self.store.manifest().flush();
    }
}

pub fn export_review(agent: &quire_agent::AgentStore) -> usize {
    agent.export_shared()
}

pub fn import_review(agent: &quire_agent::AgentStore) -> quire_agent::ImportReport {
    agent.import_shared()
}

#[expect(
    clippy::let_underscore_must_use,
    reason = "only `sync status` reads it: the pass's status is told here, and the next pass writes it"
)]
fn note_pass(root: &Path, status: &SyncStatus, report: Option<&Report>) {
    let _ = LastPass::record(root, status, report);
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastPass {
    pub format: u32,
    pub at: i64,
    pub state: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default)]
    pub pulled: usize,
    #[serde(default)]
    pub pushed: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

impl LastPass {
    fn record(root: &Path, status: &SyncStatus, report: Option<&Report>) -> Result<(), String> {
        let (state, detail) = match status {
            SyncStatus::Synced(_) => ("synced", String::new()),
            SyncStatus::Waiting(w) => ("waiting", w.clone()),
            SyncStatus::Offline(e) => ("offline", e.clone()),
            SyncStatus::Error(e) => ("error", e.clone()),
            SyncStatus::Elsewhere(e) => ("elsewhere", e.clone()),
            SyncStatus::Syncing | SyncStatus::Off => ("syncing", String::new()),
        };
        let last = Self {
            format: LAST_PASS_FORMAT,
            at: crate::history_ops::now_ms(),
            state: state.into(),
            detail,
            pulled: report.map_or(0, |r| r.pulled),
            pushed: report.map_or(0, |r| r.pushed),
            conflicts: report.map_or_default(|r| r.conflict_copies.clone()),
            other: serde_json::Map::new(),
        };
        let text = serde_json::to_vec_pretty(&last).map_err(|e| e.to_string())?;
        crate::atomic::write(&sync_dir(root).join(LAST_PASS_FILE), &text, false).map_err(|e| e.to_string())
    }

    pub fn load(root: &Path) -> Option<Self> {
        let s = std::fs::read(sync_dir(root).join(LAST_PASS_FILE)).ok()?;
        serde_json::from_slice::<Self>(&s).ok().filter(|l| l.format <= LAST_PASS_FORMAT)
    }
}
