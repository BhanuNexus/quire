// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::RichText;
use quire_app::Workspace;

use super::PanelOut;
use crate::theme::Palette;

pub(crate) fn merge_banner(ui: &mut egui::Ui, ws: &mut Workspace, pal: &Palette) -> PanelOut {
    let mut out = PanelOut::default();
    let Some(doc) = ws.active_doc() else { return out };
    let Some(m) = &doc.pending_merge else { return out };
    let (id, n) = (doc.id, m.conflicts);
    let mut choice = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!(
                "⚠ This note was also changed elsewhere. {n} change{} conflict{} with your unsaved edits. Autosave is paused.",
                if n == 1 { "" } else { "s" },
                if n == 1 { "s" } else { "" }
            ))
            .color(pal.text),
        );
        if ui.button("Keep mine").on_hover_text("Save your version; the other one stays in version history").clicked() {
            choice = Some(quire_app::sync::Resolution::KeepMine);
        }
        if ui.button("Take theirs").on_hover_text("Use the other version (Undo brings yours back)").clicked() {
            choice = Some(quire_app::sync::Resolution::TakeTheirs);
        }
        if ui.button("Keep both").on_hover_text("Put both versions in the note between <<<<<<< and >>>>>>> lines").clicked() {
            choice = Some(quire_app::sync::Resolution::MergeWithMarkers);
        }
    });
    if let Some(how) = choice {
        ws.resolve_merge(id, how);
        out.jumped = true;
    }
    out
}
