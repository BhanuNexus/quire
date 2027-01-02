// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::{Duration, Instant};

use super::{NoticeLevel, Workspace};
use crate::document::DocId;

pub fn title_from_text(text: &str) -> Option<(String, usize)> {
    let body_start = quire_markdown::frontmatter::parse(text).map_or(0, |f| f.range.end);
    let skipped_lines = text[..body_start].matches('\n').count();
    let (n, line) = text[body_start..].lines().enumerate().find(|(_, l)| !l.trim().is_empty())?;
    let mut t = line.trim();
    t = t.trim_start_matches('#').trim_start();
    for marker in ["- [ ] ", "- [x] ", "- ", "* ", "> ", "+ "] {
        t = t.strip_prefix(marker).unwrap_or(t);
    }
    let plain: String = t.chars().filter(|c| !matches!(c, '*' | '_' | '`' | '[' | ']' | '=' | '~')).collect();
    let mut title = quire_vault::sanitize_title(&plain);
    if title.chars().count() > 60 {
        let cut: String = title.chars().take(60).collect();
        title = cut
            .rsplit_once(' ')
            .map_or_else(|| cut.clone(), |(a, _)| a.to_string())
            .trim_end_matches([',', ';', ':', '-'])
            .trim()
            .to_string();
    }
    (!title.is_empty()).then_some((title, skipped_lines + n))
}

impl Workspace {
    pub fn save(&mut self, id: DocId) -> bool {
        let Some(i) = self.doc_pos(id) else {
            return false;
        };
        let (Some(vault), Some(path)) = (self.vault.as_ref(), self.docs[i].path.clone()) else {
            return false;
        };
        let text = self.docs[i].text();
        let now = crate::history_ops::now_ms();
        if let Some(orig) = self.docs[i].disk_text()
            && *orig != *text
        {
            self.history.keep_first(vault, &path, &orig, now - 1);
        }
        let prov = self.docs[i].next_save_provenance.as_ref().map(|p| {
            let mut p = p.clone();
            p.hash = quire_vault::ContentHash::of(&text);
            p.at_ms = now;
            p.to_json()
        });
        let base = self.docs[i].disk_text();
        let written = match &base {
            Some(b) if vault.locked_folder(&path).is_some() => crate::secure_state::save_locked(vault, &path, b, &text),
            Some(b) => vault.storage().write_bytes_if(
                &path,
                &|now| now.is_none_or(|n| String::from_utf8_lossy(n.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(n)) == **b),
                text.as_bytes(),
            ),
            None => vault.write(&path, &text).map(|()| true),
        };
        let written = match written {
            Ok(false) => {
                if let Ok(content) = vault.read(&path) {
                    let vault = vault.clone();
                    self.history.keep(&vault, &path, &content, now, true);
                    self.absorb_external_change(&path, &content);
                }
                return false;
            }
            Ok(true) => Ok(()),
            Err(e) => Err(e),
        };
        let Some(vault) = self.vault.as_ref() else { return false };
        match written {
            Ok(()) => {
                self.history.keep_with(vault, &path, &text, now, false, prov);
                if let (Some(agent), Some(before)) = (self.agent.clone(), &base) {
                    let (note, before, after) = (path.clone(), before.to_string(), text.to_string());
                    self.history.then_log(&path, move || agent.typed(&note, &before, &after));
                }
                self.docs[i].next_save_provenance = None;
                self.docs[i].save_retry = None;
                self.docs[i].mark_saved(&text);
                if path.is_markdown() && !vault.is_template(&path) {
                    match &self.manifest {
                        Some(m) if vault.locked_folder(&path).is_none() => {
                            let hash = m.note_written(&path, text.as_bytes());
                            self.index.upsert_hashed(path, text.to_string(), hash);
                        }
                        _ => self.index.upsert(path, text.to_string()),
                    }
                }
                self.sync_nudge();
                true
            }
            Err(e) => {
                let failed = self.docs[i].save_retry.map_or(0, |(_, n)| n);
                let wait = Duration::from_secs(1u64 << failed.min(5)).min(Duration::from_secs(30));
                self.docs[i].save_retry = Some((Instant::now() + wait, failed + 1));
                if failed == 0 {
                    self.notify(NoticeLevel::Error, format!("Couldn't save: {e}. Quire keeps trying; your edits stay open meanwhile."));
                }
                false
            }
        }
    }

    pub fn save_open_notes(&mut self) {
        let dirty: Vec<DocId> = self.docs.iter().filter(|d| d.is_dirty() && d.path.is_some()).map(|d| d.id).collect();
        for id in dirty {
            self.save(id);
        }
        crate::nav::save_hidden_docs(self);
    }

    pub fn save_all(&mut self) {
        self.save_open_notes();
        let unnamed: Vec<DocId> = self.docs.iter().filter(|d| d.auto_name).map(|d| d.id).collect();
        for id in unnamed {
            self.auto_name(id, true);
        }
    }

    pub(crate) fn auto_name(&mut self, id: DocId, force: bool) {
        let Some(doc) = self.doc(id) else { return };
        let Some(path) = doc.path.clone().filter(|_| doc.auto_name && !doc.conflict) else { return };
        if self.vault.as_ref().is_some_and(|v| v.locked_folder(&path).is_some()) {
            return;
        }
        let text = doc.text();
        let Some((title, title_line)) = title_from_text(&text) else { return };
        let caret_line = doc.buffer().char_to_line(doc.selection().head);
        if (!force && caret_line == title_line) || title == path.stem() {
            return;
        }
        let title = match &self.vault {
            Some(v) if v.exists(&path.with_stem(&title)) && !path.with_stem(&title).as_str().eq_ignore_ascii_case(path.as_str()) => {
                v.unique_path(path.folder(), &title).map(|p| p.stem().to_string()).unwrap_or(title)
            }
            _ => title,
        };
        if title == path.stem() {
            return;
        }
        #[expect(clippy::let_underscore_must_use, reason = "the next pause in typing tries again; the note keeps its name until then")]
        let _ = self.rename_doc(id, &title, false);
    }

    pub(super) fn reindex(&self, id: DocId) {
        if let Some(d) = self.doc(id)
            && let Some(p) = d.path.clone()
        {
            let text = d.text().to_string();
            self.index.upsert(p, text);
        }
    }
}
