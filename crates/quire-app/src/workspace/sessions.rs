// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_text::Selection;
use quire_vault::NotePath;

use super::{NoticeLevel, Workspace};
use crate::session::{OpenTab, Session};

impl Workspace {
    pub fn session(&self) -> Session {
        Session {
            vault: self.vault_root.clone(),
            tabs: self
                .docs
                .iter()
                .filter_map(|d| d.path.as_ref().map(|p| OpenTab { path: p.to_string(), caret: d.selection().head }))
                .collect(),
            active: self.active.unwrap_or(0),
            scratchpad: self.docs.iter().find(|d| d.path.is_none()).map_or_default(|d| d.text().to_string()),
            recent: self.recent.iter().map(ToString::to_string).collect(),
        }
    }

    pub fn restore(&mut self, s: &Session) {
        self.recent = s.recent.iter().map(NotePath::new).filter(|p| self.vault.as_ref().is_some_and(|v| v.exists(p))).collect();
        for tab in &s.tabs {
            let p = NotePath::new(&tab.path);
            if self.vault.as_ref().is_some_and(|v| v.exists(&p))
                && self.open_note(&p).is_some()
                && let Some(d) = self.active_doc_mut()
            {
                d.set_selection(Selection::cursor(tab.caret));
            }
        }
        if !s.scratchpad.is_empty() {
            self.open_scratchpad(&s.scratchpad);
        }
        if !self.docs.is_empty() {
            self.active = Some(s.active.min(self.docs.len() - 1));
        }
    }

    pub fn shutdown(&mut self) {
        self.jobs.set_context(None);
        self.save_all();
        self.keep_unsaved_locked();
        self.history.flush();
        #[expect(
            clippy::let_underscore_must_use,
            reason = "no window is left to tell; quitting asked first if the scratchpad couldn't be saved"
        )]
        let _ = self.save_session();
        #[expect(
            clippy::let_underscore_must_use,
            reason = "no window is left to tell; a setting that can't be saved is told when it changes"
        )]
        let _ = self.settings.save();
    }

    fn save_session(&self) -> std::io::Result<()> {
        match Session::path().filter(|_| self.single_file.is_none()) {
            Some(p) => self.session().save_to(&p),
            None => Ok(()),
        }
    }

    pub(crate) fn unsaved_scratchpad(&mut self) -> Option<String> {
        let title = self.docs.iter().find(|d| d.path.is_none() && !d.text().trim().is_empty())?.title();
        let e = self.save_session().err()?;
        self.notify(NoticeLevel::Error, format!("Couldn't save the scratchpad: {e}. Copy its text into a note to keep it."));
        Some(title)
    }
}
