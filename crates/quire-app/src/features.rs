// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use quire_vault::VaultEvent;

use crate::commands::{Command, Owner};
use crate::decor::{Decoration, DecorationEvent, StatusItem};
use crate::document::DocId;
use crate::workspace::{UiRequest, Workspace};
use crate::{agent_state, assistant_state, canvas_state, links_state, mcp_state, nav, secure_state, switch_state, tasks_state, trust_jobs};

type DecorCache = RefCell<Option<((DocId, u64, u64), Rc<Vec<Decoration>>)>>;

#[derive(Default)]
pub struct Features {
    pub agent: agent_state::AgentState,
    pub mcp: mcp_state::McpState,
    pub trust: trust_jobs::TrustState,
    pub assistant: assistant_state::AssistantState,
    pub ai: crate::ai::LocalAiState,
    pub onboarding: crate::onboarding::OnboardingState,
    pub tasks: tasks_state::TasksState,
    pub periodic: crate::periodic::PeriodicState,
    pub srs: crate::srs_state::SrsState,
    pub meta: crate::meta_refactor::MetaState,
    pub nav: nav::NavState,
    pub git: crate::git::GitState,
    pub themes: crate::themes::ThemesState,
    pub canvas: canvas_state::CanvasState,
    pub pdf: crate::pdf_state::PdfState,
    pub citations: crate::citations::CitationsState,
    pub secure: secure_state::SecureState,
    pub links: links_state::LinksState,
    pub switch: switch_state::SwitchState,
    pub sentence_checks: crate::sentence_checks::SentenceChecks,
    pub false_claims: crate::false_claims::FalseClaimsState,
    pub read_log_notice: crate::read_log::ReadLogNotice,
    pub trash: crate::trash::TrashState,
    pub decor_generation: u64,
    decor_cache: DecorCache,
}

pub(crate) fn tick(ws: &mut Workspace, now: Instant) -> bool {
    let repaint_by_feature = [
        agent_state::tick(ws, now),
        mcp_state::tick(ws, now),
        trust_jobs::tick(ws, now),
        assistant_state::tick(ws, now),
        tasks_state::tick(ws, now),
        nav::tick(ws, now),
        canvas_state::tick(ws, now),
        secure_state::tick(ws, now),
        crate::history_ops::tick(ws, now),
        links_state::tick(ws, now),
        switch_state::tick(ws, now),
        crate::sentence_checks::tick(ws),
        crate::read_log::tick(ws),
        crate::trash::tick(ws),
    ];
    repaint_by_feature.contains(&true)
}

pub(crate) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    [
        agent_state::next_deadline(ws),
        mcp_state::next_deadline(ws),
        trust_jobs::next_deadline(ws),
        assistant_state::next_deadline(ws),
        tasks_state::next_deadline(ws),
        nav::next_deadline(ws),
        canvas_state::next_deadline(ws),
        secure_state::next_deadline(ws),
        links_state::next_deadline(ws),
        switch_state::next_deadline(ws),
        crate::sentence_checks::next_deadline(ws),
        crate::read_log::next_deadline(ws),
        crate::trash::next_deadline(ws),
    ]
    .into_iter()
    .flatten()
    .min()
}

pub(crate) fn run(ws: &mut Workspace, cmd: Command) -> Option<UiRequest> {
    match cmd.owner() {
        Owner::Agent => agent_state::run(ws, cmd),
        Owner::Mcp => mcp_state::run(ws, cmd),
        Owner::Trust => trust_jobs::run(ws, cmd),
        Owner::Assistant => assistant_state::run(ws, cmd),
        Owner::Plan => tasks_state::run(ws, cmd),
        Owner::Editor => nav::run(ws, cmd),
        Owner::Spatial => canvas_state::run(ws, cmd),
        Owner::Secure => secure_state::run(ws, cmd),
        Owner::Links => links_state::run(ws, cmd),
        Owner::Switch => switch_state::run(ws, cmd),
        Owner::Core => None,
    }
}

pub(crate) fn available(ws: &Workspace, cmd: Command) -> bool {
    match cmd.owner() {
        Owner::Core => true,
        Owner::Agent => agent_state::available(ws, cmd),
        Owner::Mcp => mcp_state::available(ws, cmd),
        Owner::Trust => trust_jobs::available(ws, cmd),
        Owner::Assistant => assistant_state::available(ws, cmd),
        Owner::Plan => tasks_state::available(ws, cmd),
        Owner::Editor => nav::available(ws, cmd),
        Owner::Spatial => canvas_state::available(ws, cmd),
        Owner::Secure => secure_state::available(ws, cmd),
        Owner::Links => links_state::available(ws, cmd),
        Owner::Switch => switch_state::available(ws, cmd),
    }
}

