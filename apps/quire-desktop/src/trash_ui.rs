// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::Duration;

use egui::{Label, RichText, Ui};
use quire_app::Workspace;
use quire_app::agent_state::Bg;
use quire_app::ai::human_size;
use quire_app::trash::files;
use quire_app::vault::TrashContents;

use crate::design::parts::{danger_button, dialog, hint};
use crate::design::tokens::space;
use crate::overlays::{OverlayResult, OverlayView};
use crate::theme::Palette;

const WIDTH: f32 = 440.0;
const LOOK_FOR_RESULT_EVERY: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(crate) struct EmptyTrashDialog {
    looking: Bg<Result<TrashContents, String>>,
    found: Option<Result<TrashContents, String>>,
}

impl EmptyTrashDialog {
    pub(crate) fn make(ws: &mut Workspace) -> Box<dyn OverlayView> {
        let mut dialog = Self::default();
        ws.look_in_trash(&mut dialog.looking);
        Box::new(dialog)
    }

    #[cfg(test)]
    pub(crate) fn sample(found: Result<TrashContents, String>) -> Self {
        Self { found: Some(found), ..Self::default() }
    }

    #[cfg(test)]
    pub(crate) fn sample_of(trashed_files: &[(&str, u64)], empty_folder: bool) -> Self {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let trash = dir.path().join(".trash");
        std::fs::create_dir_all(&trash).expect("the trash");
        for (name, bytes) in trashed_files {
            std::fs::File::create(trash.join(name)).and_then(|f| f.set_len(*bytes)).expect("a file without content on disk");
        }
        if empty_folder {
            std::fs::create_dir_all(trash.join("Old")).expect("a folder");
        }
        let vault = quire_app::vault::Vault::open_local(dir.path()).expect("a vault");
        Self::sample(vault.look_in_trash().map_err(|e| e.to_string()))
    }

    fn what_is_there(&self, ui: &mut Ui, pal: &Palette) {
        match &self.found {
            None => {
                hint(ui, "Looking in the trash…", pal);
            }
            Some(Err(why)) => {
                ui.add(Label::new(RichText::new(format!("Couldn't look in the trash: {why}")).color(pal.danger)).wrap());
            }
            Some(Ok(trash)) if trash.is_empty() => {
                hint(ui, "The trash of this vault is empty.", pal);
            }
            Some(Ok(trash)) => {
                let question = if trash.files() == 0 {
                    "Delete the empty folders in the trash?".to_string()
                } else {
                    format!("Delete {} ({}) for good?", files(trash.files()), human_size(trash.bytes()))
                };
                ui.add(Label::new(RichText::new(question).color(pal.text)).wrap());
                ui.add_space(space::SNUG);
                hint(ui, "You can't get them back. This is everything in the vault's .trash folder. Version history stays.", pal);
            }
        }
    }

    fn to_delete(&self) -> Option<&TrashContents> {
        self.found.as_ref()?.as_ref().ok().filter(|trash| !trash.is_empty())
    }
}

impl OverlayView for EmptyTrashDialog {
    fn show(&mut self, ctx: &egui::Context, ws: &mut Workspace, pal: &Palette) -> OverlayResult {
        if let Some(found) = self.looking.poll() {
            self.found = Some(found);
        }
        let mut close = false;
        if self.looking.busy() {
            ctx.request_repaint_after(LOOK_FOR_RESULT_EVERY);
        }
        dialog(ctx, "quire-empty-trash", pal).show(ctx, |ui| {
            ui.set_width(WIDTH.min(ctx.content_rect().width() - space::PAGE * 2.0));
            ui.heading("Empty trash");
            ui.add_space(space::BASE);
            self.what_is_there(ui, pal);
            ui.add_space(space::BASE);
            ui.horizontal_wrapped(|ui| {
                let Some(trash) = self.to_delete().cloned() else {
                    close |= ui.button("Close").clicked();
                    return;
                };
                close |= ui.button("Keep them").clicked();
                if ui.add(danger_button("Empty trash", pal)).clicked() {
                    ws.empty_trash_in_background(trash);
                    close = true;
                }
            });
        });
        OverlayResult { close, ..OverlayResult::default() }
    }
}
