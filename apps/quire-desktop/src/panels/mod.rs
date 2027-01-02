// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod files_tab;
mod find_bar;
mod insights;
mod merge_banner;
mod note_menu;
mod preview;
mod sidebar;
mod status_bar;
mod tab_bar;
mod welcome;

use quire_app::Command;
use quire_app::vault::NotePath;

use crate::design::parts::section_title;
use crate::theme::Palette;

pub(crate) use find_bar::find_bar;
pub(crate) use insights::{InsightsRows, insights, surface_insights};
pub(crate) use merge_banner::merge_banner;
pub(crate) use preview::{callout_alerts, preview};
pub(crate) use sidebar::{SidebarState, SidebarTab, sidebar};
pub(crate) use status_bar::status_bar;
pub(crate) use tab_bar::tab_bar;
pub(crate) use welcome::{WelcomeAction, welcome};

#[derive(Default)]
pub(crate) struct PanelOut {
    pub run: Option<Command>,
    pub jumped: bool,
    pub reveal_only: bool,
    pub skip_update: bool,
    pub open_side: Option<NotePath>,
    pub copy_html: Option<NotePath>,
}

fn section(ui: &mut egui::Ui, pal: &Palette, title: &str) {
    section_title(ui, title, pal);
}
