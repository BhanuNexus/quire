// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::{Duration, Instant};

use quire_vault::NotePath;

use super::{NotSaved, Workspace};
use crate::document::DocId;

const LONGEST_TITLE: usize = 60;
const LONGEST_SAVE_RETRY_WAIT: Duration = Duration::from_secs(30);
const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AutoName {
    OnceTheCaretLeftTheTitle,
    EvenMidTitle,
}

pub fn title_from_text(text: &str) -> Option<(String, usize)> {
    let body_start = quire_markdown::frontmatter::parse(text).map_or(0, |f| f.range.end);
    let skipped_lines = text[..body_start].matches('\n').count();
    let (line_in_body, line) = text[body_start..].lines().enumerate().find(|(_, l)| !l.trim().is_empty())?;
    let mut without_markers = line.trim().trim_start_matches('#').trim_start();
    for marker in ["- [ ] ", "- [x] ", "- ", "* ", "> ", "+ "] {
        without_markers = without_markers.strip_prefix(marker).unwrap_or(without_markers);
    }
    let plain: String = without_markers.chars().filter(|c| !matches!(c, '*' | '_' | '`' | '[' | ']' | '=' | '~')).collect();
    let title = cut_at_a_word(quire_vault::sanitize_title(&plain));
    (!title.is_empty()).then_some((title, skipped_lines + line_in_body))
}

fn cut_at_a_word(title: String) -> String {
    if title.chars().count() <= LONGEST_TITLE {
        return title;
    }
    let cut: String = title.chars().take(LONGEST_TITLE).collect();
    let whole_words = cut.rsplit_once(' ').map_or(cut.as_str(), |(words, _)| words);
    whole_words.trim_end_matches([',', ';', ':', '-']).trim().to_string()
}

fn is_same_text(stored: &[u8], text: &str) -> bool {
    String::from_utf8_lossy(stored.strip_prefix(UTF8_BOM).unwrap_or(stored)) == text
}

fn wait_before_next_save(failed_saves: u32) -> Duration {
    Duration::from_secs(1u64 << failed_saves.min(5)).min(LONGEST_SAVE_RETRY_WAIT)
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
        let last_read_or_written = self.docs[i].disk_text();
        let now = crate::history_ops::now_ms();
        if let Some(original) = &last_read_or_written
            && **original != *text
        {
            self.history.keep_first(vault, &path, original, now - 1);
        }
        let provenance = self.docs[i].next_save_provenance.clone().map(|mut provenance| {
            provenance.hash = quire_vault::ContentHash::of(&text);
            provenance.at_ms = now;
            provenance.to_json()
        });
        let written = match &last_read_or_written {
            Some(expected) if vault.locked_folder(&path).is_some() => crate::secure_state::save_locked(vault, &path, expected, &text),
            Some(expected) => vault.storage().write_bytes_if(
                &path,
                &|on_disk| on_disk.is_none_or(|stored| is_same_text(stored, expected)),
                text.as_bytes(),
            ),
            None => vault.write(&path, &text).map(|()| true),
        };
        match written {
            Ok(true) => {
                self.history.keep_with(vault, &path, &text, now, false, provenance);
                if let (Some(agent), Some(before)) = (self.agent.clone(), &last_read_or_written) {
                    let (note, before, after) = (path.clone(), before.to_string(), text.to_string());
                    self.history.then_log(&path, move || agent.typed(&note, &before, &after));
                }
                self.docs[i].next_save_provenance = None;
                if self.docs[i].save_retry.take().is_some() {
                    self.saved_after_all(&NotSaved::File(path.clone()));
                }
                self.docs[i].mark_saved(&text);
                self.index_saved_note(path, &text);
                self.sync_nudge();
                true
            }
            Ok(false) => {
                self.merge_change_that_refused_the_save(&path, now);
                false
            }
            Err(e) => {
                let failed_before = self.docs[i].save_retry.map_or(0, |(_, failed_saves)| failed_saves);
                self.docs[i].save_retry = Some((Instant::now() + wait_before_next_save(failed_before), failed_before + 1));
                if failed_before == 0 {
                    let told = format!("Couldn't save “{}”: {e}. Quire keeps trying; your edits stay open meanwhile.", path.stem());
                    self.notify_not_saved(NotSaved::File(path), told);
                }
                false
            }
        }
    }

    fn index_saved_note(&self, path: NotePath, text: &str) {
        let Some(vault) = &self.vault else { return };
        if !path.is_markdown() || vault.is_template(&path) {
            return;
        }
        match &self.manifest {
            Some(manifest) if vault.locked_folder(&path).is_none() => {
                let hash = manifest.note_written(&path, text.as_bytes());
                self.index.upsert_hashed(path, text.to_string(), hash);
            }
            _ => self.index.upsert(path, text.to_string()),
        }
    }

    fn merge_change_that_refused_the_save(&mut self, path: &NotePath, now: i64) {
        let Some(vault) = self.vault.clone() else { return };
        if let Ok(content) = vault.read(path) {
            self.history.keep(&vault, path, &content, now, true);
            self.absorb_external_change(path, &content);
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
            self.auto_name(id, AutoName::EvenMidTitle);
        }
    }

    pub(super) fn auto_name(&mut self, id: DocId, when: AutoName) {
        let Some(doc) = self.doc(id) else { return };
        let Some(path) = doc.path.clone().filter(|_| doc.auto_name && !doc.conflict) else { return };
        if self.vault.as_ref().is_some_and(|v| v.locked_folder(&path).is_some()) {
            return;
        }
        let text = doc.text();
        let Some((title, title_line)) = title_from_text(&text) else { return };
        let caret_line = doc.buffer().char_to_line(doc.selection().head);
        let still_typing_the_title = when == AutoName::OnceTheCaretLeftTheTitle && caret_line == title_line;
        if still_typing_the_title || title == path.stem() {
            return;
        }
        let named = path.with_stem(&title);
        let only_changes_capitals = named.as_str().eq_ignore_ascii_case(path.as_str());
        let title = match &self.vault {
            Some(v) if v.exists(&named) && !only_changes_capitals => {
                v.unique_path(path.folder(), &title).map(|p| p.stem().to_string()).unwrap_or(title)
            }
            _ => title,
        };
        if title == path.stem() {
            return;
        }
        #[expect(clippy::let_underscore_must_use, reason = "the next pause in typing tries again; the note keeps its name until then")]
        let _ = self.rename_doc(id, &title);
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
