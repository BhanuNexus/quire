// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

use egui::{Response, RichText, Ui};
use quire_app::Workspace;
use quire_app::text::{EditKind, Selection, Transaction};

use super::line_layout::{Cx, Placement};
use super::live_preview::Deco;
use super::{DocView, FastEditor};
use crate::theme::Palette;

#[derive(Debug, Clone)]
pub(super) struct SpellMenu {
    range: Range<usize>,
    word: String,
    suggestions: Vec<String>,
}

impl FastEditor {
    pub(super) fn spelling_menu(
        &mut self,
        ui: &Ui,
        view: &mut DocView,
        ws: &mut Workspace,
        pal: &Palette,
        cx: &Cx<'_>,
        at: &Placement,
        resp: &Response,
    ) {
        if resp.secondary_clicked() {
            view.spell_menu = None;
            if let (Some(p), Some(sp)) = (resp.interact_pointer_pos(), self.spell.clone()) {
                let doc = ws.active_doc().expect("checked");
                let clicked = self.hit(ui, view, doc, cx, at, p);
                let buf = doc.buffer();
                let line = buf.char_to_line(clicked);
                let lr = buf.line_range(line);
                let col = clicked - lr.start;
                let flagged = self.decos.get(&line).and_then(|ds| {
                    ds.iter().find_map(|d| match *d {
                        Deco::Misspelled { start, end } if col >= start && col <= end => Some((start, end)),
                        _ => None,
                    })
                });
                if let Some((a, b)) = flagged {
                    let word = buf.slice(lr.start + a..lr.start + b);
                    view.spell_menu = Some(SpellMenu { range: lr.start + a..lr.start + b, suggestions: sp.suggest(&word, 6), word });
                }
            }
        }
        let mut spell_pick: Option<(Range<usize>, String)> = None;
        let menu = view.spell_menu.clone();
        resp.context_menu(|ui| {
            let Some(m) = &menu else {
                ui.close();
                return;
            };
            if m.suggestions.is_empty() {
                ui.label(RichText::new("No suggestions").color(pal.muted));
            }
            for s in &m.suggestions {
                if ui.button(RichText::new(s).strong()).clicked() {
                    spell_pick = Some((m.range.clone(), s.clone()));
                    ui.close();
                }
            }
            ui.separator();
            if ui.button(format!("Add “{}” to dictionary", m.word)).clicked() {
                crate::spell_ui::add_word(&m.word);
                ui.close();
            }
            if ui.button("Ignore this session").clicked() {
                crate::spell_ui::ignore_word(&m.word);
                ui.close();
            }
        });
        if let Some((range, with)) = spell_pick
            && let Some(d) = ws.active_doc_mut()
            && view.spell_menu.as_ref().is_some_and(|m| range.end <= d.buffer().len_chars() && d.buffer().slice(range.clone()) == m.word)
        {
            let caret = range.start + with.chars().count();
            let _ = d.apply(Transaction::replace(range.start, range.end, with).with_selection(Selection::cursor(caret)), EditKind::Other);
            view.spell_menu = None;
        }
    }
}
