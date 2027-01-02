// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

pub mod wiki;
mod wiki_job;

use std::time::Instant;

use quire_vault::VaultEvent;

use crate::Command;
use crate::decor::{Decoration, DecorationEvent, StatusItem};
use crate::document::Document;
use crate::workspace::{UiRequest, Workspace};

const DOWNLOAD_PROGRESS_POLL: std::time::Duration = std::time::Duration::from_millis(250);

#[derive(Default)]
pub struct AssistantState {
    wiki: Option<wiki_job::Handle>,
    pub ingest_source: Option<quire_vault::NotePath>,
}

impl std::fmt::Debug for AssistantState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssistantState").field("ingest_source", &self.ingest_source).finish_non_exhaustive()
    }
}

pub(crate) fn tick(ws: &mut Workspace, now: Instant) -> bool {
    let _ = now;
    crate::onboarding::tick(ws);
    crate::ai::ocr::tick(ws);
    if let Some(h) = &ws.features.assistant.wiki {
        let busy = ws.docs().iter().any(|d| d.path.as_ref().is_some_and(|p| p.as_str() == wiki::INDEX) && d.is_dirty());
        h.set_index_open_dirty(busy);
    }
    let downloads_changed = ws.ai_tick();
    crate::ai::engine_need::tick(ws);
    downloads_changed
}

pub(crate) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    ws.features.ai.busy().then(|| Instant::now() + DOWNLOAD_PROGRESS_POLL)
}

pub(crate) const fn available(ws: &Workspace, cmd: Command) -> bool {
    match cmd {
        Command::AiSetup | Command::AiPack => true,
        Command::ToggleAgentPanel => ws.settings.agent_panel.enabled,
        Command::IngestIntoWiki => ws.agent.is_some() && !crate::secure_state::ai_off_applied(ws),
        Command::ConnectExternalAgent => ws.agent.is_some(),
        Command::RecordVoiceNote => ws.vault.is_some() && ws.features.ai.voice.can_record,
        _ => false,
    }
}

#[expect(clippy::unnecessary_wraps, reason = "the features hub's signature: other owners return `None` for some commands")]
pub(crate) fn run(ws: &mut Workspace, cmd: Command) -> Option<UiRequest> {
    use Command as C;
    match cmd {
        C::IngestIntoWiki => {
            ws.features.assistant.ingest_source = ws.active_doc().and_then(|d| d.path.clone()).filter(|p| !wiki::is_page(p));
            Some(UiRequest::Feature(cmd))
        }
        _ => Some(UiRequest::Feature(cmd)),
    }
}

pub(crate) fn decorations(ws: &Workspace, doc: &Document, out: &mut Vec<Decoration>) {
    let _ = (ws, doc, out);
}

pub(crate) fn decoration_event(ws: &mut Workspace, ev: &DecorationEvent) {
    let _ = (ws, ev);
}

#[expect(clippy::needless_pass_by_ref_mut, reason = "the features hub's signature")]
pub(crate) fn vault_event(ws: &mut Workspace, ev: &VaultEvent) {
    if let (Some(h), VaultEvent::Changed(p) | VaultEvent::Removed(p)) = (&ws.features.assistant.wiki, ev)
        && wiki::is_page(p)
    {
        h.touch();
    }
    crate::ai::ocr::vault_event(ws, ev);
}

pub(crate) fn vault_opened(ws: &mut Workspace) {
    ws.features.assistant = AssistantState::default();
    crate::ai::ocr::reset(ws);
    if ws.agent.is_some() {
        let (job, handle) = wiki_job::WikiJob::new(ws.device().id.clone());
        ws.jobs.add(Box::new(job));
        ws.features.assistant.wiki = Some(handle);
    }
    ws.refresh_job_chat();
}

pub(crate) fn status(ws: &Workspace, out: &mut Vec<StatusItem>) {
    let _ = (ws, out);
}
