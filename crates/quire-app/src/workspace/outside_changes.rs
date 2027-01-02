// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_text::merge;
use quire_vault::{NotePath, VaultEvent};

use super::{NoticeLevel, Workspace};
use crate::document::PendingMerge;

impl Workspace {
    pub(super) fn recheck_open_notes(&mut self) {
        let Some(vault) = self.vault.clone() else { return };
        let open: Vec<NotePath> = self.docs.iter().filter_map(|d| d.path.clone()).collect();
        for p in open {
            if let Ok(content) = vault.read(&p)
                && self.docs.iter().any(|d| d.path.as_ref() == Some(&p) && d.disk_text().is_some() && !d.matches_disk(&content))
            {
                self.history.keep(&vault, &p, &content, crate::history_ops::now_ms(), true);
                self.absorb_external_change(&p, &content);
            }
        }
    }

    pub(super) fn process_vault_events(&mut self) -> bool {
        let Some(w) = &self.watcher else { return false };
        let events: Vec<VaultEvent> = w
            .events
            .try_iter()
            .map(|ev| match &self.vault {
                Some(v) => ev.regular(v),
                None => ev,
            })
            .collect();
        if events.is_empty() {
            return false;
        }
        let mut seen = std::collections::HashSet::new();
        for ev in events.iter().rev().cloned() {
            match ev {
                VaultEvent::Changed(p) => {
                    if seen.insert(p.clone()) {
                        self.take_in_changed_note(p);
                    }
                }
                VaultEvent::Removed(p) => {
                    if seen.insert(p.clone()) {
                        self.log_noticed_change(&p, None);
                        self.index.remove(p);
                    }
                }
                VaultEvent::AttachmentChanged(_) | VaultEvent::AttachmentRemoved(_) => {
                    self.file_cache.clear();
                }
            }
        }
        for ev in &events {
            crate::features::vault_event(self, ev);
        }
        true
    }

    fn take_in_changed_note(&mut self, p: NotePath) {
        let Some(vault) = self.vault.clone() else { return };
        let content = match vault.read_regular(&p) {
            Ok(Some(content)) => content,
            Ok(None) => {
                self.index.remove(p);
                return;
            }
            Err(_) => return,
        };
        let is_known = self.docs.iter().any(|d| d.path.as_ref() == Some(&p) && d.matches_disk(&content));
        if !is_known {
            self.log_noticed_change(&p, Some(content.clone()));
            self.history.keep(&vault, &p, &content, crate::history_ops::now_ms(), true);
        }
        let is_own_save = self.absorb_external_change(&p, &content);
        if !is_own_save && !vault.is_template(&p) {
            self.index.upsert(p, content);
        }
    }

    fn log_noticed_change(&self, path: &NotePath, after: Option<String>) {
        if let Some(agent) = self.agent.clone() {
            let note = path.clone();
            self.history.then_log(path, move || agent.noticed_since_last_version(&note, after.as_deref()));
        }
    }

    pub(crate) fn absorb_external_change(&mut self, p: &NotePath, content: &str) -> bool {
        if let Some(doc) = self.docs.iter_mut().find(|d| d.path.as_ref() == Some(p)) {
            if doc.matches_disk(content) {
                return true;
            }
            let title = doc.title();
            if doc.is_dirty() {
                let mine = doc.text().to_string();
                let base = doc.disk_text();
                let merged = merge::merge(base.as_deref(), &mine, content);
                if merged.is_clean() {
                    doc.replace_minimally(&merged.text);
                    doc.set_disk_base(content);
                    doc.conflict = false;
                    doc.pending_merge = None;
                    self.notify(NoticeLevel::Info, format!("Merged changes made elsewhere into “{title}” (Undo to take them out)"));
                } else {
                    let n = merged.conflicts;
                    doc.conflict = true;
                    doc.pending_merge = Some(PendingMerge { theirs: content.to_string(), merged: merged.text, conflicts: n });
                    self.notify(
                        NoticeLevel::Warn,
                        format!(
                            "“{title}” also changed elsewhere: {n} conflicting change{}. Choose what to keep above the note.",
                            if n == 1 { "" } else { "s" }
                        ),
                    );
                }
            } else {
                doc.reload(content);
                self.notify(NoticeLevel::Info, format!("Reloaded “{title}” (changed on disk)"));
            }
        }
        false
    }
}
