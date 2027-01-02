// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_text::{EditKind, Selection, Transaction};
use quire_vault::Vault;

use super::{NoticeLevel, Workspace};
use crate::document::DocId;

pub(super) struct Renamed {
    title: String,
    relinked_notes: usize,
}

impl Workspace {
    pub fn rename_active(&mut self, new_title: &str) -> Result<(), String> {
        let id = self.active_doc().ok_or("no note open")?.id;
        let renamed = self.rename_doc(id, new_title)?;
        if let Some(i) = self.doc_pos(id) {
            self.docs[i].auto_name = false;
        }
        let Renamed { title, relinked_notes: n } = renamed;
        self.notify(NoticeLevel::Info, format!("Renamed to “{title}” · updated links in {n} note{}", if n == 1 { "" } else { "s" }));
        Ok(())
    }

    pub(super) fn rename_doc(&mut self, id: DocId, new_title: &str) -> Result<Renamed, String> {
        self.save(id);
        let old = self.doc(id).and_then(|d| d.path.clone()).ok_or("scratchpad can't be renamed")?;
        let vault = self.vault.clone().ok_or("no vault")?;
        let report = vault.rename_note(&old, new_title).map_err(|e| e.to_string())?;
        let relinked_notes = self.apply_path_change(&vault, &report);
        self.retitle_front_matter(id, old.stem(), report.new_path.stem());
        Ok(Renamed { title: report.new_path.stem().to_string(), relinked_notes })
    }

    fn retitle_front_matter(&mut self, id: DocId, old_stem: &str, new_stem: &str) {
        let Some(i) = self.doc_pos(id) else { return };
        let text = self.docs[i].text().to_string();
        let repeats_the_old_name =
            quire_markdown::frontmatter::parse(&text).and_then(|fm| fm.title().map(|t| t.trim() == old_stem)).unwrap_or(false);
        if !repeats_the_old_name {
            return;
        }
        let edit = quire_markdown::frontmatter::set_field(&text, "title", &quire_markdown::Value::Str(new_stem.to_string()));
        let doc = &mut self.docs[i];
        let buf = doc.buffer();
        let (s, e) = (buf.byte_to_char(edit.range.start), buf.byte_to_char(edit.range.end));
        let head = doc.selection().head;
        let new_len = edit.text.chars().count();
        let caret = if head >= e { head - (e - s) + new_len } else { head.min(s + new_len) };
        if doc.apply(Transaction::replace(s, e, edit.text).with_selection(Selection::cursor(caret)), EditKind::Other).is_ok() {
            self.save(id);
        }
    }

    pub fn move_active(&mut self, folder: &str) -> Result<(), String> {
        let id = self.active_doc().ok_or("no note open")?.id;
        self.save(id);
        let old = self.doc(id).and_then(|d| d.path.clone()).ok_or("scratchpad can't be moved")?;
        let vault = self.vault.clone().ok_or("no vault")?;
        let report = vault.move_note(&old, folder).map_err(|e| e.to_string())?;
        let n = self.apply_path_change(&vault, &report);
        let place =
            if report.new_path.folder().is_empty() { "the vault root".to_string() } else { format!("{}/", report.new_path.folder()) };
        let links = if n == 0 { String::new() } else { format!(" · updated links in {n} note{}", if n == 1 { "" } else { "s" }) };
        self.notify(NoticeLevel::Info, format!("Moved “{}” to {place}{links}", report.new_path.stem()));
        Ok(())
    }

    fn apply_path_change(&mut self, vault: &Vault, report: &quire_vault::RenameReport) -> usize {
        self.timer_path_moved(&report.old_path, &report.new_path);
        self.keep_bookmarks_of_moved_note(&report.old_path, &report.new_path);
        for r in &mut self.recent {
            if *r == report.old_path {
                r.clone_from(&report.new_path);
            }
        }
        self.index.remove(report.old_path.clone());
        for p in std::iter::once(&report.new_path).chain(report.updated.iter()) {
            if let Ok(content) = vault.read(p) {
                self.index.upsert(p.clone(), content.clone());
                let was = if p == &report.new_path { &report.old_path } else { p };
                if let Some(doc) = self.docs.iter_mut().find(|d| d.path.as_ref() == Some(was) || d.path.as_ref() == Some(p)) {
                    doc.path = Some(p.clone());
                    if !doc.matches_disk(&content) && !doc.is_dirty() {
                        doc.reload(&content);
                    }
                }
            }
        }
        if let Some(doc) = self.docs.iter_mut().find(|d| d.path.as_ref() == Some(&report.old_path)) {
            doc.path = Some(report.new_path.clone());
        }
        crate::agent_state::path_changed(self, &report.old_path, &report.new_path);
        if vault.locked_folder(&report.old_path).is_none()
            && let Some(f) = vault.locked_folder(&report.new_path)
        {
            crate::secure_state::forget_derived(self, &f.path);
        }
        report.updated.iter().filter(|p| **p != report.new_path).count()
    }

    pub fn trash_active(&mut self) {
        let Some(doc) = self.active_doc() else { return };
        let (id, path) = (doc.id, doc.path.clone());
        let Some(path) = path else { return };
        if let Some(v) = &self.vault {
            match v.trash(&path) {
                Ok(()) => {
                    self.index.remove(path.clone());
                    if let Some(i) = self.doc_pos(id) {
                        self.docs.remove(i);
                        self.active = if self.docs.is_empty() { None } else { Some(i.min(self.docs.len() - 1)) };
                    }
                    self.notify(NoticeLevel::Info, format!("Moved “{}” to .trash", path.stem()));
                }
                Err(e) => self.notify(NoticeLevel::Error, e.to_string()),
            }
        }
    }
}
