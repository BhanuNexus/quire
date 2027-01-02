// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_app::document::Document;
use quire_app::text::{Assoc, Buffer, EditKind, Selection, Transaction, multi};
use quire_app::{Command, Workspace};

use super::folds::{blank_line, fold_range, heading_lines};
use super::{DocView, FastEditor};

pub(super) fn all_selections(primary: Selection, extra: &[Selection]) -> Vec<Selection> {
    let mut v = extra.to_vec();
    v.push(primary);
    multi::normalize(v)
}

fn split_primary(sels: Vec<Selection>, head: usize) -> (Selection, Vec<Selection>) {
    let i = sels.iter().enumerate().min_by_key(|(_, s)| s.head.abs_diff(head)).map_or(0, |(i, _)| i);
    let mut rest = sels;
    let p = rest.remove(i);
    (p, rest)
}

pub(super) fn primary_index(all: &[Selection], primary: Selection) -> usize {
    all.iter()
        .position(|s| *s == primary)
        .or_else(|| all.iter().position(|s| s.range().contains(&primary.head) || s.head == primary.head))
        .unwrap_or_else(|| all.len().saturating_sub(1))
}

impl FastEditor {
    pub(super) fn apply_multi(
        view: &mut DocView,
        ws: &mut Workspace,
        kind: EditKind,
        f: impl FnOnce(&Buffer, &[Selection]) -> Option<(Transaction, Vec<Selection>)>,
    ) -> bool {
        let Some(doc) = ws.active_doc_mut() else { return false };
        let all = all_selections(doc.selection(), &view.extra);
        let Some((tx, new)) = f(doc.buffer(), &all) else { return false };
        let head = tx.map_pos(doc.selection().head, Assoc::After);
        let (p, rest) = split_primary(new, head);
        let multi_cursor = !rest.is_empty();
        let kind = if multi_cursor { EditKind::Other } else { kind };
        if doc.apply(tx.with_selection(p), kind).is_ok() {
            view.extra = rest;
            view.own_rev = doc.revision();
            true
        } else {
            false
        }
    }

    pub(super) fn set_selections(view: &mut DocView, ws: &mut Workspace, sels: Vec<Selection>, prefer_head: usize) {
        let Some(doc) = ws.active_doc_mut() else { return };
        let len = doc.buffer().len_chars();
        let sels = multi::normalize(sels.into_iter().map(|s| s.clamp(len)).collect());
        if sels.is_empty() {
            return;
        }
        let (p, rest) = split_primary(sels, prefer_head);
        doc.set_selection(p);
        view.extra = rest;
    }

    pub(super) fn selected_text(doc: &Document, extra: &[Selection]) -> String {
        let all = all_selections(doc.selection(), extra);
        all.iter().filter(|s| !s.is_empty()).map(|s| doc.buffer().slice(s.range())).collect::<Vec<_>>().join("\n")
    }

    pub(crate) fn command(&mut self, cmd: Command, ws: &mut Workspace) {
        let Some(doc) = ws.active_doc() else { return };
        let id = doc.id;
        let view = self.views.entry(id).or_insert_with(DocView::new);
        let buf = doc.buffer();
        let all = all_selections(doc.selection(), &view.extra);
        let head = doc.selection().head;
        let new = match cmd {
            Command::AddNextOccurrence => multi::add_next_occurrence(buf, &all),
            Command::SelectAllOccurrences => multi::all_occurrences(buf, doc.selection()),
            Command::AddCursorAbove => {
                let top = *all.first().expect("at least the primary");
                let mut v = all.clone();
                v.extend(multi::add_cursor_vertical(buf, top, -1));
                v
            }
            Command::AddCursorBelow => {
                let bottom = *all.last().expect("at least the primary");
                let mut v = all.clone();
                v.extend(multi::add_cursor_vertical(buf, bottom, 1));
                v
            }
            Command::ToggleFold | Command::FoldAll | Command::UnfoldAll => {
                let headings = heading_lines(doc);
                let caret_line = buf.char_to_line(head);
                let row_h = ws.settings.font_size * 1.55;
                match cmd {
                    Command::ToggleFold => {
                        if let Some(&(h, _)) = headings.iter().rev().find(|(l, _)| *l <= caret_line) {
                            Self::toggle_fold(view, doc, h, row_h);
                            if h != caret_line {
                                let at = buf.line_to_char(h);
                                Self::set_selections(view, ws, vec![Selection::cursor(at)], at);
                            }
                        }
                    }
                    Command::FoldAll => {
                        let n = buf.len_lines();
                        view.folded = headings
                            .iter()
                            .filter(|(l, _)| fold_range(&headings, *l, n, |x| blank_line(buf, x)).is_some())
                            .map(|(l, _)| *l)
                            .collect();
                        view.hidden = None;
                        if let Some(&(h, _)) = headings.iter().rev().find(|(l, _)| *l <= caret_line)
                            && Self::is_hidden(view, doc, caret_line)
                        {
                            let at = buf.line_to_char(h);
                            Self::set_selections(view, ws, vec![Selection::cursor(at)], at);
                        }
                    }
                    _ => {
                        for h in std::mem::take(&mut view.folded) {
                            for l in fold_range(&headings, h, buf.len_lines(), |x| blank_line(buf, x)).into_iter().flatten() {
                                view.heights.set(l, row_h);
                            }
                        }
                        view.hidden = None;
                    }
                }
                self.scroll_to_caret = true;
                self.request_focus = true;
                return;
            }
            _ => return,
        };
        let prefer = match cmd {
            Command::AddNextOccurrence | Command::AddCursorAbove | Command::AddCursorBelow => {
                new.iter().map(|s| s.head).find(|h| !all.iter().any(|a| a.head == *h)).unwrap_or(head)
            }
            _ => head,
        };
        Self::set_selections(view, ws, new, prefer);
        self.scroll_to_caret = true;
        self.request_focus = true;
    }

    pub(crate) fn format(&mut self, cmd: Command, ws: &mut Workspace) {
        let Some(id) = ws.active_doc().map(|d| d.id) else { return };
        let view = self.views.entry(id).or_insert_with(DocView::new);
        let done = Self::apply_multi(view, ws, EditKind::Other, |buf, sels| quire_app::format_cmds::edit(cmd, buf, sels));
        if !done && cmd == Command::InsertTable {
            ws.notify(quire_app::workspace::NoticeLevel::Info, "The table is tidy already");
        }
        view.preferred_x = None;
        self.scroll_to_caret = done;
        self.request_focus = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_is_nearest_to_previous_head() {
        let sels = vec![Selection::cursor(1), Selection::cursor(10), Selection::cursor(20)];
        let (p, rest) = split_primary(sels, 11);
        assert_eq!(p, Selection::cursor(10));
        assert_eq!(rest.len(), 2);
    }
}
