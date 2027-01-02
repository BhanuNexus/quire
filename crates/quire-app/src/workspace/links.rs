// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_intel::LinkSuggestion;
use quire_markdown::LinkKind;
use quire_text::{Buffer, Change, EditKind, Selection, Transaction};
use quire_vault::NotePath;

use super::{NoticeLevel, Workspace};
use crate::document::DocId;

impl Workspace {
    pub fn open_link(&mut self, target: &str, heading: Option<&str>) -> Option<DocId> {
        if let Some(r) = crate::nav::folder_link(self, target) {
            return match r {
                crate::nav::FolderLink::Note(_) => self.active_doc().map(|d| d.id),
                crate::nav::FolderLink::Folder(_) => None,
            };
        }
        if crate::canvas_state::open_file_link(self, target, heading) {
            return None;
        }
        let from = self.active_doc().and_then(|d| d.path.clone());
        let resolved = self.index.read().resolve(target, from.as_ref()).or_else(|| crate::secure_state::resolve_locked(self, target));
        let id = match resolved {
            Some(p) => self.open_note(&p)?,
            None if target.trim().is_empty() => self.active_doc()?.id,
            None => {
                let title = quire_vault::sanitize_title(target);
                let id = self.new_note(Some(&title))?;
                self.features.tasks.checked_new.insert(id);
                if !crate::templates_ui_state::apply_default_template(self, id) {
                    let body = format!("# {title}\n\n");
                    if let Some(doc) = self.active_doc_mut() {
                        doc.apply_own(
                            Transaction::insert(0, body.clone()).with_selection(Selection::cursor(body.chars().count())),
                            EditKind::Other,
                        );
                    }
                }
                self.notify(NoticeLevel::Info, format!("Created “{title}”"));
                id
            }
        };
        if let Some(h) = heading {
            self.jump_to_heading(h);
        }
        Some(id)
    }

    pub fn jump_to_heading(&mut self, heading: &str) {
        let Some(doc) = self.active_doc_mut() else {
            return;
        };
        if let Some(paragraph_id) = heading.strip_prefix('^') {
            let text = doc.text();
            if let Some(r) = quire_markdown::callout::find_block(&text, paragraph_id) {
                let c = doc.byte_to_char(r.start);
                doc.set_selection(Selection::cursor(c));
            } else {
                self.notify(NoticeLevel::Warn, format!("No paragraph with id ^{paragraph_id} in this note"));
            }
            return;
        }
        let target = quire_markdown::outline::slugify(heading);
        if let Some(h) = doc.outline().into_iter().find(|h| h.anchor == target || h.text.eq_ignore_ascii_case(heading)) {
            let c = doc.byte_to_char(h.offset);
            doc.set_selection(Selection::cursor(c));
        }
    }

    pub fn paragraph_link(&mut self) -> Option<String> {
        let doc = self.active_doc()?;
        let Some(stem) = doc.path.as_ref().map(|p| p.stem().to_string()) else {
            self.notify(NoticeLevel::Warn, "Save the note first to link to it");
            return None;
        };
        let buf = doc.buffer();
        let line = buf.char_to_line(doc.selection().head);
        let text = doc.text();
        let line_text = buf.line(line);
        let line_start = buf.char_to_byte(buf.line_range(line).start);
        if quire_markdown::blocks::verbatim_blocks(&text).iter().any(|r| r.contains(&line_start)) || line_text.trim().is_empty() {
            self.notify(NoticeLevel::Warn, "Put the caret in a paragraph or list item to link to it");
            return None;
        }
        let trimmed = line_text.trim_start();
        if trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with(' ') {
            return Some(format!("[[{stem}#{}]]", trimmed.trim_start_matches('#').trim()));
        }
        let last = last_line_of_block(buf, line);
        let last_text = buf.line(last);
        if let Some((_, id)) = quire_markdown::callout::block_id(&last_text) {
            return Some(format!("[[{stem}#^{id}]]"));
        }
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(7, |d| d.as_nanos() as u64);
        let id = quire_markdown::callout::new_block_id(&text, seed);
        let end = buf.line_range(last).end;
        let sel = doc.selection();
        let doc = self.active_doc_mut()?;
        let tx = Transaction::insert(end, format!(" ^{id}")).with_selection(sel);
        doc.apply(tx, EditKind::Other).ok()?;
        Some(format!("[[{stem}#^{id}]]"))
    }

