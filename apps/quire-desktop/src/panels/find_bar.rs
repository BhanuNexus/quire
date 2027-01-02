// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::RichText;
use quire_app::{Command, Workspace};

use super::PanelOut;
use crate::design::parts::close_button;
use crate::design::tokens::font;
use crate::theme::Palette;

fn toggle(ui: &mut egui::Ui, on: &mut bool, label: &str, tip: &str, pal: &Palette) -> bool {
    let text = RichText::new(label).monospace().color(if *on { pal.accent } else { pal.muted });
    let r = ui.selectable_label(*on, text).on_hover_text(tip);
    if r.clicked() {
        *on = !*on;
    }
    r.clicked()
}

pub(crate) fn find_bar(ui: &mut egui::Ui, ws: &mut Workspace, focus: &mut bool, pal: &Palette) -> PanelOut {
    let mut out = PanelOut::default();
    let mut step: Option<bool> = None;
    ui.horizontal_wrapped(|ui| {
        let q = ui.add(
            egui::TextEdit::singleline(&mut ws.find.query).hint_text("Find").desired_width(220.0).id(egui::Id::unique("quire-find-query")),
        );
        if std::mem::take(focus) {
            q.request_focus();
        }
        if q.changed() {
            if let Some(d) = ws.active_doc_mut() {
                let s = d.selection().start();
                d.set_selection(quire_app::text::Selection::cursor(s));
            }
            step = Some(false);
        }
        if q.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            step = Some(ui.input(|i| i.modifiers.shift));
            q.request_focus();
        }
        let mut o = ws.find.opts;
        toggle(ui, &mut o.case_sensitive, "Aa", "Match case", pal);
        toggle(ui, &mut o.whole_word, "W", "Whole word", pal);
        toggle(ui, &mut o.regex, ".*", "Regular expression ($1 in replacement)", pal);
        toggle(ui, &mut o.match_accents, "é", "Match accents (off: “cafe” also finds “café”)", pal);
        ws.find.opts = o;
        let (m, err) = ws.find_matches();
        let label = match (&err, m.len(), ws.find_current()) {
            (Some(e), _, _) => RichText::new(e.lines().last().unwrap_or("invalid pattern")).color(pal.danger),
            (None, 0, _) if !ws.find.query.is_empty() => RichText::new("No results").color(pal.warn),
            (None, 0, _) => RichText::new(""),
            (None, n, Some(i)) => RichText::new(format!("{} of {n}", i + 1)).color(pal.muted),
            (None, n, None) => RichText::new(format!("{n} found")).color(pal.muted),
        };
        ui.label(label.size(font::SMALL));
        if ui
            .small_button("↑")
            .on_hover_text(format!("Previous (Shift+Enter, {})", crate::commands_ui::keys_of(ws, Command::FindPrev)))
            .clicked()
        {
            step = Some(true);
        }
        if ui.small_button("↓").on_hover_text(format!("Next (Enter, {})", crate::commands_ui::keys_of(ws, Command::FindNext))).clicked() {
            step = Some(false);
        }
        ui.separator();
        if ws.find.replace_mode {
            ui.add(egui::TextEdit::singleline(&mut ws.find.replacement).hint_text("Replace with").desired_width(180.0));
            if ui.small_button("Replace").clicked() {
                ws.replace_current();
                out.jumped = true;
            }
            if ui.small_button("All").on_hover_text("Replace all in this note (one undo step)").clicked() {
                ws.replace_all_in_note();
            }
        } else if ui
            .small_button("Replace…")
            .on_hover_ui(|ui| {
                let keys = quire_app::keymap::Keymap::new(&ws.settings.commands).label(Command::FindReplace, cfg!(target_os = "macos"));
                ui.label(keys);
            })
            .clicked()
        {
            ws.find.replace_mode = true;
        }
        if ui.small_button("In all notes…").on_hover_text(crate::commands_ui::keys_of(ws, Command::VaultReplace)).clicked() {
            out.run = Some(Command::VaultReplace);
        }
        if close_button(ui, "Close (Esc)", pal).clicked() {
            ws.find.open = false;
            out.jumped = true;
        }
    });
    if let Some(back) = step
        && ws.find_step(back)
    {
        out.reveal_only = true;
    }
    out
}
