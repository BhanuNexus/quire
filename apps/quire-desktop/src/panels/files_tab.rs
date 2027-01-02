// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;

use egui::text::LayoutJob;
use egui::{FontId, RichText};
use quire_app::bookmarks::Bookmark;
use quire_app::vault::NotePath;
use quire_app::{Command, Workspace};

use super::note_menu::{NoteAction, note_menu};
use super::sidebar::SidebarState;
use crate::bookmarks_ui::toggle_in_menu;
use crate::design::parts::disclosure;
use crate::design::tokens::{font, height, radius, space, stroke};
use crate::theme::Palette;

#[derive(PartialEq, Eq)]
pub(super) struct FilesKey {
    pub(super) index_version: u64,
    pub(super) sort_generation: u64,
    pub(super) other_files: Vec<NotePath>,
    pub(super) instructions: Option<NotePath>,
}

pub(super) struct FilesCache {
    pub(super) key: FilesKey,
    pub(super) count: usize,
    pub(super) tree: BTreeMap<String, Vec<NotePath>>,
    pub(super) ordered: Vec<(String, Vec<NotePath>)>,
}

pub(super) fn folder_tree(paths: &[NotePath]) -> BTreeMap<String, Vec<NotePath>> {
    let mut m: BTreeMap<String, Vec<NotePath>> = BTreeMap::new();
    for p in paths {
        m.entry(p.folder().to_string()).or_default().push(p.clone());
    }
    for v in m.values_mut() {
        v.sort_by_key(|p| p.stem().to_lowercase());
    }
    m
}

#[derive(Default)]
pub(super) struct FileEvents {
    pub(super) open: Option<(NotePath, bool)>,
    pub(super) file_action: Option<(NotePath, NoteAction)>,
    pub(super) folder_action: Option<(String, Command)>,
    pub(super) pin: Option<quire_app::DocId>,
    pub(super) sort: Option<(String, quire_app::nav::SortMode, Vec<NotePath>)>,
    pub(super) reorder: Option<(String, Vec<NotePath>, NotePath, Option<NotePath>)>,
    pub(super) icon: Option<(String, String)>,
    pub(super) bookmark: Option<Bookmark>,
}

const FOLDER_ICONS: &[&str] = &["📁", "🗂", "📂", "📚", "📘", "📒", "📝", "🗒", "💡", "⭐", "🏠", "💼", "🧪", "🎯", "🗓", "📦"];

pub(super) fn note_label(ws: &Workspace, p: &NotePath) -> String {
    let name = quire_app::nav::display_name(ws, p);
    match quire_app::themes::note_icon(ws, p) {
        Some(icon) => format!("{icon} {name}"),
        None => name,
    }
}

const EXCERPT_CHARS: usize = 160;
const EXCERPT_SOURCE_BYTES: usize = 1024;
const NOTE_ROW_HEIGHT: f32 = 26.0;

fn note_row(ui: &mut egui::Ui, ws: &Workspace, p: &NotePath, active: Option<&NotePath>, draggable: bool, pal: &Palette) -> egui::Response {
    let is_active = active == Some(p);
    let label = note_label(ws, p);
    let r = crate::design::parts::row(ui, &label, is_active, NOTE_ROW_HEIGHT, pal, |painter, rect| {
        let color = if is_active { pal.strong } else { pal.text };
        let mut job = LayoutJob::simple_singleline(label.clone(), FontId::proportional(font::BODY), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 20.0);
        let galley = painter.layout_job(job);
        let y = rect.center().y - galley.size().y / 2.0;
        painter.galley(egui::pos2(rect.left() + 10.0, y), galley, color);
    });
    let r = if draggable { ui.interact(r.rect, r.id, egui::Sense::click_and_drag()) } else { r };
    if draggable && r.drag_started() {
        egui::DragAndDrop::set_payload(ui.ctx(), p.clone());
    }
    if draggable && r.dnd_hover_payload::<NotePath>().is_some_and(|d| *d != *p) {
        let y = r.rect.top();
        ui.painter()
            .line_segment([egui::pos2(r.rect.left(), y), egui::pos2(r.rect.right(), y)], egui::Stroke::new(stroke::STRONG, pal.accent));
    }
    r.on_hover_text(p.as_str())
}

