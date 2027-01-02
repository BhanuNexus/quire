// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{Align2, Color32, Id, Key, Rect, RichText, Vec2};
use quire_app::Workspace;
use quire_app::index::NameMatch;
use quire_app::vault::NotePath;
use quire_canvas::geom::Align;
use quire_canvas::{Color, Node, NodeKind};

use super::{AddPopup, CanvasSurface, Editing, MenuTarget, Mode, ink};
use crate::design::tokens::{font, space};
use crate::panels::PanelOut;
use crate::theme::Palette;

pub(super) fn note_added_by_enter(ws: &Workspace, query: &str) -> Option<NotePath> {
    let best = ws.index().read().quick_open(query, 1).into_iter().next()?;
    (best.name_match != NameMatch::NearSpelling).then_some(best.path)
}

impl CanvasSurface {
    pub(super) fn toolbar(&mut self, ui: &mut egui::Ui, rect_hint: Option<Rect>, pal: &Palette) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = space::TIGHT;
            for (m, icon, tip) in [(Mode::Select, "⬉", "Select (V)"), (Mode::Hand, "✋", "Move the view (H, or hold Space)")] {
                if ui.selectable_label(self.mode == m, RichText::new(icon).size(font::LEAD)).on_hover_text(tip).clicked() {
                    self.mode = m;
                }
            }
            if ui.button("+ Card").on_hover_text("New text card (or double-click the canvas)").clicked()
                && let Some(r) = rect_hint
            {
                let c = self.to_canvas(r, r.center());
                self.add_text_card(c);
            }
            if ui.button("+ File…").on_hover_text("Add a note, PDF, image or canvas as a card").clicked()
                && let Some(r) = rect_hint
            {
                self.add = Some(AddPopup { at: self.to_canvas(r, r.center()), ..AddPopup::default() });
            }
            ui.separator();
            let mut tool = match self.mode {
                Mode::Ink(t) => Some(t),
                _ => None,
            };
            if ink::toolbar(ui, &mut tool, &mut self.ink, pal) {
                self.mode = tool.map_or(Mode::Select, Mode::Ink);
            }
            ui.separator();
            let inking = matches!(self.mode, Mode::Ink(_));
            let any = !self.sel.is_empty() || self.sel_edge.is_some();
            if !inking {
                ui.add_enabled_ui(any, |ui| {
                    ui.menu_button("🎨", |ui| {
                        if ui.button("No colour").clicked() {
                            self.set_color(None);
                            ui.close();
                        }
                        for k in 1..=6u8 {
                            let (r, g, b) = Color::Preset(k).rgb();
                            if ui.button(RichText::new(format!("● {}", Color::preset_name(k))).color(Color32::from_rgb(r, g, b))).clicked()
                            {
                                self.set_color(Some(k.to_string()));
                                ui.close();
                            }
                        }
                    })
                    .response
                    .on_hover_text("Colour");
                });
                ui.add_enabled_ui(self.sel.len() >= 2, |ui| {
                    ui.menu_button("☰", |ui| {
                        for (label, a) in [
                            ("Align left", Align::Left),
                            ("Align centres", Align::CenterX),
                            ("Align right", Align::Right),
                            ("Align top", Align::Top),
                            ("Align middles", Align::CenterY),
                            ("Align bottom", Align::Bottom),
                        ] {
                            if ui.button(label).clicked() {
                                self.align(Some(a), None);
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.add_enabled(self.sel.len() >= 3, egui::Button::new("Space evenly across")).clicked() {
                            self.align(None, Some(true));
                            ui.close();
                        }
                        if ui.add_enabled(self.sel.len() >= 3, egui::Button::new("Space evenly down")).clicked() {
                            self.align(None, Some(false));
                            ui.close();
                        }
                    })
                    .response
                    .on_hover_text("Align and distribute");
                    if ui.button("▣").on_hover_text("Group (Ctrl+G)").clicked() {
                        self.group_selection();
                    }
                });
            }
            ui.separator();
            if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("⟲")).on_hover_text("Undo (Ctrl+Z)").clicked() {
                self.finish_editing();
                self.step_back();
            }
            if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("⟳")).on_hover_text("Redo (Ctrl+Shift+Z)").clicked() {
                self.step_forward();
            }
            ui.separator();
            ui.toggle_value(&mut self.grid, "Grid");
            ui.toggle_value(&mut self.snap, "Snap").on_hover_text("Line cards up on the grid when moving and resizing");
            ui.separator();
            if let Some(r) = rect_hint {
                if ui.small_button("−").clicked() {
                    self.zoom_at(r, r.center(), 1.0 / 1.25);
                }
                if ui.button(format!("{:.0} %", self.zoom * 100.0)).on_hover_text("Fit everything (Ctrl+0)").clicked() {
                    self.fit(r);
                }
                if ui.small_button("+").clicked() {
                    self.zoom_at(r, r.center(), 1.25);
                }
            }
            if self.dirty {
                ui.label(RichText::new("●").color(pal.muted)).on_hover_text("Saving…");
            }
        });
    }

    pub(super) fn add_popup(&mut self, ctx: &egui::Context, ws: &Workspace, pal: &Palette) {
        let Some(add) = &mut self.add else { return };
        let mut chosen = None;
        let mut close = false;
        egui::Window::new("Add a note or file")
            .id(Id::unique(("quire-canvas-add", self.path.as_str())))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 120.0))
            .show(ctx, |ui| {
                ui.set_width(380.0);
                let r = ui.add(egui::TextEdit::singleline(&mut add.query).hint_text("Search notes and files").desired_width(f32::INFINITY));
                if !add.focused {
                    r.request_focus();
                    add.focused = true;
                }
                let q = add.query.to_lowercase();
                let mut items: Vec<NotePath> = ws.index().read().quick_open(&add.query, 12).into_iter().map(|h| h.path).collect();
                items.extend(
                    ws.other_files()
                        .into_iter()
                        .filter(|p| !p.as_str().ends_with(".canvas") || *p != self.path)
                        .filter(|p| q.is_empty() || p.as_str().to_lowercase().contains(&q))
                        .take(12),
                );
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for p in items {
                        if ui.selectable_label(false, p.as_str()).clicked() {
                            chosen = Some(p);
                        }
                    }
                });
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    chosen = note_added_by_enter(ws, &add.query);
                }
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                    ui.label(RichText::new("Notes show their first lines; PDFs their first page.").size(font::CAPTION).color(pal.muted));
                });
            });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            close = true;
        }
        if let Some(p) = chosen {
            let at = add.at;
            self.add = None;
            self.add_file_card(&p, at);
        } else if close {
            self.add = None;
        }
    }

    pub(super) fn context_menu(&mut self, ui: &mut egui::Ui, ws: &mut Workspace, out: &mut PanelOut) {
        let Some(MenuTarget { at, node, edge }) = self.menu_at.clone() else {
            ui.close();
            return;
        };
        if let Some(id) = node {
            let kind = self.canvas.node(&id).map(Node::node_kind);
            if matches!(kind, Some(NodeKind::Text | NodeKind::Group)) && ui.button("Edit").clicked() {
                self.start_editing(&id);
                ui.close();
            }
            if matches!(kind, Some(NodeKind::File | NodeKind::Link)) && ui.button("Open").clicked() {
                out.jumped |= self.open_card(ws, ui.ctx(), &id);
                ui.close();
            }
            if ui.button("Bring to front").clicked() {
                self.bring_forward(true);
                ui.close();
            }
            if ui.button("Send to back").clicked() {
                self.bring_forward(false);
                ui.close();
            }
            if self.sel.len() > 1 && ui.button("Group").clicked() {
                self.group_selection();
                ui.close();
            }
            if ui.button("Copy").clicked() {
                if let Some(t) = self.copy_text() {
                    ui.ctx().copy_text(t);
                }
                ui.close();
            }
            ui.separator();
            if ui.button("Delete").clicked() {
                self.delete_selection();
                ui.close();
            }
        } else if let Some(id) = edge {
            if ui.button("Edit label").clicked() {
                let buf = self.canvas.edge(&id).and_then(|e| e.label.clone()).unwrap_or_default();
                self.editing = Some(Editing::EdgeLabel { id: id.clone(), buf });
                ui.close();
            }
            if ui.button("Arrow at both ends").clicked() {
                self.checkpoint(&[]);
                if let Some(e) = self.canvas.edges.iter_mut().find(|e| e.id == id) {
                    e.from_end = Some("arrow".into());
                    e.to_end = Some("arrow".into());
                }
                ui.close();
            }
            if ui.button("No arrows").clicked() {
                self.checkpoint(&[]);
                if let Some(e) = self.canvas.edges.iter_mut().find(|e| e.id == id) {
                    e.from_end = Some("none".into());
                    e.to_end = Some("none".into());
                }
                ui.close();
            }
            ui.separator();
            if ui.button("Delete").clicked() {
                self.delete_selection();
                ui.close();
            }
        } else {
            if ui.button("Add card here").clicked() {
                self.add_text_card(at);
                ui.close();
            }
            if ui.button("Add note or file…").clicked() {
                self.add = Some(AddPopup { at, ..AddPopup::default() });
                ui.close();
            }
            if ui.button("Select all").clicked() {
                self.sel = self.canvas.nodes.iter().map(|n| n.id.clone()).collect();
                ui.close();
            }
        }
    }
}
