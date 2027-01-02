// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::OnceCell;

use egui::{RichText, Ui};
use quire_app::Workspace;

use crate::design::tokens::{font, space};
use crate::theme::Palette;

pub(crate) const SOURCE_URL: &str = "https://github.com/BhanuNexus/quire";

const DETAILS_HEIGHT: f32 = 160.0;

const MATH_FONT_NOTICE: &[(&str, &str)] = &[
    #[cfg(feature = "typeset")]
    ("STIX Two Math", quire_typeset::fonts::STIX_TWO_MATH_LICENSE),
];

pub(super) fn about(ui: &mut Ui, details: &OnceCell<String>, ws: &mut Workspace, pal: &Palette) {
    let edition = if crate::typeset_ui::AVAILABLE { "" } else { " Lite" };
    ui.label(RichText::new(format!("Quire{edition} {}", env!("CARGO_PKG_VERSION"))).strong().size(font::LEAD));
    if !crate::typeset_ui::AVAILABLE {
        ui.label(
            RichText::new(
                "This is the smaller edition: math, diagrams and PDF export come with the full download. Everything else is the \
                 same, and switching keeps your notes and settings.",
            )
            .size(font::SMALL)
            .color(pal.muted),
        );
        ui.hyperlink_to("Get the full edition", format!("{SOURCE_URL}/releases/latest"));
    }
    ui.label(RichText::new("A fast, local-first Markdown notepad.").color(pal.muted));
    ui.add_space(space::BASE);
    ui.label(
        "Quire is free software: you can redistribute it and/or modify it under the terms of the GNU Affero General \
         Public License, version 3 or (at your option) any later version. It comes with no warranty.",
    );
    ui.add_space(space::SNUG);
    ui.horizontal_wrapped(|ui| {
        ui.hyperlink_to("Source code", SOURCE_URL);
        ui.label("·");
        ui.hyperlink_to("Licence (AGPL-3.0)", format!("{SOURCE_URL}/blob/main/LICENSE"));
        ui.label("·");
        ui.hyperlink_to("Report a bug", format!("{SOURCE_URL}/issues/new/choose"));
        ui.label("·");
        ui.hyperlink_to("Discussions", format!("{SOURCE_URL}/discussions"));
    });
    ui.add_space(space::ROOMY);
    ui.separator();
    ui.collapsing("Details for a bug report", |ui| problem_details(ui, details, pal));
    ui.collapsing("Third-party notices", |ui| {
        ui.label(
            RichText::new(
                "Quire includes the Inter and JetBrains Mono fonts (and STIX Two Math in the full edition), under the SIL Open Font License 1.1, and English \
                 word lists for spell checking from SCOWL by Kevin Atkinson and the sources it draws on, including the UK \
                 Advanced Cryptics Dictionary. Their notices follow.",
            )
            .size(font::SMALL)
            .color(pal.muted),
        );
        let notices: Vec<(&str, &str)> = quire_spell::DICTIONARY_NOTICES
            .iter()
            .copied()
            .chain([
                ("Inter", include_str!("../../fonts/Inter-OFL.txt")),
                ("JetBrains Mono", include_str!("../../fonts/JetBrainsMono-OFL.txt")),
            ])
            .chain(MATH_FONT_NOTICE.iter().copied())
            .collect();
        for (name, text) in notices {
            ui.collapsing(name, |ui| {
                egui::ScrollArea::vertical().id_salt(("notice", name)).max_height(220.0).show(ui, |ui| {
                    ui.label(RichText::new(text).monospace().size(font::CAPTION));
                });
            });
        }
    });
    ui.separator();
    ui.label(RichText::new("Updates").strong());
    ui.checkbox(&mut ws.settings.check_updates, "Check for a new version once a day");
    ui.label(
        RichText::new("Asks GitHub for the latest release. Nothing about you or your notes is sent, and nothing is installed for you.")
            .size(font::SMALL)
            .color(pal.muted),
    );
    ui.horizontal(|ui| {
        let checking = ws.updates.checking();
        if ui.add_enabled(!checking, egui::Button::new(if checking { "Checking…" } else { "Check now" })).clicked() {
            ws.check_for_updates(true);
        }
        if let Some(r) = ws.updates.available.clone() {
            ui.hyperlink_to(format!("Get Quire {}", r.version), r.url);
        } else if let Some(s) = &ws.updates.status {
            ui.add(egui::Label::new(RichText::new(s).size(font::SMALL).color(pal.muted)).wrap());
        }
    });
}

fn problem_details(ui: &mut Ui, details: &OnceCell<String>, pal: &Palette) {
    let details = details.get_or_init(|| quire_app::crash_log::problem_details(!crate::typeset_ui::AVAILABLE));
    ui.label(
        RichText::new(
            "This is all there is to copy. Quire sends nothing by itself, and leaves out the words of your notes and their names.",
        )
        .size(font::SMALL)
        .color(pal.muted),
    );
    egui::ScrollArea::vertical().id_salt("problem details").max_height(DETAILS_HEIGHT).show(ui, |ui| {
        ui.label(RichText::new(details).monospace().size(font::CAPTION));
    });
    if ui.button("Copy details").clicked() {
        ui.ctx().copy_text(details.clone());
    }
}
