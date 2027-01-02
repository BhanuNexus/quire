// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::{Arc, PoisonError, Weak};
use std::time::Instant;

use quire_app::vault::{ContentHash, NotePath, VaultEvent};

use super::{Core, Server};
use crate::resources;

impl Core {
    pub(super) fn refresh(&self) {
        let guard = self.watcher.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(w) = guard.as_ref() else { return };
        let events: Vec<VaultEvent> = w.events.try_iter().collect();
        drop(guard);
        self.take_events(events);
    }

    pub(super) fn take_events(&self, events: Vec<VaultEvent>) {
        let epoch = match &self.shared_index_folder {
            Some(r) => match self.index.bound_to(r) {
                Some(e) => Some(e),
                None => return,
            },
            None => None,
        };
        let mut changed = false;
        let mut list_changed: Vec<String> = Vec::new();
        let now = Instant::now();
        for ev in events {
            changed = true;
            match ev.regular(&self.vault) {
                VaultEvent::Changed(p) => {
                    match self.vault.read_regular(&p) {
                        Ok(Some(src)) => {
                            if self.index.read().get(&p).is_none() {
                                list_changed.push(resources::uri_for_path(&p));
                            }
                            self.index.upsert_bound(p.clone(), src, epoch);
                        }
                        Ok(None) => {
                            self.index.remove_bound(p.clone(), epoch);
                            list_changed.push(resources::uri_for_path(&p));
                        }
                        Err(_) => {}
                    }
                    self.note_changed(&p, now);
                }
                VaultEvent::Removed(p) => {
                    self.index.remove_bound(p.clone(), epoch);
                    list_changed.push(resources::uri_for_path(&p));
                    self.note_changed(&p, now);
                }
                VaultEvent::AttachmentChanged(p) | VaultEvent::AttachmentRemoved(p) => {
                    if self.shared_index_folder.is_none() {
                        quire_app::pdf_state::pdf_changed(&self.vault, &self.index, &p);
                    }
                    self.subs.changed(&resources::uri_for_path(&p), now);
                }
            }
        }
        if changed {
            self.index.flush();
        }
        if !list_changed.is_empty() {
            self.subs.resources_list_changed(&list_changed);
        }
    }

    fn note_changed(&self, p: &NotePath, now: Instant) {
        self.subs.changed(&resources::uri_for_path(p), now);
        let lower = p.as_str().to_lowercase();
        if lower == "wiki/index.md" || !lower.contains('/') {
            self.subs.changed("quire://vault/index", now);
        }
        if lower == "agents.md" || lower == "claude.md" {
            self.subs.changed("quire://vault/instructions", now);
        }
    }

    pub(super) fn policy_changed(&self) -> bool {
        let text = self.vault.storage().read(&NotePath::new(quire_agent::policy::POLICY_PATH)).unwrap_or_default();
        let h = ContentHash::of(&text);
        let mut last = self.policy_hash.lock().unwrap_or_else(PoisonError::into_inner);
        let changed = last.as_ref().is_some_and(|l| *l != h);
        *last = Some(h);
        changed
    }
}

impl Server {
    pub(super) fn index_pdfs(&self) {
        let weak: Weak<Core> = Arc::downgrade(&self.core);
        quire_app::pdf_state::index_pdfs_in_background(self.core.vault.clone(), Arc::clone(&self.core.pdf_indexing), move |text| {
            let Some(core) = weak.upgrade() else { return false };
            core.index.upsert_attachment(text);
            core.index.flush();
            true
        });
    }
}
