// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quire_index::IndexService;
use quire_intel::llm::LanguageModel;
use quire_vault::{NotePath, Vault, VaultWatcher};

use crate::commands::Command;
use crate::document::{DocId, Document};
use crate::settings::Settings;

mod assist;
mod html_export;
mod insights;
mod links;
mod moves;
mod outside_changes;
mod run;
mod saving;
mod sessions;
mod tabs;
mod typing;
mod vaults;

pub use assist::AssistResult;
pub use insights::Insights;
pub use saving::title_from_text;

use assist::PendingAssist;
use insights::{InsightsCache, InsightsJob};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub struct Notice {
    pub level: NoticeLevel,
    pub text: String,
    pub at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiRequest {
    QuickOpen,
    CommandPalette,
    Search,
    SearchFor(String),
    Rename,
    PickTemplate,
    OpenVault,
    ConfirmDelete,
    ShowTasks,
    Find,
    VaultReplace,
    Ask,
    Editor(Command),
    Settings,
    History,
    Import,
    Publish,
    NewProject,
    Shortcuts,
    Tour,
    SyncConflicts,
    SyncSettings,
    NewInFolder,
    MoveNote,
    Split,
    SideBySide(NotePath, NotePath),
    Graph,
    Copy(String),
    CopyHtml(crate::copy_html::CopiedHtml),
    Capture,
    Feature(Command),
    RevealCaret,
    OpenFile(NotePath),
}

pub struct Workspace {
    pub settings: Settings,
    pub focus_mode: bool,
    pub(crate) vault: Option<Vault>,
    vault_root: Option<PathBuf>,
    single_file: Option<PathBuf>,
    pub(crate) index: Arc<IndexService>,
    manifest: Option<quire_vault::changes::Manifest>,
    pub(crate) verify: crate::manifest_verify::VerifyState,
    pub(crate) watcher: Option<VaultWatcher>,
    pub(crate) deferred_start: bool,
    pub(crate) docs: Vec<Document>,
    pub(crate) active: Option<usize>,
    next_id: u64,
    pub(crate) notices: Vec<Notice>,
    pub(crate) assistant: Arc<dyn LanguageModel>,
    pending_assist: Option<PendingAssist>,
    pub assist_result: Option<AssistResult>,
    insights_cache: InsightsCache,
    insights_job: InsightsJob,
    #[cfg(feature = "typeset")]
    pub(crate) pdf_job: crate::export_pdf::PdfJob,
    pub(crate) history: crate::history_ops::HistoryWriter,
    pub(crate) origins: crate::origins::OriginsShown,
    pub find: crate::find_state::FindState,
    pub ask: crate::ask_state::AskState,
    pub(crate) file_cache: crate::attach::FileCache,
    pub(crate) view_cache: crate::properties::ViewCache,
    recent: Vec<NotePath>,
    pub(crate) conflict_count_cache: std::cell::Cell<Option<(u64, usize)>>,
    pub updates: crate::updates::UpdateState,
    pub sync: crate::vault_sync::SyncHandle,
    pub features: crate::features::Features,
    pub jobs: crate::jobs::JobRunner,
    pub(crate) agent: Option<quire_agent::AgentStore>,
    device: quire_agent::DeviceInfo,
    ui_requests: Vec<UiRequest>,
    pub(crate) chat: Option<Arc<dyn quire_intel::chat::ChatModel>>,
    pub(crate) chat_generation: u64,
}

impl Workspace {
    pub fn new(settings: Settings) -> Self {
        let assistant = crate::ai::make_assistant(&settings);
        let chat = crate::ai::chat_model(&settings);
        Self {
            settings,
            focus_mode: false,
            vault: None,
            vault_root: None,
            single_file: None,
            index: Arc::new(IndexService::spawn()),
            manifest: None,
            verify: crate::manifest_verify::VerifyState::default(),
            watcher: None,
            deferred_start: false,
            docs: Vec::new(),
            active: None,
            next_id: 1,
            notices: Vec::new(),
            assistant,
            pending_assist: None,
            assist_result: None,
            insights_cache: RefCell::new(None),
            insights_job: RefCell::new(None),
            #[cfg(feature = "typeset")]
            pdf_job: None,
            history: crate::history_ops::HistoryWriter::spawn(),
            origins: crate::origins::OriginsShown::default(),
            find: crate::find_state::FindState::default(),
            ask: crate::ask_state::AskState::default(),
            file_cache: crate::attach::FileCache::default(),
            view_cache: crate::properties::ViewCache::default(),
            recent: Vec::new(),
            conflict_count_cache: std::cell::Cell::new(None),
            updates: crate::updates::UpdateState::default(),
            sync: crate::vault_sync::SyncHandle::default(),
            features: crate::features::Features::default(),
            jobs: crate::jobs::JobRunner::new(),
            agent: None,
            device: crate::device::this_device(),
            ui_requests: Vec::new(),
            chat,
            chat_generation: 0,
        }
    }

    pub fn request_ui(&mut self, req: UiRequest) {
        self.ui_requests.push(req);
    }

    pub fn take_ui_requests(&mut self) -> Vec<UiRequest> {
        std::mem::take(&mut self.ui_requests)
    }

    pub const fn ui_requested(&self) -> bool {
        !self.ui_requests.is_empty()
    }

    pub const fn device(&self) -> &quire_agent::DeviceInfo {
        &self.device
    }

    pub const fn agent_store(&self) -> Option<&quire_agent::AgentStore> {
        self.agent.as_ref()
    }

    pub fn notify(&mut self, level: NoticeLevel, text: impl Into<String>) {
        self.notices.push(Notice { level, text: text.into(), at: Instant::now() });
        if self.notices.len() > 20 {
            self.notices.remove(0);
        }
    }

    pub fn save_settings(&mut self) {
        if let Err(e) = self.settings.save() {
            self.notify(
                NoticeLevel::Error,
                format!("Couldn't save your settings: {e}. This change may be gone the next time Quire starts."),
            );
        }
    }

    pub fn notices(&self, max_age: Duration) -> impl Iterator<Item = &Notice> {
        let now = Instant::now();
        self.notices.iter().filter(move |n| now.duration_since(n.at) < max_age)
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        #[cfg(feature = "typeset")]
        let mut changed = self.poll_pdf_job();
        #[cfg(not(feature = "typeset"))]
        let mut changed = false;
        self.track_recent();
        let delay = Duration::from_millis(self.settings.autosave_ms);
        let due: Vec<DocId> = self
            .docs
            .iter()
            .filter(|d| d.path.is_some() && d.is_dirty() && !d.conflict && d.last_edit().is_some_and(|t| now.duration_since(t) >= delay))
            .filter(|d| d.save_retry.is_none_or(|(at, _)| now >= at))
            .map(|d| d.id)
            .collect();
        for id in due {
            changed |= self.save(id);
        }
        let unnamed: Vec<DocId> = self.docs.iter().filter(|d| d.auto_name && !d.is_dirty()).map(|d| d.id).collect();
        for id in unnamed {
            let before = self.doc(id).and_then(|d| d.path.clone());
            self.auto_name(id, false);
            changed |= self.doc(id).and_then(|d| d.path.clone()) != before;
        }
        changed |= self.process_vault_events();
        if self.file_list_pending() {
            self.refresh_file_cache();
            changed |= !self.file_list_pending();
        }
        changed |= self.poll_assist();
        changed |= self.poll_ask();
        self.maybe_check_updates();
        changed |= self.poll_updates();
        changed |= self.poll_sync();
        let pause = Duration::from_millis(self.settings.jobs.pause_on_typing_ms);
        self.jobs.set_user_active(self.docs.iter().filter_map(Document::last_edit).any(|t| now.saturating_duration_since(t) < pause));
        changed |= crate::features::tick(self, now);
        crate::manifest_verify::tick(self, now);
        changed
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        let delay = Duration::from_millis(self.settings.autosave_ms);
        let autosave = self
            .docs
            .iter()
            .filter(|d| d.path.is_some() && d.is_dirty())
            .filter_map(|d| d.last_edit().map(|t| (t + delay).max(d.save_retry.map_or(t, |(at, _)| at))))
            .min();
        let listing = self.file_list_pending().then(|| Instant::now() + Duration::from_millis(50));
        let setup = self.sync_setup_running().map(|_| Instant::now() + Duration::from_millis(100));
        let verify = crate::manifest_verify::next_deadline(self);
        autosave.into_iter().chain(listing).chain(setup).chain(verify).chain(crate::features::next_deadline(self)).min()
    }
}