pub(super) fn instructions_row(ui: &mut egui::Ui, path: &NotePath, approved: bool, active: bool, pal: &Palette) -> egui::Response {
    let (badge, color) = if approved { ("Agent instructions", pal.muted) } else { ("Review changes", pal.warn) };
    let name = path.file_name().to_string();
    let r = crate::design::parts::row(ui, &name, active, height::CONTROL, pal, |painter, rect| {
        painter.text(
            egui::pos2(rect.left() + 10.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            &name,
            FontId::proportional(font::BODY),
            if active { pal.strong } else { pal.text },
        );
        painter.text(
            egui::pos2(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            badge,
            FontId::proportional(font::CAPTION),
            color,
        );
    });
    let hint = if approved {
        "What agents read first. Edit it here; saving approves it on this device."
    } else {
        "Changed outside Quire: agents get it only after you approve it (Inbox)."
    };
    r.on_hover_text(hint)
}

pub(super) fn note_row_events(ui: &egui::Ui, ws: &Workspace, r: &egui::Response, p: &NotePath, ev: &mut FileEvents) {
    let mods = ui.input(|i| i.modifiers);
    if r.clicked() {
        ev.open = Some((p.clone(), mods.command));
    }
    if r.middle_clicked() {
        ev.open = Some((p.clone(), true));
    }
    if r.double_clicked()
        && let Some(d) = ws.docs().iter().find(|d| d.path.as_ref() == Some(p))
    {
        ev.pin = Some(d.id);
    }
    if let Some(a) = note_menu(r, ws, p) {
        ev.file_action = Some((p.clone(), a));
    }
}

fn folder_menu(ui: &mut egui::Ui, ws: &Workspace, folder: &str, shown: &[NotePath], ev: &mut FileEvents) {
    if ui.button("New note here").clicked() {
        ev.folder_action = Some((folder.to_string(), Command::NewInFolder));
        ui.close();
    }
    if ui.button("New project…").clicked() {
        ev.folder_action = Some((folder.to_string(), Command::NewProject));
        ui.close();
    }
    if !folder.is_empty() && toggle_in_menu(ui, ws, &Bookmark::Folder(folder.to_string())) {
        ev.bookmark = Some(Bookmark::Folder(folder.to_string()));
    }
    ui.separator();
    let current = quire_app::nav::sort_mode(ws, folder);
    ui.menu_button("Sort by", |ui| {
        for m in quire_app::nav::SortMode::ALL {
            if ui.selectable_label(m == current, m.label()).clicked() {
                ev.sort = Some((folder.to_string(), m, shown.to_vec()));
                ui.close();
            }
        }
    });
    if !folder.is_empty() {
        ui.menu_button("Icon", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.set_max_width(200.0);
                for icon in FOLDER_ICONS {
                    if ui.button(*icon).clicked() {
                        ev.icon = Some((folder.to_string(), (*icon).to_string()));
                        ui.close();
                    }
                }
            });
            if ws.features.themes.folder_icon(folder).is_some() && ui.button("No icon").clicked() {
                ev.icon = Some((folder.to_string(), String::new()));
                ui.close();
            }
        });
    }
}

fn folder_label(ws: &Workspace, folder: &str) -> String {
    if let Some(badge) = crate::lock_ui::folder_badge(ws, folder) {
        return format!("{badge} {folder}");
    }
    match ws.features.themes.folder_icon(folder) {
        Some(icon) => format!("{icon} {folder}"),
        None => folder.to_string(),
    }
}

pub(super) fn sorted_notes(ws: &mut Workspace, folder: &str, notes: &[NotePath]) -> Vec<NotePath> {
    let mut v = notes.to_vec();
    quire_app::nav::sorted(ws, folder, &mut v);
    v
}

fn rows_out_of_view(top: f32, step: f32, view: egui::Rangef) -> usize {
    if top > view.max { usize::MAX } else { ((view.min - NOTE_ROW_HEIGHT - top) / step).ceil().max(0.0) as usize }
}

