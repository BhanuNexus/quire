// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod about;
mod folder_picker;
mod history;
mod project;
mod publish;
mod settings;
mod sync_conflicts;
mod sync_devices;
mod sync_settings;
mod sync_storage;
mod tour;

use crate::theme::Palette;

pub(crate) use folder_picker::{FolderMode, FolderState, folder_picker};
pub(crate) use history::{HistoryState, history};
pub(crate) use project::{ProjectState, new_project};
pub(crate) use publish::{PublishState, publish};
pub(crate) use settings::{SettingsState, settings};
pub(crate) use sync_conflicts::sync_conflicts;
#[cfg(test)]
pub(crate) use tour::TOUR_STEPS;
pub(crate) use tour::tour;

fn modal_width(ctx: &egui::Context, want: f32) -> f32 {
    want.min(ctx.content_rect().width() - 48.0)
}

fn modal_body_height(ctx: &egui::Context, want: f32, chrome: f32) -> f32 {
    want.min(ctx.content_rect().height() - chrome).max(120.0)
}

fn modal(ctx: &egui::Context, name: &str, pal: &Palette) -> egui::Modal {
    crate::design::parts::dialog(ctx, name, pal)
}
