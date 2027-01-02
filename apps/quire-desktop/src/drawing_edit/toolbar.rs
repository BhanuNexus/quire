// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::Instant;

use egui::RichText;
use quire_app::Workspace;
use quire_canvas::drawing::Drawing;

use super::tool::{SHORTCUTS, Tool, ToolButton};
use super::{AS_MARKDOWN, DrawingEditor, Elsewhere, Keep};
use crate::design::tokens::{font, inset, space};
use crate::panels::PanelOut;
use crate::theme::Palette;

impl DrawingEditor {
    pub(super) fn toolbar(&mut self, ui: &mut egui::Ui, ws: &mut Workspace, pal: &Palette, out: &mut PanelOut) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = space::HAIR;
            for ToolButton { tool: t, icon, name, keys } in Tool::BUTTONS {
                let r = ui.selectable_label(self.tool == t, RichText::new(icon).size(font::LEAD)).on_hover_text(format!("{name} — {keys}"));
                if r.clicked() {
                    self.finish_typing();
                    self.tool = t;
                    if t == Tool::Image {
                        self.picker = Some(String::new());
                    }
                }
            }
            ui.separator();
            if ui.add_enabled(self.hist.can_undo(), egui::Button::new("⟲")).on_hover_text("Undo — Ctrl+Z").clicked() {
                self.undo();
            }
            if ui.add_enabled(self.hist.can_redo(), egui::Button::new("⟳")).on_hover_text("Redo — Ctrl+Shift+Z").clicked() {
                self.redo();
            }
            ui.separator();
            ui.toggle_value(&mut self.grid, "Grid").on_hover_text("Show the grid — Ctrl+'");
            ui.toggle_value(&mut self.snap, "Snap").on_hover_text("Snap to the grid");
            if ui.button(format!("{:.0} %", self.zoom * 100.0)).on_hover_text("Zoom to 100 % — Ctrl+0 · Zoom to fit: Shift+1").clicked()
            {
                self.zoom = 1.0;
                self.zoomed_at = Some(Instant::now());
            }
            if ui.button("Fit").clicked() {
                self.fitted = false;
            }
            ui.toggle_value(&mut self.panel, "Style").on_hover_text("The properties panel");
            let keys = Tool::BUTTONS
                .iter()
                .map(|b| format!("{}: {}", b.keys, b.name))
                .chain(SHORTCUTS.iter().map(|(k, what)| {
                    format!("{}: {what}", k.replace("CloseBracket", "]").replace("OpenBracket", "[").replace("Quote", "'"))
                }))
                .collect::<Vec<_>>()
                .join("\n");
            ui.label(RichText::new("Keys").color(pal.muted)).on_hover_text(keys);
            if self.d.as_ref().is_some_and(Drawing::is_note)
                && ui.button("Markdown").on_hover_text("Open the drawing note as Markdown").clicked()
            {
                self.finish_typing();
                self.save(ws);
                if !self.dirty {
                    AS_MARKDOWN.with_borrow_mut(|m| m.insert(self.path.clone()));
                    out.jumped = ws.open_note(&self.path).is_some();
                    self.done = out.jumped;
                }
            }
            let (status, col) = if self.conflict.is_some() {
                ("Changed elsewhere".to_string(), pal.warn)
            } else if self.save_failed.is_some() {
                ("Not saved".to_string(), pal.danger)
            } else if self.dirty {
                ("Editing…".to_string(), pal.muted)
            } else {
                ("Saved".to_string(), pal.muted)
            };
            let lock = if self.locked_folder { " · 🔒 encrypted" } else { "" };
            ui.label(RichText::new(format!("{status}{lock}")).size(font::CAPTION).color(col));
        });
    }

    pub(super) fn conflict_bar(&mut self, ui: &mut egui::Ui, ws: &mut Workspace, pal: &Palette) {
        if self.conflict.is_none() {
            return;
        }
        egui::Frame::NONE.fill(pal.warn.gamma_multiply(0.15)).inner_margin(inset::TOOLBAR).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let gone = self.conflict == Some(Elsewhere::Deleted);
                ui.label(
                    RichText::new(if gone {
                        "This drawing was deleted or moved elsewhere."
                    } else {
                        "This drawing changed elsewhere while you were editing it."
                    })
                    .color(pal.strong),
                );
                if gone {
                    if ui.button("Save it again").on_hover_text("Write this drawing back under its name").clicked() {
                        self.resolve(ws, Keep::Mine);
                    }
                    if ui.button("Close").on_hover_text("Close the tab; unsaved edits are kept in a copy beside it").clicked() {
                        self.resolve(ws, Keep::Theirs);
                    }
                } else {
                    if ui.button("Keep mine").on_hover_text("Save this version; the other is kept in a copy beside it").clicked() {
                        self.resolve(ws, Keep::Mine);
                    }
                    if ui.button("Take theirs").on_hover_text("Show the other version; your edits are kept in a copy beside it").clicked() {
                        self.resolve(ws, Keep::Theirs);
                    }
                }
            });
        });
    }
}
