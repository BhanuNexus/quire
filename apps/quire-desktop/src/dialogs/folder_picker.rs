// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::RichText;
use quire_app::Workspace;

use super::{modal, modal_width};
use crate::design::tokens::{font, space};
use crate::theme::Palette;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FolderMode {
    NewNote,
    Move,
}

pub(crate) struct FolderState {
    mode: FolderMode,
    input: String,
    folders: Vec<String>,
    focused: bool,
    error: Option<String>,
}

impl FolderState {
    pub(crate) fn new(ws: &Workspace, mode: FolderMode) -> Self {
        let current = ws.active_doc().and_then(|d| d.path.as_ref()).map_or_default(|p| p.folder().to_string());
        let input = if mode == FolderMode::NewNote { current } else { String::new() };
        Self { mode, input, folders: ws.folders(), focused: false, error: None }
    }
}

pub(crate) fn folder_picker(ctx: &egui::Context, st: &mut FolderState, ws: &mut Workspace, pal: &Palette) -> (bool, bool) {
    let (mut close, mut go) = (false, false);
    let title = ws.active_doc().map_or_default(quire_app::Document::title);
    modal(ctx, "quire-folder-picker", pal).show(ctx, |ui| {
        ui.set_width(modal_width(ctx, 440.0));
        ui.heading(match st.mode {
            FolderMode::NewNote => "New note in folder".to_string(),
            FolderMode::Move => format!("Move “{title}”"),
        });
        ui.label(
            RichText::new("Pick a folder or type a new one, e.g. Work/Clients. Leave empty for the vault root.")
                .size(font::SMALL)
                .color(pal.muted),
        );
        ui.add_space(space::SNUG);
        let r = ui.add(egui::TextEdit::singleline(&mut st.input).hint_text("Folder").desired_width(f32::INFINITY));
        if !st.focused {
            r.request_focus();
            st.focused = true;
        }
        go |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let q = st.input.trim().to_lowercase();
        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
            for f in st.folders.iter().filter(|f| q.is_empty() || f.to_lowercase().contains(&q)) {
                if ui.selectable_label(st.input.trim() == f, f).clicked() {
                    st.input.clone_from(f);
                }
            }
        });
        if let Some(e) = &st.error {
            ui.label(RichText::new(e).color(pal.danger).size(font::SMALL));
        }
        ui.separator();
        ui.horizontal(|ui| {
            let label = match st.mode {
                FolderMode::NewNote => "Create note",
                FolderMode::Move => "Move",
            };
            go |= ui.button(label).clicked();
            close |= ui.button("Cancel").clicked();
            if st.mode == FolderMode::Move {
                ui.label(RichText::new("Links to the note keep working.").size(font::SMALL).color(pal.muted));
            }
        });
    });
    if go {
        let r = match st.mode {
            FolderMode::NewNote => ws.new_note_in(&st.input).map(|_| ()),
            FolderMode::Move => ws.move_active(&st.input),
        };
        match r {
            Ok(()) => return (true, true),
            Err(e) => st.error = Some(e),
        }
    }
    (close, false)
}
