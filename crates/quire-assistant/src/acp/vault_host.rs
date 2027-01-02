// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::{Path, PathBuf};

use quire_agent::{Actor, AgentStore, Change, ChangeSet, ContentHash, OpKind, SubmitOutcome, Trust};
use quire_app::intel::chat::CancelFlag;
use quire_app::vault::NotePath;

use super::{AcpEvent, AcpHost, PermissionAnswer, PermissionRequest};

pub struct VaultHost<'a> {
    pub agent: &'a AgentStore,
    pub actor: Actor,
    pub root: PathBuf,
    pub ask: &'a mut dyn FnMut(&PermissionRequest, &CancelFlag) -> PermissionAnswer,
    pub events: &'a mut dyn FnMut(AcpEvent),
}

impl VaultHost<'_> {
    fn note_path(&self, path: &str) -> Result<NotePath, String> {
        let p = Path::new(path);
        let is_vault_relative = !p.is_absolute() && !p.has_root();
        let rel = if is_vault_relative {
            p.to_path_buf()
        } else {
            let root = self.root.canonicalize().unwrap_or_else(|_| self.root.clone());
            let full = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
            let full = if full.exists() {
                full
            } else {
                p.parent()
                    .and_then(|d| d.canonicalize().ok())
                    .map_or_else(|| p.to_path_buf(), |d| d.join(p.file_name().unwrap_or_default()))
            };
            full.strip_prefix(&root).map(Path::to_path_buf).map_err(|_| "Quire only shares files in this vault".to_string())?
        };
        let s = rel.to_string_lossy().replace('\\', "/");
        quire_agent::canonical_path(&NotePath::from(s.as_str())).map_err(|e| e.to_string())
    }
}

impl AcpHost for VaultHost<'_> {
    fn read_text_file(&mut self, path: &str, line: Option<u64>, limit: Option<u64>) -> Result<String, String> {
        let np = match self.note_path(path) {
            Ok(p) => p,
            Err(why) => {
                (self.events)(AcpEvent::Refused { path: path.into(), why: why.clone() });
                return Err(why);
            }
        };
        let np = match self.agent.guard(&self.actor, &np, OpKind::Read) {
            Ok(p) => p,
            Err(e) => {
                let why = match e {
                    quire_agent::WriteError::PermissionDenied { .. } => format!("{np} is private: the vault's agent policy hides it"),
                    other => other.to_string(),
                };
                (self.events)(AcpEvent::Refused { path: np.to_string(), why: why.clone() });
                return Err(why);
            }
        };
        let text = match self.agent.pending_text(&self.actor, &np) {
            Some((t, _)) => t,
            None => self.agent.vault().read(&np).map_err(|e| e.to_string())?,
        };
        let trust = self.agent.gave(&self.actor, &np, &text);
        let start = line.map_or(0, |l| l.saturating_sub(1) as usize);
        let part: String = match (line, limit) {
            (None, None) => text.clone(),
            _ => text.split_inclusive('\n').skip(start).take(limit.map_or(usize::MAX, |l| l as usize)).collect(),
        };
        if trust == Trust::Untrusted {
            let origin =
                quire_app::markdown::frontmatter::parse(&text).and_then(|fm| fm.get("source").and_then(|v| v.as_str().map(str::to_string)));
            return Ok(quire_agent::fence::fence_untrusted(np.as_str(), origin.as_deref(), &part));
        }
        Ok(part)
    }

    fn write_text_file(&mut self, path: &str, content: &str) -> Result<(), String> {
        let np = match self.note_path(path) {
            Ok(p) => p,
            Err(why) => {
                (self.events)(AcpEvent::Refused { path: path.into(), why: why.clone() });
                return Err(why);
            }
        };
        if !np.is_markdown() {
            let why = "Quire takes changes to notes (.md files) only".to_string();
            (self.events)(AcpEvent::Refused { path: np.to_string(), why: why.clone() });
            return Err(why);
        }
        let inside_data_block = quire_agent::fence::unfence(np.as_str(), content);
        let content = inside_data_block.as_deref().unwrap_or(content);
        let vault = self.agent.vault();
        let (change, expected) = match vault.read(&np) {
            Ok(cur) => (Change::Edit { path: np.clone(), new_text: content.to_string() }, vec![(np.clone(), ContentHash::of(&cur))]),
            Err(_) => (Change::Create { path: np.clone(), text: content.to_string() }, Vec::new()),
        };
        let cs = ChangeSet {
            changes: vec![change],
            title: format!("{} edits {}", self.actor.label, np.stem()),
            expected,
            ..ChangeSet::default()
        };
        match self.agent.submit(&self.actor, cs) {
            Ok(SubmitOutcome::Applied { .. }) => {
                (self.events)(AcpEvent::Write { path: np.to_string(), proposal: None });
                Ok(())
            }
            Ok(SubmitOutcome::Proposed { id, .. }) => {
                (self.events)(AcpEvent::Write { path: np.to_string(), proposal: Some(id.to_string()) });
                Ok(())
            }
            Err(e) => {
                (self.events)(AcpEvent::Refused { path: np.to_string(), why: e.to_string() });
                Err(e.to_string())
            }
        }
    }

    fn permission(&mut self, req: &PermissionRequest, cancel: &CancelFlag) -> PermissionAnswer {
        let chosen = (self.ask)(req, cancel).and_then(|id| req.offered_option(&id));
        let allowed = chosen.is_some_and(|o| o.kind.starts_with("allow"));
        (self.events)(AcpEvent::Permission { title: req.title.clone(), kind: req.kind.clone(), allowed });
        chosen.map(|o| o.id.clone())
    }

    fn event(&mut self, ev: AcpEvent) {
        (self.events)(ev);
    }
}