pub(super) fn file_tree(
    ui: &mut egui::Ui,
    ws: &mut Workspace,
    ordered: &[(String, Vec<NotePath>)],
    active: Option<&NotePath>,
    pal: &Palette,
    ev: &mut FileEvents,
) {
    let reveal = ws.features.nav.reveal_folder.take();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for (folder, notes) in ordered {
            let manual = quire_app::nav::sort_mode(ws, folder) == quire_app::nav::SortMode::Manual;
            let mut draw = |ui: &mut egui::Ui| {
                ui.spacing_mut().item_spacing.y = space::HAIR;
                let dragging = egui::DragAndDrop::has_any_payload(ui.ctx());
                let active_at = notes.iter().position(|p| active == Some(p));
                let mut next_row = 0;
                while let Some(p) = notes.get(next_row) {
                    let i = next_row;
                    next_row += 1;
                    let next = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), NOTE_ROW_HEIGHT));
                    let kept = active_at.filter(|a| *a >= i).unwrap_or(notes.len() - 1);
                    if !ui.is_rect_visible(next) && !dragging && i < kept {
                        let step = NOTE_ROW_HEIGHT + ui.spacing().item_spacing.y;
                        let rows = rows_out_of_view(next.top(), step, ui.clip_rect().y_range()).clamp(1, kept - i);
                        ui.allocate_exact_size(
                            egui::vec2(next.width(), rows as f32 * step - ui.spacing().item_spacing.y),
                            egui::Sense::hover(),
                        );
                        ui.skip_ahead_auto_ids(rows - 1);
                        next_row = i + rows;
                        continue;
                    }
                    let r = note_row(ui, ws, p, active, manual, pal);
                    note_row_events(ui, ws, &r, p, ev);
                    if manual && let Some(dragged) = r.dnd_release_payload::<NotePath>() {
                        if dragged.folder() == p.folder() && *dragged != *p {
                            ev.reorder = Some((folder.clone(), notes.clone(), (*dragged).clone(), Some(p.clone())));
                        }
                    } else if manual && i + 1 == notes.len() {
                        let (rest, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 10.0), egui::Sense::hover());
                        if let Some(dragged) = resp.dnd_release_payload::<NotePath>()
                            && dragged.folder() == p.folder()
                        {
                            ev.reorder = Some((folder.clone(), notes.clone(), (*dragged).clone(), None));
                        }
                        if resp.dnd_hover_payload::<NotePath>().is_some() {
                            ui.painter().line_segment([rest.left_top(), rest.right_top()], egui::Stroke::new(stroke::STRONG, pal.accent));
                        }
                    }
                }
            };
            if folder.is_empty() {
                draw(ui);
                continue;
            }
            let revealing = reveal.as_deref().is_some_and(|r| r.eq_ignore_ascii_case(folder));
            let mut header = egui::CollapsingHeader::new(RichText::new(folder_label(ws, folder)).color(pal.muted).size(font::SMALL))
                .icon(disclosure)
                .id_salt(folder)
                .default_open(true);
            if revealing {
                header = header.open(Some(true));
            }
            let resp = header.show(ui, draw);
            if revealing {
                let r = resp.header_response.rect;
                ui.painter().rect_stroke(
                    r.expand(2.0),
                    radius::CONTROL,
                    egui::Stroke::new(stroke::REGULAR, pal.accent),
                    egui::StrokeKind::Outside,
                );
                ui.scroll_to_rect(r, Some(egui::Align::TOP));
            }
            resp.header_response.context_menu(|ui| folder_menu(ui, ws, folder, notes, ev));
        }
    });
}

