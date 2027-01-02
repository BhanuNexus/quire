use super::journal::{Journal, PackBases};
use super::{
    Arc, BTreeMap, Deserialize, DeviceSecret, Duration, Engine, FolderTransport, HELD_DELETES, Hardening, HeldDeletes, HttpTransport,
    Instant, KeySet, LanePos, ObjectStore, Path, PathBuf, Pins, RemoteProfile, RemoteSecret, RemoteTransport, Report, SHARED_STATE_FILE,
    Serialize, SpaceAdmin, SyncConfig, SyncLock, SyncStatus, Transport, Vault, VaultKey, VaultStore, begin_pass, folder, harden,
    in_locked_folder, runs_shared_lane, scrub_locked_text, secrets, state_file, sync_dir, today, token_name,
};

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
    lane: Option<(FolderTransport, Engine, VaultStore)>,
    lane_journal: Option<(Journal, PackBases)>,
    agent: quire_agent::AgentStore,
    keys: KeySet,
    secret: Option<DeviceSecret>,
    pins: Pins,
    refreshed: bool,
    key_news: bool,
    pub(super) key_stuck: Option<String>,
    compacted: bool,
    notices: Vec<String>,
    key_unkept: bool,
    unsaved: Option<String>,
    verified_at: i64,
    pub(super) verify: bool,
    shares_manifest: bool,
    quiet: bool,
    manifest_saved: Instant,
    _lock: SyncLock,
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
            lane: None,
            lane_journal: None,
            agent,
            keys,
            secret,
            pins,
            refreshed: false,
            key_news: false,
            key_stuck: None,
            compacted: false,
            key_unkept: false,
            unsaved: None,
            notices: opened.notices.into_iter().chain(selection_warnings).collect(),
            verified_at,
            verify: false,
            shares_manifest,
            quiet: true,
            manifest_saved: Instant::now(),
            _lock: lock,
        })
    }

    pub(super) fn refresh_keys(&mut self) {
        self.unsaved = None;
        if let Link::Server(_) = &self.link
            && !Hardening::load(&self.root).device_token
        {
            self.enroll();
        }
        let mut h = Hardening::load(&self.root);
        match self.link.admin().level() {
            Ok(l) if l < h.level => {
                self.key_stuck = Some(folder::LOWERED.to_string());
                return;
            }
            Ok(l) if l > h.level => {
                h.level = l;
                self.unsaved = h.save(&self.root).err();
            }
            Err(quire_sync::TransportError::Refused(why)) if why == folder::LOWERED => {
                self.key_stuck = Some(why);
                return;
            }
            Ok(_) | Err(_) => {}
        }
        match &self.link {
            Link::Folder(t) => t.set_floor(h.level),
            Link::Remote(t) => t.set_floor(h.level),
            Link::Server(_) => {}
        }
        if let Some((t, _, _)) = &self.lane {
            t.set_floor(h.level);
        }
        self.key_news |= match &self.link {
            Link::Remote(t) => t.take_key_news(),
            _ => true,
        };
        if !self.key_news && self.refreshed {
            return;
        }
        let Some(secret) = self.secret.clone() else { return };
        let admin = self.link.admin();
        let lanes = |lane: Option<&(FolderTransport, Engine, VaultStore)>| -> BTreeMap<String, LanePos> {
            lane.and_then(|(t, _, _)| t.own_end().ok()).map_or_default(|p| BTreeMap::from([(folder::SHARED_LANE.to_string(), p)]))
        };
        if !self.refreshed {
            let said = quire_sync::admin::publish_self(
                admin,
                &self.cfg.space,
                &self.cfg.device,
                &secret,
                &self.cfg.device_name,
                &self.keys,
                &lanes(self.lane.as_ref()),
            );
            self.refreshed = !matches!(said, Err(quire_sync::TransportError::Offline(_)));
        }
        let before = self.pins.clone();
        let Ok(r) = quire_sync::admin::refresh_keys_trusting(
            admin,
            &self.cfg.space,
            &self.cfg.device,
            Some(&secret),
            &self.keys,
            &mut self.pins,
            &h.trust,
        ) else {
            return;
        };
        self.key_news = false;
        if self.pins != before
            && let Err(e) = harden::save_pins(&self.root, &self.pins)
        {
            self.pins = before;
            self.key_news = true;
            self.unsaved = Some(e);
        }
        if r.keys.current() > self.keys.current() || self.key_unkept {
            let kept = harden::store_keys(&self.cfg.space, &r.keys);
            self.key_unkept = kept.is_err();
            self.key_news |= self.key_unkept;
            if let Err(e) = kept {
                self.unsaved = Some(format!("the vault's new key: {e}"));
            }
            if let Some(k) = r.keys.current_raw() {
                self.key = k.clone();
            }
            let said = quire_sync::admin::publish_self(
                admin,
                &self.cfg.space,
                &self.cfg.device,
                &secret,
                &self.cfg.device_name,
                &r.keys,
                &lanes(self.lane.as_ref()),
            );
            self.refreshed = !matches!(said, Err(quire_sync::TransportError::Offline(_)));
        }
        self.keys = r.keys.clone();
        self.engine.set_keys(r.keys.clone());
        admin.set_removed(harden::removed_lanes(&r.removed, ""));
        admin.set_rules(r.rules(""));
        if let Some((t, e, _)) = self.lane.as_mut() {
            t.set_keys(r.keys.clone());
            t.set_removed(harden::removed_lanes(&r.removed, folder::SHARED_LANE));
            t.set_rules(r.rules(folder::SHARED_LANE));
            e.set_keys(r.keys.clone());
        }
        self.key_stuck = r.stuck.map(|(_, why)| quire_sync::admin::stuck_notice(&why));
    }

    fn enroll(&mut self) {
        let store = secrets::store();
        let Some(token) = store.get(&token_name(&self.cfg.space)) else { return };
        if token.starts_with("qd_") {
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
                if let Some((lane, _, _)) = &self.lane {
                    let c = lane.compact(policy, None, force).map_err(|e| e.to_string())?;
                    let _ = lane.tidy();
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
        if self.compacted || matches!(self.link, Link::Server(_)) {
            return;
        }
        self.compacted = true;
        let h = Hardening::load(&self.root);
        if quire_base::time::now_ms().div_euclid(1000) - h.last_compact < 24 * 3600 {
            return;
        }
        #[expect(clippy::let_underscore_must_use, reason = "tried again a day later; \"Compact now\" says what fails")]
        let _ = self.compact(false);
    }

    fn shares_state(&self) -> bool {
        self.cfg.shared_state || self.store.shared || self.lane.is_some() || runs_shared_lane(&self.root, &self.cfg)
    }

    pub(super) fn too_old(&self) -> Option<String> {
        if let Link::Server(_) = &self.link
            && let Ok(n @ quire_sync::Negotiated::TooOld { .. }) = HttpTransport::negotiate(&self.cfg.server)
        {
            return Some(n.notice().unwrap_or_default());
        }
        None
    }

    pub(super) fn pass(&mut self, poll: Duration) -> Pass {
        self.refresh_keys();
        if let Some(why) = self.key_stuck.clone() {
            let status = SyncStatus::Error(why);
            note_pass(&self.root, &status, None);
            return Pass { status, report: None, again: poll.max(Duration::from_mins(5)) };
        }
        if self.shares_state() {
            export_review(&self.agent);
        }
        let (root, cfg) = (&self.root, &self.cfg);
        let now = crate::history_ops::now_ms();
        let verifying = self.verify || verify_due(self.quiet, now, self.verified_at);
        self.store.verify_next = verifying;
        self.store.verify_only = verifying.then(|| {
            verify_scope(
                self.engine.state.files.values().filter(|t| !t.deleted && !t.outside).map(|t| t.path.as_str()),
                self.shares_manifest,
            )
        });
        if let Err(e) = begin_pass(&mut self.store) {
            let status = SyncStatus::Error(quire_sync::SyncError::List(e).to_string());
            note_pass(&self.root, &status, None);
            return Pass { status, report: None, again: poll.min(Duration::from_secs(30)) };
        }
        if verifying {
            #[expect(clippy::let_underscore_must_use, reason = "a cache that can't be written costs a slower next start, nothing else")]
            let _ = self.store.manifest().flush();
            self.manifest_saved = Instant::now();
            self.verified_at = now;
            self.verify = false;
        }
        let held = HeldDeletes::load(root);
        self.engine.allowed_deletes = held.as_ref().map_or_default(HeldDeletes::allowed_now);
        let mut res = self.engine.sync(&mut self.store, self.link.transport(), &today());
        if let Link::Remote(t) = &self.link {
            let flushed = t.flush();
            if res.is_ok()
                && let Err(e) = flushed
            {
                res = Err(quire_sync::SyncError::Transport(e));
            }
        }
        scrub_locked_text(&self.store.vault, &mut self.engine.state);
        let vault = self.store.vault.clone();
        let locked = move |p: &str| in_locked_folder(&vault, p);
        let committed = self.journal.commit(&self.engine.state, self.verified_at, &locked).map(|_| ());
        let mut saved = self.unsaved.take().map_or(Ok(()), Err).and(committed);
        self.notices.extend(self.bases.take_notice());
        if res.is_ok() {
            self.store.remember_unselected();
        }
        self.engine.allowed_deletes.clear();
        if self.lane.is_none()
            && runs_shared_lane(root, cfg)
            && let Some(dir) = &cfg.folder
        {
            let t = FolderTransport::lane(dir, &cfg.space, cfg.device.clone(), Some(&sync_dir(root)), folder::SHARED_LANE)
                .with_keys(self.keys.clone());
            match Journal::open(root, SHARED_STATE_FILE) {
                Ok(opened) => {
                    self.notices.extend(opened.notices);
                    let e = Engine::new(cfg.space.clone(), cfg.device.clone(), cfg.device_name.clone(), self.keys.clone(), opened.state)
                        .with_bases(Box::new(opened.bases.clone()));
                    let st = VaultStore::with_manifest(self.vault.clone(), self.store.manifest().clone()).shared_only();
                    self.lane = Some((t, e, st));
                    self.lane_journal = Some((opened.journal, opened.bases));
                }
                Err(e) => saved = saved.and(Err(e)),
            }
        }
        if let Some((t, e, st)) = self.lane.as_mut()
            && res.is_ok()
        {
            e.allowed_deletes = held.as_ref().map_or_default(HeldDeletes::allowed_now);
            st.verify_next = verifying;
            let r = begin_pass(st).map_err(quire_sync::SyncError::List).and_then(|()| e.sync(st, &*t, &today()));
            e.allowed_deletes.clear();
            if let Some((j, b)) = self.lane_journal.as_mut() {
                let lane_saved = j.commit(&e.state, j.verified_at(), &|_: &str| false).map(|_| ());
                saved = saved.and(lane_saved);
                self.notices.extend(b.take_notice());
            }
            res = match (res, r) {
                (Ok(mut a), Ok(b)) => {
                    a.pulled += b.pulled;
                    a.pushed += b.pushed;
                    a.merged.extend(b.merged);
                    a.conflict_copies.extend(b.conflict_copies);
                    a.kept_over_delete.extend(b.kept_over_delete);
                    a.held_back.extend(b.held_back);
                    a.skipped.extend(b.skipped);
                    Ok(a)
                }
                (Err(e), _) | (_, Err(e)) => Err(e),
            };
            if !cfg.shared_state {
                self.store.shared = true;
            }
        }
        let mut held_unsaved = None;
        match &res {
            Ok(_) if held.is_some() => {
                crate::dropped::leftover(std::fs::remove_file(sync_dir(root).join(HELD_DELETES)));
            }
            Err(quire_sync::SyncError::ManyDeletes { notes, .. }) => {
                held_unsaved = HeldDeletes::new(notes, false).keep(root, held.as_ref()).err();
            }
            Err(quire_sync::SyncError::SettingsDeletes { notes }) => {
                held_unsaved = HeldDeletes::new(notes, true).keep(root, held.as_ref()).err();
            }
            _ => {}
        }
        if self.store.shared && !self.cfg.shared_state {
            let noted = SyncConfig::load(&self.root).map_or(Ok(()), |mut now| {
                now.shared_state = true;
                now.save(&self.root)
            });
            self.cfg.shared_state = noted.is_ok();
            saved = saved.and(noted);
        }
        if res.is_ok() && self.shares_state() {
            import_review(&self.agent);
        }
        let (status, report, again) = match res {
            Ok(mut report) => {
                let status = match &self.link {
                    Link::Folder(dir) => match (dir.problem(), dir.waiting()) {
                        (Some(p), _) => SyncStatus::Error(p),
                        (None, Some(w)) => SyncStatus::Waiting(w),
                        (None, None) => SyncStatus::Synced(Instant::now()),
                    },
                    Link::Remote(t) => match (t.problem(), t.waiting()) {
                        (Some(p), _) => SyncStatus::Error(p),
                        (None, Some(w)) => SyncStatus::Waiting(w),
                        (None, None) => SyncStatus::Synced(Instant::now()),
                    },
                    Link::Server(_) => SyncStatus::Synced(Instant::now()),
                };
                let again = match &self.link {
                    _ if report.more_to_send() => Duration::from_millis(100),
                    Link::Remote(t) if t.more_to_fetch() => Duration::from_secs(1),
                    _ => poll,
                };
                let status = if report.more_to_send() && matches!(status, SyncStatus::Synced(_)) { SyncStatus::Syncing } else { status };
                report.notices.append(&mut self.notices);
                (status, (report.changed_anything() || report.has_news()).then_some(report), again)
            }
            Err(quire_sync::SyncError::Transport(quire_sync::TransportError::Offline(e))) => {
                let e = match &self.link {
                    Link::Remote(t) => t.pending().unwrap_or(e),
                    _ => e,
                };
                (SyncStatus::Offline(e), None, Duration::from_secs(30).min(poll))
            }
            Err(quire_sync::SyncError::Local { .. } | quire_sync::SyncError::Busy) => (SyncStatus::Syncing, None, Duration::from_secs(2)),
            Err(e @ quire_sync::SyncError::Bases(_)) => {
                (SyncStatus::Error(e.to_string()), None, Duration::from_mins(5).min(poll.max(Duration::from_mins(1))))
            }
            Err(e @ (quire_sync::SyncError::ManyDeletes { .. } | quire_sync::SyncError::SettingsDeletes { .. }))
                if held_unsaved.is_some() =>
            {
                (
                    SyncStatus::Error(format!(
                        "{e}. Quire couldn't save the list of them ({}), so they can't be sent yet; sync tries again.",
                        held_unsaved.unwrap_or_default()
                    )),
                    None,
                    Duration::from_mins(5).min(poll.max(Duration::from_secs(30))),
                )
            }
            Err(e @ (quire_sync::SyncError::ManyDeletes { .. } | quire_sync::SyncError::SettingsDeletes { .. })) => (
                SyncStatus::Error(format!(
                    "{e}. If you deleted them on purpose, choose Send these deletes in Settings → Sync (or run `quire-cli sync allow-deletes \"{}\"`). If not, check that the vault's folder is all there (a drive or cloud folder that went missing); sync goes on by itself once the notes are back.",
                    root.display()
                )),
                None,
                Duration::from_mins(5).min(poll.max(Duration::from_secs(30))),
            ),
            Err(e) => (SyncStatus::Error(e.to_string()), None, Duration::from_mins(5).min(poll.max(Duration::from_secs(30)))),
        };
        let status = match (saved, status) {
            (Err(e), SyncStatus::Synced(_) | SyncStatus::Waiting(_)) => SyncStatus::Error(format!(
                "Couldn't save what sync did in {} ({e}). Your notes are fine; sync tries again.",
                sync_dir(root).display()
            )),
            (Ok(()), SyncStatus::Synced(_) | SyncStatus::Waiting(_)) if !self.store.unreadable().is_empty() => {
                SyncStatus::Error(unreadable_status(&self.store.unreadable()))
            }
            (_, s) => s,
        };
        self.quiet = report.is_none() && matches!(status, SyncStatus::Synced(_));
        self.save_manifest();
        note_pass(&self.root, &status, report.as_ref());
        Pass { status, report, again }
    }
}

const VERIFY_EVERY_MS: i64 = 24 * 3_600_000;

pub(super) const fn verify_due(quiet: bool, now: i64, verified_at: i64) -> bool {
    let age = now.saturating_sub(verified_at);
    (quiet && age >= VERIFY_EVERY_MS) || age >= 2 * VERIFY_EVERY_MS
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

impl Session {
    fn save_manifest(&mut self) {
        let m = self.store.manifest();
        if m.is_dirty() && (self.quiet || self.manifest_saved.elapsed() >= Duration::from_mins(5)) {
            #[expect(clippy::let_underscore_must_use, reason = "a cache that can't be written costs a slower next start, nothing else")]
            let _ = m.flush();
            self.manifest_saved = Instant::now();
        }
    }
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
            format: 1,
            at: crate::history_ops::now_ms(),
            state: state.into(),
            detail,
            pulled: report.map_or(0, |r| r.pulled),
            pushed: report.map_or(0, |r| r.pushed),
            conflicts: report.map_or_default(|r| r.conflict_copies.clone()),
            other: serde_json::Map::new(),
        };
        let text = serde_json::to_vec_pretty(&last).map_err(|e| e.to_string())?;
        crate::atomic::write(&sync_dir(root).join("last.json"), &text, false).map_err(|e| e.to_string())
    }

    pub fn load(root: &Path) -> Option<Self> {
        let s = std::fs::read(sync_dir(root).join("last.json")).ok()?;
        serde_json::from_slice::<Self>(&s).ok().filter(|l| l.format <= 1)
    }
}