pub(crate) fn vault_event(ws: &mut Workspace, ev: &VaultEvent) {
    agent_state::vault_event(ws, ev);
    mcp_state::vault_event(ws, ev);
    trust_jobs::vault_event(ws, ev);
    assistant_state::vault_event(ws, ev);
    tasks_state::vault_event(ws, ev);
    nav::vault_event(ws, ev);
    canvas_state::vault_event(ws, ev);
    secure_state::vault_event(ws, ev);
    links_state::vault_event(ws, ev);
    switch_state::vault_event(ws, ev);
}

pub(crate) fn vault_opened(ws: &mut Workspace) {
    agent_state::vault_opened(ws);
    mcp_state::vault_opened(ws);
    trust_jobs::vault_opened(ws);
    assistant_state::vault_opened(ws);
    tasks_state::vault_opened(ws);
    nav::vault_opened(ws);
    canvas_state::vault_opened(ws);
    secure_state::vault_opened(ws);
    links_state::vault_opened(ws);
    switch_state::vault_opened(ws);
    crate::read_log::vault_opened(ws);
    crate::housekeeping::vault_opened(ws);
}

impl Workspace {
    pub fn command_available(&self, cmd: Command) -> bool {
        available(self, cmd)
    }

    pub fn decorations(&self, doc: DocId) -> Rc<Vec<Decoration>> {
        let Some(d) = self.doc(doc) else { return Rc::default() };
        let key = (doc, d.revision(), self.features.decor_generation);
        if let Some((k, v)) = self.features.decor_cache.borrow().as_ref()
            && *k == key
        {
            return Rc::clone(v);
        }
        let mut out = Vec::new();
        agent_state::decorations(self, d, &mut out);
        mcp_state::decorations(self, d, &mut out);
        trust_jobs::decorations(self, d, &mut out);
        assistant_state::decorations(self, d, &mut out);
        tasks_state::decorations(self, d, &mut out);
        nav::decorations(self, d, &mut out);
        canvas_state::decorations(self, d, &mut out);
        links_state::decorations(self, d, &mut out);
        switch_state::decorations(self, d, &mut out);
        let out = Rc::new(out);
        *self.features.decor_cache.borrow_mut() = Some((key, Rc::clone(&out)));
        out
    }

    pub fn decoration_event(&mut self, ev: &DecorationEvent) {
        match ev.action.owner {
            Owner::Agent => agent_state::decoration_event(self, ev),
            Owner::Mcp => mcp_state::decoration_event(self, ev),
            Owner::Trust => trust_jobs::decoration_event(self, ev),
            Owner::Assistant => assistant_state::decoration_event(self, ev),
            Owner::Plan => tasks_state::decoration_event(self, ev),
            Owner::Editor => nav::decoration_event(self, ev),
            Owner::Spatial => canvas_state::decoration_event(self, ev),
            Owner::Links => links_state::decoration_event(self, ev),
            Owner::Switch => switch_state::decoration_event(self, ev),
            Owner::Secure | Owner::Core => {}
        }
        self.features.decor_generation += 1;
    }

    pub fn status_items(&self) -> Vec<StatusItem> {
        let mut out = Vec::new();
        agent_state::status(self, &mut out);
        mcp_state::status(self, &mut out);
        trust_jobs::status(self, &mut out);
        assistant_state::status(self, &mut out);
        tasks_state::status(self, &mut out);
        nav::status(self, &mut out);
        canvas_state::status(self, &mut out);
        secure_state::status(self, &mut out);
        links_state::status(self, &mut out);
        switch_state::status(self, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;
    use crate::vault::Vault;

    #[test]
    fn every_feature_command_reaches_its_owner_without_panicking() {
        let mut ws = Workspace::new(Settings::default());
        ws.attach_vault(Vault::in_memory(&[("A.md", "# A\n")]));
        ws.open_note(&"A.md".into());
        for c in crate::COMMANDS.iter().filter(|c| c.command.owner() != Owner::Core) {
            let notices = ws.notices.len();
            match ws.run(c.command) {
                Some(UiRequest::Feature(cmd)) => assert_eq!(cmd, c.command),
                Some(other) => panic!("{:?} asked for {other:?}", c.command),
                None => assert!(ws.notices.len() > notices || ws.notices.len() == 20, "{:?} said nothing", c.command),
            }
        }
    }

    #[test]
    fn decorations_are_cached_per_revision() {
        let mut ws = Workspace::new(Settings::default());
        ws.attach_vault(Vault::in_memory(&[("A.md", "# A\n")]));
        let id = ws.open_note(&"A.md".into()).unwrap();
        let a = ws.decorations(id);
        assert!(Rc::ptr_eq(&a, &ws.decorations(id)));
        assert!(a.is_empty());
        assert_eq!(ws.status_items(), []);
        ws.decoration_event(&DecorationEvent { doc: id, action: crate::decor::ActionId { owner: Owner::Agent, id: 1 }, line: 0 });
        assert!(!Rc::ptr_eq(&a, &ws.decorations(id)), "an event refreshes decorations");
    }
}
