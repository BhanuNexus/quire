// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::RichText;
use quire_app::Workspace;

use super::{modal, modal_width};
use crate::design::access::Access;
use crate::design::tokens::{font, space};
use crate::theme::Palette;

#[derive(Default)]
pub(crate) struct ProjectState {
    p: quire_app::projects::NewProject,
    focused: bool,
    error: Option<String>,
}

pub(crate) fn new_project(ctx: &egui::Context, st: &mut ProjectState, ws: &mut Workspace, pal: &Palette) -> (bool, bool) {
    let (mut close, mut create) = (false, false);
    if st.p.status.is_empty() {
        st.p.status = "planned".into();
    }
    modal(ctx, "quire-new-project", pal).show(ctx, |ui| {
        ui.set_width(modal_width(ctx, 440.0));
        ui.heading("New project");
        ui.label(
            RichText::new(
                "A note in Projects/ with status, due date and owner. It appears on the project board, which is created if needed.",
            )
            .size(font::SMALL)
            .color(pal.muted),
        );
        ui.add_space(space::SNUG);
        egui::Grid::new("np-grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Name");
            let r = ui.add(egui::TextEdit::singleline(&mut st.p.name).hint_text("Website relaunch").desired_width(260.0)).named("Name");
            if !st.focused {
                r.request_focus();
                st.focused = true;
            }
            create |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.end_row();
            ui.label("Status");
            ui.horizontal(|ui| {
                for s in quire_app::projects::STATUSES {
                    ui.selectable_value(&mut st.p.status, s.to_string(), s);
                }
            });
            ui.end_row();
            ui.label("Due");
            ui.add(egui::TextEdit::singleline(&mut st.p.due).hint_text("YYYY-MM-DD (optional)").desired_width(160.0)).named("Due");
            ui.end_row();
            ui.label("Owner");
            ui.add(egui::TextEdit::singleline(&mut st.p.owner).hint_text("optional").desired_width(160.0)).named("Owner");
            ui.end_row();
        });
        if let Some(e) = &st.error {
            ui.label(RichText::new(e).color(pal.danger).size(font::SMALL));
        }
        ui.label(RichText::new("Customise new projects by adding Templates/Project.md.").size(font::CAPTION).color(pal.muted));
        ui.separator();
        ui.horizontal(|ui| {
            create |= ui.add_enabled(!st.p.name.trim().is_empty(), egui::Button::new("Create project")).clicked();
            close |= ui.button("Cancel").clicked();
        });
    });
    if create && !st.p.name.trim().is_empty() {
        match ws.new_project(&st.p) {
            Ok(_) => return (true, true),
            Err(e) => st.error = Some(e),
        }
    }
    (close, false)
}
