// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::RichText;
use quire_app::Workspace;

use super::{modal, modal_width};
use crate::design::parts::primary_button;
use crate::design::tokens::{font, inset, radius, space};
use crate::theme::Palette;

#[cfg(test)]
pub(crate) const TOUR_STEPS: usize = TOUR.len();

const TOUR: [(&str, &str, &str); 5] = [
    (
        "Welcome to Quire",
        "Your notes are plain Markdown files in a folder you choose. Quire styles them as you type and saves automatically. Nothing leaves your computer unless you turn on an AI provider.",
        "Just start typing: the first line names the note",
    ),
    (
        "Find anything",
        "Jump to any note by name, run any command, or search every note by words and by meaning.",
        "{QuickOpen} quick open  ·  {CommandPalette} commands  ·  {SearchVault} search",
    ),
    (
        "Link your thinking",
        "Type [[ to link notes. The Insights panel shows backlinks, related notes and mentions you haven't linked yet. Renaming a note updates every link to it.",
        "[[  link  ·  {FollowLink} follow  ·  {RenameNote} or double-click a tab to rename",
    ),
    (
        "Organise without a database",
        "Project… in the + menu above your files makes a project note with status and due date, and a board to drag projects across. Right-click any note or folder for more. Properties and views are still plain text.",
        "{NewProject} new project  ·  right-click a note  ·  {ShowHistory} version history",
    ),
    (
        "Your notes, your AI",
        "Ask questions of your notes with cited answers, offline. Settings → AI is where you choose a provider, or no AI. The shortcut sheet lists everything else.",
        "{AskVault} ask  ·  {OpenSettings} settings  ·  {ShowShortcuts} all shortcuts",
    ),
];

pub(crate) fn tour(ctx: &egui::Context, step: &mut usize, ws: &mut Workspace, pal: &Palette) -> bool {
    let mut close = false;
    let last = TOUR.len() - 1;
    *step = (*step).min(last);
    let (title, body, keys) = TOUR[*step];
    let (left, right) =
        ctx.input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::Enter)));
    modal(ctx, "quire-tour", pal).show(ctx, |ui| {
        ui.set_width(modal_width(ctx, 480.0));
        ui.add_space(space::TIGHT);
        ui.label(RichText::new(format!("{} of {}", *step + 1, TOUR.len())).size(font::CAPTION).color(pal.muted));
        ui.label(RichText::new(title).font(crate::theme::title_font(font::HEADING)).color(pal.strong));
        ui.add_space(space::SNUG);
        ui.label(RichText::new(body).size(font::LEAD).color(pal.text));
        ui.add_space(space::ROOMY);
        egui::Frame::NONE.fill(pal.bg).corner_radius(radius::CONTROL).inner_margin(inset::CARD).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(crate::commands_ui::fill_keys(ws, keys)).monospace().size(font::SMALL).color(pal.accent));
        });
        if *step == last {
            ui.add_space(space::BASE);
            if ui.checkbox(&mut ws.settings.check_updates, "Tell me when a new version is out (checks GitHub once a day)").changed() {
                let _ = ws.settings.save();
            }
        }
        ui.add_space(space::ROOMY);
        ui.horizontal(|ui| {
            for i in 0..TOUR.len() {
                let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                let c = if i == *step { pal.accent } else { pal.border };
                ui.painter().circle_filled(r.center(), 3.5, c);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let next = if *step == last { "Start writing" } else { "Next" };
                if ui.add(primary_button(next, pal)).clicked() || right {
                    if *step == last {
                        close = true;
                    } else {
                        *step += 1;
                    }
                }
                if *step > 0 && (ui.button("Back").clicked() || left) {
                    *step -= 1;
                }
                if *step < last && ui.button(RichText::new("Skip tour").color(pal.muted)).clicked() {
                    close = true;
                }
            });
        });
    });
    close
}
