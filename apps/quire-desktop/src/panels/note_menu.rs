// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_app::bookmarks::Bookmark;
use quire_app::vault::NotePath;
use quire_app::{Command, Workspace};

use super::PanelOut;
use crate::bookmarks_ui::toggle_in_menu;

#[derive(Clone, Copy)]
pub(super) enum NoteAction {
    OpenSide,
    Rename,
    Move,
    History,
    Bookmark,
    CopyLink,
    CopyHtml,
    Reveal,
    Trash,
}

pub(super) fn note_menu(resp: &egui::Response, ws: &Workspace, path: &NotePath) -> Option<NoteAction> {
    let mut act = None;
    resp.context_menu(|ui| {
        if toggle_in_menu(ui, ws, &Bookmark::Note(path.clone())) {
            act = Some(NoteAction::Bookmark);
        }
        for (label, a) in [
            ("Open to the side", NoteAction::OpenSide),
            ("Rename…", NoteAction::Rename),
            ("Move to folder…", NoteAction::Move),
            ("Version history…", NoteAction::History),
            ("Copy [[link]]", NoteAction::CopyLink),
            ("Copy as HTML", NoteAction::CopyHtml),
            ("Show in folder", NoteAction::Reveal),
        ] {
            if ui.button(label).clicked() {
                act = Some(a);
                ui.close();
            }
        }
        ui.separator();
        if ui.button("Move to trash…").clicked() {
            act = Some(NoteAction::Trash);
            ui.close();
        }
    });
    act
}

pub(super) fn apply_note_action(ctx: &egui::Context, ws: &mut Workspace, path: &NotePath, act: NoteAction, out: &mut PanelOut) {
    match act {
        NoteAction::OpenSide => out.open_side = Some(path.clone()),
        NoteAction::Bookmark => ws.toggle_bookmark(&Bookmark::Note(path.clone())),
        NoteAction::CopyHtml => out.copy_html = Some(path.clone()),
        NoteAction::CopyLink => {
            ctx.copy_text(format!("[[{}]]", path.stem()));
            ws.notify(quire_app::workspace::NoticeLevel::Info, format!("Copied [[{}]]", path.stem()));
        }
        NoteAction::Reveal => {
            if let Some(dir) = ws.vault_root().map(|r| r.join(path.folder())) {
                crate::links_out::open_own_path(ctx, &dir);
            }
        }
        NoteAction::Rename | NoteAction::Move | NoteAction::History | NoteAction::Trash => {
            if ws.active_doc().and_then(|d| d.path.as_ref()) != Some(path) && ws.open_note(path).is_none() {
                return;
            }
            out.run = Some(match act {
                NoteAction::Rename => Command::RenameNote,
                NoteAction::Move => Command::MoveNote,
                NoteAction::History => Command::ShowHistory,
                _ => Command::DeleteNote,
            });
        }
    }
}