    pub fn apply_link_suggestion(&mut self, s: &LinkSuggestion) {
        self.apply_link_suggestions(std::slice::from_ref(s));
    }

    pub fn apply_link_suggestions(&mut self, list: &[LinkSuggestion]) {
        self.edit_active(|d| {
            let changes: Vec<Change> = list
                .iter()
                .map(|s| {
                    let name = s.target.stem();
                    let link = if name.eq_ignore_ascii_case(&s.text) && name == s.text {
                        format!("[[{name}]]")
                    } else {
                        format!("[[{name}|{}]]", s.text)
                    };
                    Change::new(d.byte_to_char(s.range.start), d.byte_to_char(s.range.end), link)
                })
                .collect();
            Transaction::new(changes).ok()
        });
    }

    pub fn link_at_caret(&self) -> Option<(String, Option<String>)> {
        let doc = self.active_doc()?;
        let byte = doc.buffer().char_to_byte(doc.selection().head);
        let ex = doc.extracted();
        let l = ex.links.iter().find(|l| l.range.start <= byte && byte <= l.range.end && l.is_internal())?;
        Some((l.target.clone(), l.heading.clone()))
    }

    pub fn follow_link_at_caret(&mut self) -> bool {
        match self.link_at_caret() {
            Some((t, h)) => self.open_link(&t, h.as_deref()).is_some(),
            None => crate::citations::follow_at_caret(self),
        }
    }

    pub(super) fn insert_wikilink(&mut self) {
        self.edit_active(|d| {
            let s = d.selection();
            let inner = d.buffer().slice(s.range());
            let caret = if inner.is_empty() { s.start() + 2 } else { s.start() + inner.chars().count() + 4 };
            Some(Transaction::replace(s.start(), s.end(), format!("[[{inner}]]")).with_selection(Selection::cursor(caret)))
        });
    }

    pub fn outgoing(&self) -> Vec<(String, Option<NotePath>)> {
        let Some(doc) = self.active_doc() else {
            return vec![];
        };
        let mut seen = std::collections::HashSet::new();
        self.with_notes(|ix| {
            doc.extracted()
                .links
                .iter()
                .filter(|l| matches!(l.kind, LinkKind::Wiki | LinkKind::Relative) && !l.target.is_empty())
                .filter(|l| seen.insert(l.target.to_lowercase()))
                .map(|l| (l.target.clone(), ix.resolve(&l.target, doc.path.as_ref())))
                .collect()
        })
    }
}

fn last_line_of_block(buf: &Buffer, first: usize) -> usize {
    let first_text = buf.line(first);
    let in_list_item = is_list_item(&first_text);
    let in_quote = is_quote(&first_text);
    let mut last = first;
    while last + 1 < buf.len_lines() {
        let next = buf.line(last + 1);
        let another_block = next.trim().is_empty() || is_list_item(&next) || starts_block(&next) || is_quote(&next) != in_quote;
        let left_the_list_item = in_list_item && !next.starts_with([' ', '\t']);
        if another_block || left_the_list_item {
            break;
        }
        last += 1;
    }
    last
}

fn is_list_item(line: &str) -> bool {
    let line = line.trim_start();
    let is_numbered = || line.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    ["- ", "* ", "+ "].iter().any(|bullet| line.starts_with(bullet)) || is_numbered()
}

fn is_quote(line: &str) -> bool {
    line.trim_start().starts_with('>')
}

fn starts_block(line: &str) -> bool {
    let line = line.trim_start();
    ["#", "```", "~~~", "$$", "|", "<", "---"].iter().any(|marker| line.starts_with(marker))
}
