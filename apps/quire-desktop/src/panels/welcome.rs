// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::RichText;

use crate::design::parts::primary_button;
use crate::design::tokens::{font, space};
use crate::theme::Palette;

pub(crate) enum WelcomeAction {
    None,
    Browse,
    Sample,
}

const FIRST_CHOICE: egui::Vec2 = egui::vec2(260.0, 40.0);

pub(crate) fn welcome(ui: &mut egui::Ui, pal: &Palette) -> WelcomeAction {
    let mut act = WelcomeAction::None;
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.22).max(24.0));
        ui.label(RichText::new("Quire").font(crate::theme::title_font(font::HERO)).color(pal.strong));
        ui.label(RichText::new("A fast, local-first Markdown notepad.").size(font::TITLE).color(pal.muted));
        ui.add_space(space::PAGE);
        if ui.add(primary_button("Open a notes folder…", pal).min_size(FIRST_CHOICE)).clicked() {
            act = WelcomeAction::Browse;
        }
        ui.add_space(space::BASE);
        if ui.add(egui::Button::new("Explore the sample vault").min_size(FIRST_CHOICE)).clicked() {
            act = WelcomeAction::Sample;
        }
        ui.add_space(space::SECTION);
        ui.label(
            RichText::new("Notes stay plain .md files on your disk. Works with folders from Obsidian, iA Writer, Logseq…")
                .color(pal.muted)
                .size(font::BODY),
        );
    });
    act
}
