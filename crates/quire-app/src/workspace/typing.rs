// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_base::dates;
use quire_intel::{Calculator, trailing_date_phrase};
use quire_markdown::editing;
use quire_text::{EditKind, Selection, Transaction};

use super::{NoticeLevel, Workspace};
use crate::document::Document;

const LINES_THE_CALCULATOR_READS: usize = 200;

fn calculator_primed_above(doc: &Document, line: usize) -> Calculator {
    let first = line.saturating_sub(LINES_THE_CALCULATOR_READS);
    let above: Vec<String> = (first..line).map(|l| doc.buffer().line(l)).collect();
    let mut calc = Calculator::new();
    calc.prime(above.iter().map(String::as_str));
    calc
}

impl Workspace {
    pub(super) fn edit_active(&mut self, f: impl FnOnce(&Document) -> Option<Transaction>) -> bool {
        let Some(doc) = self.active_doc_mut() else {
            return false;
        };
        match f(doc) {
            Some(tx) => doc.apply(tx, EditKind::Other).is_ok(),
            None => false,
        }
    }

    pub fn smart_enter(&mut self) -> bool {
        let calc_on = self.settings.inline_calculator;
        let as_link = self.settings.dates_as_links;
        let Some(doc) = self.active_doc_mut() else {
            return false;
        };
        if doc.large || !doc.selection().is_empty() {
            return false;
        }
        let head = doc.selection().head;
        let buf = doc.buffer();
        let line = buf.char_to_line(head);
        let line_range = buf.line_range(line);
        let text = buf.line(line);
        let col = head - line_range.start;
        let before: String = text.chars().take(col).collect();

        if calc_on && head == line_range.end && before.trim_end().ends_with('=') {
            let mut calc = calculator_primed_above(doc, line);
            if let Some(result) = calc.completion_for(&before) {
                let end = head + result.chars().count();
                return doc.apply(Transaction::insert(head, result).with_selection(Selection::cursor(end)), EditKind::Other).is_ok();
            }
        }

        let date_replaced = if let Some(m) = trailing_date_phrase(&before, dates::today()) {
            let iso = dates::ymd(m.date);
            let rep = if as_link { format!("[[{iso}]]") } else { iso };
            let start = line_range.start + m.start_char;
            let caret = start + rep.chars().count();
            doc.apply(Transaction::replace(start, head, rep).with_selection(Selection::cursor(caret)), EditKind::Other).is_ok()
        } else {
            false
        };
        let sel = doc.selection();
        if let Some(tx) = editing::on_enter(doc.buffer(), sel) {
            return doc.apply(tx, EditKind::Other).is_ok();
        }
        if date_replaced {
            let at = doc.selection().head;
            doc.apply_own(Transaction::insert(at, "\n").with_selection(Selection::cursor(at + 1)), EditKind::Other);
        }
        date_replaced
    }

    pub fn smart_space(&mut self) -> bool {
        let as_link = self.settings.dates_as_links;
        let Some(doc) = self.active_doc_mut() else {
            return false;
        };
        let sel = doc.selection();
        if !sel.is_empty() || doc.large {
            return false;
        }
        let buf = doc.buffer();
        let line_start = buf.line_to_char(buf.char_to_line(sel.head));
        let before = buf.slice(line_start..sel.head);
        let Some(m) = trailing_date_phrase(&before, dates::today()) else {
            return false;
        };
        let iso = dates::ymd(m.date);
        let rep = if as_link { format!("[[{iso}]] ") } else { format!("{iso} ") };
        let start = line_start + m.start_char;
        let caret = start + rep.chars().count();
        doc.apply(Transaction::replace(start, sel.head, rep).with_selection(Selection::cursor(caret)), EditKind::Other).is_ok()
    }

    pub fn smart_tab(&mut self, outdent: bool) -> bool {
        let unit = self.settings.indent_unit.clone();
        self.edit_active(|d| editing::indent(d.buffer(), d.selection(), &unit, outdent))
    }

    pub fn insert_text(&mut self, text: &str) {
        self.edit_active(|d| {
            let s = d.selection();
            let caret = s.start() + text.chars().count();
            Some(Transaction::replace(s.start(), s.end(), text).with_selection(Selection::cursor(caret)))
        });
    }

    pub(super) fn wrap(&mut self, marker: &str) {
        self.edit_active(|d| Some(editing::toggle_wrap(d.buffer(), d.selection(), marker)));
    }

    pub(super) fn evaluate_line(&mut self) {
        let Some(doc) = self.active_doc_mut() else {
            return;
        };
        let buf = doc.buffer();
        let line = buf.char_to_line(doc.selection().head);
        let range = buf.line_range(line);
        let text = buf.line(line);
        let calc = calculator_primed_above(doc, line);
        let expr = text.trim_end().trim_end_matches('=');
        if let Some(v) = calc.eval(expr) {
            let rep = format!("{} = {}", expr.trim_end(), quire_intel::format_number(v));
            let caret = range.start + rep.chars().count();
            doc.apply_own(Transaction::replace(range.start, range.end, rep).with_selection(Selection::cursor(caret)), EditKind::Other);
        } else {
            self.notify(NoticeLevel::Info, "This line isn't a calculation");
        }
    }
}
