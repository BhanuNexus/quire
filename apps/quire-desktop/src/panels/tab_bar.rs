// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::RichText;
use quire_app::vault::NotePath;
use quire_app::{Command, Workspace};

use super::PanelOut;
use super::note_menu::{NoteAction, apply_note_action, note_menu};
use crate::design::icon::Icon;
use crate::design::parts::{document_tab, icon_button, search_opener};
use crate::design::tokens::{font, space};
use crate::theme::Palette;

const TITLE_BAR_ACTIONS_WIDTH: f32 = 380.0;

pub(crate) fn tab_bar(ui: &mut egui::Ui, ws: &mut Workspace, surfaces: &mut crate::surfaces::Surfaces, pal: &Palette) -> PanelOut {
    crate::theme::sync(ui.ctx(), ws);
    let mut out = PanelOut::default();
    let names: Vec<String> = ws
        .docs()
        .iter()
        .map(|d| match &d.path {
            Some(p) => {
                let name = quire_app::nav::display_name(ws, p);
                match quire_app::themes::note_icon(ws, p) {
                    Some(icon) => format!("{icon} {name}"),
                    None => name,
                }
            }
            None => d.title(),
        })
        .collect();
    let preview = ws.features.nav.preview;
    let surface_in_front = surfaces.active.is_some();
    ui.horizontal(|ui| {
        let sidebar = format!("Sidebar{}", crate::commands_ui::keys_paren(ws, Command::ToggleSidebar));
        if icon_button(ui, Icon::Sidebar, &sidebar, ws.settings.show_sidebar, pal).clicked() {
            out.run = Some(Command::ToggleSidebar);
        }
        ui.label(RichText::new(ws.vault_name()).font(crate::theme::title_font(font::BODY)).color(pal.strong));
        ui.separator();
        let mut close = None;
        let mut activate = None;
        let mut pin = None;
        let mut tab_action: Option<(usize, NotePath, NoteAction)> = None;
        let close_name = format!("Close tab{}", crate::commands_ui::keys_paren(ws, Command::CloseTab));
        egui::ScrollArea::horizontal().id_salt("tabs").max_width(ui.available_width() - TITLE_BAR_ACTIONS_WIDTH).show(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, d) in ws.docs().iter().enumerate() {
                    let active = ws.active_index() == Some(i);
                    let dot = if d.conflict {
                        " ⚠"
                    } else if d.is_dirty() {
                        " •"
                    } else {
                        ""
                    };
                    let label = format!("{}{dot}", names.get(i).cloned().unwrap_or_else(|| d.title()));
                    let is_preview = preview == Some(d.id);
                    let text = if is_preview { RichText::new(label).italics() } else { RichText::new(label) };
                    let tab = document_tab(ui, text, active && !surface_in_front, &close_name, pal);
                    let r = tab.response;
                    let r = match &d.path {
                        Some(p) if is_preview => r.on_hover_text(format!(
                            "{}\nPreview tab: the next note you open replaces it. Double-click or edit to keep it.",
                            p.as_str()
                        )),
                        Some(p) => r.on_hover_text(format!("{}\nDouble-click to rename · right-click for more", p.as_str())),
                        None => r,
                    };
                    if r.clicked() {
                        activate = Some(i);
                    }
                    if let Some(p) = &d.path {
                        if r.double_clicked() && is_preview {
                            pin = Some(d.id);
                        } else if r.double_clicked() {
                            tab_action = Some((i, p.clone(), NoteAction::Rename));
                        } else if let Some(a) = note_menu(&r, ws, p) {
                            tab_action = Some((i, p.clone(), a));
                        }
                    }
                    if r.middle_clicked() {
                        close = Some(d.id);
                    }
                    if tab.close {
                        close = Some(d.id);
                    }
                }
                surfaces.tab_strip(ui, ws, pal);
            });
        });
        if let Some(i) = activate {
            ws.set_active(i);
            out.jumped = true;
        }
        if let Some(id) = pin {
            quire_app::nav::pin(ws, id);
        }
        if let Some(id) = close {
            ws.close(id);
        }
        if let Some((i, p, a)) = tab_action {
            ws.set_active(i);
            apply_note_action(ui.ctx(), ws, &p, a, &mut out);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = space::TIGHT;
            for (icon, name, command, on) in [
                (Icon::PanelRight, "Insights", Command::ToggleInsights, ws.settings.show_insights),
                (Icon::Preview, "Preview", Command::TogglePreview, ws.settings.show_preview),
                (Icon::Help, "Keyboard shortcuts", Command::ShowShortcuts, false),
            ] {
                let name = format!("{name}{}", crate::commands_ui::keys_paren(ws, command));
                if icon_button(ui, icon, &name, on, pal).clicked() {
                    out.run = Some(command);
                }
            }
            let keys = crate::commands_ui::keys_of(ws, Command::CommandPalette);
            if search_opener(ui, "Search or run a command", &keys, pal).clicked() {
                out.run = Some(Command::CommandPalette);
            }
        });
    });
    out
}
