// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_base::dates;
use quire_text::Selection;
use quire_vault::{NotePath, Vault};

use super::saving::AutoName;
use super::{NoticeLevel, UiRequest, Workspace};
use crate::document::{DocId, Document};

impl Workspace {
    pub fn docs(&self) -> &[Document] {
        &self.docs
    }

    pub fn active_index(&self) -> Option<usize> {
        self.active
    }

    pub fn activate(&mut self, id: DocId) -> bool {
        match self.doc_pos(id) {
            Some(i) => {
                self.active = Some(i);
                true
            }
            None => false,
        }
    }

    pub fn set_active(&mut self, i: usize) {
        if i < self.docs.len() {
            self.active = Some(i);
        }
    }

    pub fn active_doc(&self) -> Option<&Document> {
        self.active.and_then(|i| self.docs.get(i))
    }

    pub fn active_doc_mut(&mut self) -> Option<&mut Document> {
        self.active.and_then(|i| self.docs.get_mut(i))
    }

    pub fn doc(&self, id: DocId) -> Option<&Document> {
        self.docs.iter().find(|d| d.id == id)
    }

    pub(crate) fn doc_pos(&self, id: DocId) -> Option<usize> {
        self.docs.iter().position(|d| d.id == id)
    }

    fn large_threshold(&self) -> usize {
        self.settings.large_file_kb * 1024
    }

    fn push_doc(&mut self, path: Option<NotePath>, text: &str) -> DocId {
        let id = DocId(self.next_id);
        self.next_id += 1;
        let doc = Document::new(id, path, text, self.large_threshold());
        if doc.large {
            self.notify(NoticeLevel::Info, format!("{} is large; opened in plain mode", doc.title()));
        }
        self.docs.push(doc);
        self.active = Some(self.docs.len() - 1);
        id
    }

    pub fn open_note(&mut self, path: &NotePath) -> Option<DocId> {
        if let Some(i) = self.docs.iter().position(|d| d.path.as_ref() == Some(path)) {
            self.active = Some(i);
            return Some(self.docs[i].id);
        }
        let text = match self.vault.as_ref()?.read(path) {
            Ok(t) => t,
            Err(quire_vault::VaultError::Locked(_)) => {
                self.request_ui(UiRequest::OpenFile(quire_vault::lock::stored(path)));
                return None;
            }
            Err(e) => {
                self.notify(NoticeLevel::Error, e.to_string());
                return None;
            }
        };
        Some(self.push_doc(Some(path.clone()), &text))
    }

    pub fn open_scratchpad(&mut self, initial: &str) -> DocId {
        if let Some(i) = self.docs.iter().position(|d| d.path.is_none()) {
            self.active = Some(i);
            return self.docs[i].id;
        }
        self.push_doc(None, initial)
    }

    pub fn new_note(&mut self, title: Option<&str>) -> Option<DocId> {
        let vault = self.vault.as_ref()?;
        let title = title.unwrap_or("Untitled");
        let path = match vault.create_note("", title, "") {
            Ok(p) => p,
            Err(e) => {
                self.notify(NoticeLevel::Error, e.to_string());
                return None;
            }
        };
        self.index.upsert(path.clone(), String::new());
        let id = self.push_doc(Some(path), "");
        if let Some(d) = self.docs.last_mut() {
            d.auto_name = true;
        }
        Some(id)
    }

    pub fn templates(&self) -> Vec<NotePath> {
        self.vault.as_ref().map_or_default(Vault::templates)
    }

    pub fn new_from_template(&mut self, template: &NotePath, title: &str) -> Option<DocId> {
        let (path, cursor) = match self.vault.as_ref()?.create_from_template("", title, template) {
            Ok(r) => r,
            Err(e) => {
                self.notify(NoticeLevel::Error, e.to_string());
                return None;
            }
        };
        let id = self.open_note(&path)?;
        if let (Some(c), Some(doc)) = (cursor, self.active_doc_mut()) {
            doc.set_selection(Selection::cursor(c));
        }
        self.reindex(id);
        Some(id)
    }

    pub fn open_daily(&mut self) -> Option<DocId> {
        let today = dates::today();
        let (path, created) = match self.vault.as_ref()?.daily_note(today) {
            Ok(r) => r,
            Err(e) => {
                self.notify(NoticeLevel::Error, e.to_string());
                return None;
            }
        };
        let id = self.open_note(&path)?;
        if created {
            self.reindex(id);
            if let Some(doc) = self.active_doc_mut() {
                let end = doc.buffer().len_chars();
                doc.set_selection(Selection::cursor(end));
            }
        }
        Some(id)
    }

    pub fn jump_to_byte(&mut self, byte: usize) {
        if let Some(doc) = self.active_doc_mut() {
            let c = doc.byte_to_char(byte);
            doc.set_selection(Selection::cursor(c));
        }
    }

    pub fn close(&mut self, id: DocId) {
        let Some(i) = self.doc_pos(id) else { return };
        if self.docs[i].path.is_some() && self.docs[i].is_dirty() {
            self.save(id);
        }
        self.auto_name(id, AutoName::EvenMidTitle);
        let Some(i) = self.doc_pos(id) else { return };
        self.docs.remove(i);
        self.active = match self.active {
            _ if self.docs.is_empty() => None,
            Some(a) if a > i => Some(a - 1),
            Some(a) => Some(a.min(self.docs.len() - 1)),
            None => None,
        };
    }

    const MOST_RECENT_NOTES: usize = 30;

    pub(crate) fn track_recent(&mut self) {
        let Some(p) = self.active_doc().and_then(|d| d.path.clone()) else { return };
        if self.recent.first() != Some(&p) {
            self.recent.retain(|r| r != &p);
            self.recent.insert(0, p);
            self.recent.truncate(Self::MOST_RECENT_NOTES);
        }
    }

    pub fn recent_notes(&self, limit: usize) -> Vec<NotePath> {
        let active = self.active_doc().and_then(|d| d.path.as_ref());
        let ix = self.index.read();
        self.recent.iter().filter(|p| Some(*p) != active && ix.get(p).is_some()).take(limit).cloned().collect()
    }

    pub(crate) fn recent_with_active(&self, limit: usize) -> Option<Vec<NotePath>> {
        let ix = self.index.try_read()?;
        Some(self.recent.iter().filter(|p| ix.get(p).is_some()).take(limit).cloned().collect())
    }
}