pub(super) fn two_pane(
    ui: &mut egui::Ui,
    ws: &mut Workspace,
    st: &mut SidebarState,
    tree: &BTreeMap<String, Vec<NotePath>>,
    active: Option<&NotePath>,
    pal: &Palette,
    ev: &mut FileEvents,
) {
    if let Some(f) = ws.features.nav.reveal_folder.take() {
        st.browse_folder = Some(f);
    }
    let folder =
        st.browse_folder.clone().filter(|f| tree.contains_key(f)).unwrap_or_else(|| active.map_or_default(|p| p.folder().to_string()));
    let notes = tree.get(&folder).map_or_default(|n| sorted_notes(ws, &folder, n));
    let times = quire_app::nav::note_times(ws, &notes);
    let full = ui.available_rect_before_wrap();
    let left_w = (full.width() * 0.38).clamp(90.0, 180.0);
    let left = egui::Rect::from_min_size(full.min, egui::vec2(left_w, full.height()));
    let right = egui::Rect::from_min_max(egui::pos2(full.min.x + left_w + 8.0, full.min.y), full.max);
    ui.painter().line_segment(
        [egui::pos2(left.right() + 4.0, full.top()), egui::pos2(left.right() + 4.0, full.bottom())],
        egui::Stroke::new(stroke::HAIRLINE, pal.border),
    );
    let mut l = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(egui::Layout::top_down(egui::Align::Min)));
    egui::ScrollArea::vertical().id_salt("quire-browse-folders").auto_shrink([false, false]).show(&mut l, |ui| {
        ui.spacing_mut().item_spacing.y = space::HAIR;
        for f in tree.keys() {
            let depth = if f.is_empty() { 0 } else { f.matches('/').count() };
            let name = if f.is_empty() { "Notes".to_string() } else { f.rsplit('/').next().unwrap_or(f).to_string() };
            let label = match ws.features.themes.folder_icon(f) {
                Some(icon) => format!("{icon} {name}"),
                None => name,
            };
            let selected = *f == folder;
            let r = crate::design::parts::row(ui, &label, selected, height::SMALLEST_TARGET, pal, |painter, rect| {
                let mut job = LayoutJob::simple_singleline(
                    label.clone(),
                    FontId::proportional(font::SMALL),
                    if selected { pal.strong } else { pal.text },
                );
                job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 12.0 - depth as f32 * 10.0);
                let g = painter.layout_job(job);
                painter.galley(egui::pos2(rect.left() + 6.0 + depth as f32 * 10.0, rect.center().y - g.size().y / 2.0), g, pal.text);
            });
            if r.clicked() {
                st.browse_folder = Some(f.clone());
            }
            let shown = tree.get(f).cloned().unwrap_or_default();
            r.context_menu(|ui| folder_menu(ui, ws, f, &shown, ev));
        }
    });
    let mut r = ui.new_child(egui::UiBuilder::new().max_rect(right).layout(egui::Layout::top_down(egui::Align::Min)));
    egui::ScrollArea::vertical().id_salt(("quire-browse-notes", folder.as_str())).auto_shrink([false, false]).show(&mut r, |ui| {
        ui.spacing_mut().item_spacing.y = space::HAIR;
        let ix = ws.index().read();
        let previews: Vec<String> = notes
            .iter()
            .map(|p| {
                ix.plain_start(p, EXCERPT_SOURCE_BYTES)
                    .trim()
                    .chars()
                    .take(EXCERPT_CHARS)
                    .map(|c| if c == '\n' { ' ' } else { c })
                    .collect()
            })
            .collect();
        drop(ix);
        for (p, preview) in notes.iter().zip(&previews) {
            let is_active = active == Some(p);
            let title = note_label(ws, p);
            let date =
                times.get(p).map_or_default(|(m, _)| quire_app::local_time_fmt(*m).split(' ').next().unwrap_or_default().to_string());
            let resp = crate::design::parts::row(ui, &title, is_active, 64.0, pal, |painter, rect| {
                let w = rect.width() - 16.0;
                let mut job = LayoutJob::simple_singleline(title.clone(), FontId::proportional(font::BODY), pal.strong);
                job.wrap = egui::text::TextWrapping::truncate_at_width(w);
                let g = painter.layout_job(job);
                painter.galley(egui::pos2(rect.left() + 8.0, rect.top() + 5.0), g, pal.strong);
                painter.text(
                    egui::pos2(rect.left() + 8.0, rect.top() + 23.0),
                    egui::Align2::LEFT_TOP,
                    &date,
                    FontId::proportional(font::CAPTION),
                    pal.muted,
                );
                let mut job = LayoutJob::simple(preview.clone(), FontId::proportional(font::CAPTION), pal.muted, w);
                job.wrap.max_rows = 2;
                job.wrap.break_anywhere = false;
                job.wrap.overflow_character = Some('…');
                let g = painter.layout_job(job);
                painter.galley(egui::pos2(rect.left() + 8.0, rect.top() + 37.0), g, pal.muted);
            });
            let resp = resp.on_hover_text(p.as_str());
            note_row_events(ui, ws, &resp, p, ev);
        }
        if notes.is_empty() {
            ui.label(RichText::new("No notes in this folder.").color(pal.muted).size(font::SMALL));
        }
    });
    ui.allocate_rect(full, egui::Sense::hover());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_out_of_view_are_those_before_the_first_visible_one() {
        let view = egui::Rangef::new(100.0, 500.0);
        for step in [NOTE_ROW_HEIGHT, NOTE_ROW_HEIGHT + 1.0] {
            for top in -3_000i16..700 {
                let top = f32::from(top) * 0.5;
                let visible = |row: usize| {
                    let y = top + row as f32 * step;
                    y + NOTE_ROW_HEIGHT >= view.min && y <= view.max
                };
                let want = (0..200).position(visible).unwrap_or(usize::MAX);
                assert_eq!(rows_out_of_view(top, step, view), want, "{top} {step}");
            }
        }
    }
}
