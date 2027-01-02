// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Quire desktop: an egui adapter over `quire-app`.
//!
//! Usage: `quire [VAULT_DIR | NOTE.md | quire://LINK]`. Without an argument the last vault is reopened.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

mod activity_ui;
mod agenda_ui;
mod agent_panel_ui;
mod agents_settings;
mod ai_settings_ui;
mod app;
mod app_links_ui;
mod ask_ui;
mod audio_ui;
mod base_surface;
#[cfg(feature = "bench")]
mod bench;
mod board_ui;
mod bookmarks_ui;
mod calendar_ui;
mod canvas_ui;
mod capture_key;
mod cite_ui;
mod clipper_ui;
mod commands_ui;
mod connections_ui;
mod decor;
mod design;
mod diagram_ui;
mod dialogs;
mod drawing_edit;
mod drawing_ui;
mod editor;
mod embed_edit;
mod git_ui;
mod graph_view;
mod highlight;
mod home_ui;
mod import_ui;
mod inbox_ui;
#[cfg(test)]
mod layout_check;
mod links_out;
// 0.12: typed links, trail, hierarchy.
mod link_preview_ui;
mod links_ui;
mod lint_ui;
mod lock_ui;
mod locked_media;
mod map_ui;
mod mcp_ui;
mod meta_refactor_ui;
mod onboarding_ui;
mod overlays;
mod pack_ui;
mod panels;
mod pdf_ui;
mod read_log_ui;
mod registry;
mod remind_ui;
mod sentence_origin_ui;
mod spell_ui;
mod srs_ui;
mod surfaces;
mod task_ui;
mod template_prompt_ui;
mod theme;
mod theme_ui;
mod timeline_ui;
mod toolbar_ui;
mod trust_ui;
mod typeset_ui;
mod view;
mod view_ui;
#[cfg(test)]
mod visual;
mod voice_ui;

use std::sync::Arc;

/// Window/taskbar icon (macOS uses the bundle's .icns instead).
fn app_icon() -> Option<Arc<egui::IconData>> {
    let img = image::load_from_memory(include_bytes!("../../../packaging/icons/quire-256.png")).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(Arc::new(egui::IconData { rgba: img.into_raw(), width, height }))
}

fn main() -> eframe::Result {
    #[cfg(feature = "bench")]
    {
        bench::mark_start();
        if bench::headless() {
            return Ok(());
        }
    }
    #[expect(clippy::print_stdout, reason = "`quire --version` answers on stdout")]
    if std::env::args().nth(1).is_some_and(|a| a == "--version" || a == "-V") {
        println!("Quire {}{}", env!("CARGO_PKG_VERSION"), if cfg!(feature = "typeset") { "" } else { " (Lite)" });
        return Ok(());
    }
    let start_with = app_links_ui::StartWith::from_argument(std::env::args_os().nth(1));
    if start_with.was_taken_by_running_quire() {
        return Ok(());
    }
    // Quire Lite's bundled fonts are gzipped: unpack them while the window opens.
    let _ = std::thread::Builder::new().name("quire-fonts".into()).spawn(theme::unpack_fonts);
    // The Linux window's application id (Wayland app id, X11 class): the desktop matches it to
    // the installed `io.github.bhanunexus.Quire.desktop` for the icon, the name and grouping
    // (the .deb, AppImage and Flatpak all name their files so). Ignored elsewhere.
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Quire")
        .with_app_id("io.github.bhanunexus.Quire")
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size([520.0, 360.0]);
    if let Some(icon) = app_icon() {
        viewport = viewport.with_icon(icon);
    }
    // Copy, cut and paste keys arrive as keys and the app turns them into
    // clipboard events itself (`app::clipboard_keys`): egui-winit would make
    // Ctrl+V a paste and drop the key, so Vim's Ctrl+V (Visual block) never
    // arrived, and with an empty clipboard nothing arrived at all.
    let options = eframe::NativeOptions { viewport, clipboard_shortcuts: false, ..Default::default() };
    eframe::run_native("Quire", options, Box::new(move |cc| Ok(Box::new(app::QuireApp::new(cc, start_with)))))
}
