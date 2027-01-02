// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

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
mod engine_notice_ui;
mod false_claims_ui;
mod git_ui;
mod graph_view;
mod highlight;
mod home_ui;
mod import_ui;
mod inbox_ui;
#[cfg(test)]
mod layout_check;
mod link_preview_ui;
mod links_out;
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
mod picture_textures;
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
mod trash_ui;
mod trust_ui;
mod typeset_ui;
mod view;
mod view_ui;
#[cfg(test)]
mod visual;
mod voice_ui;

use std::process::ExitCode;
use std::sync::Arc;

const DESKTOP_FILE_ID: &str = "io.github.bhanunexus.Quire";

fn window_icon() -> Option<Arc<egui::IconData>> {
    let img = image::load_from_memory(include_bytes!("../../../packaging/icons/quire-256.png")).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(Arc::new(egui::IconData { rgba: img.into_raw(), width, height }))
}

#[cfg(not(windows))]
fn was_started_as_the_command_line(program: Option<std::ffi::OsString>) -> bool {
    program.is_some_and(|p| std::path::Path::new(&p).file_name().is_some_and(|name| name == "quire-cli"))
}

fn main() -> ExitCode {
    #[cfg(not(windows))]
    if was_started_as_the_command_line(std::env::args_os().next()) {
        return quire_cli::main();
    }
    match open_the_app() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            #[expect(clippy::print_stderr, reason = "there is no window to say it in")]
            {
                eprintln!("Quire couldn't open its window: {e}");
            }
            ExitCode::FAILURE
        }
    }
}

fn open_the_app() -> eframe::Result {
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
    quire_app::crash_log::keep_crashes();
    let start_with = app_links_ui::StartWith::from_argument(std::env::args_os().nth(1));
    if start_with.was_taken_by_running_quire() {
        return Ok(());
    }
    let _ = std::thread::Builder::new().name("quire-fonts".into()).spawn(theme::unpack_fonts);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Quire")
        .with_app_id(DESKTOP_FILE_ID)
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size([520.0, 360.0]);
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, clipboard_shortcuts: false, ..Default::default() };
    eframe::run_native("Quire", options, Box::new(move |cc| Ok(Box::new(app::QuireApp::new(cc, start_with)))))
}

#[cfg(test)]
mod tests {
    #[cfg(not(windows))]
    #[test]
    fn only_the_name_quire_cli_starts_the_command_line() {
        for (program, want) in [
            ("quire-cli", true),
            ("/usr/bin/quire-cli", true),
            ("quire", false),
            ("/home/quire-cli/quire", false),
            ("quire-cli-old", false),
        ] {
            assert_eq!(super::was_started_as_the_command_line(Some(program.into())), want, "{program}");
        }
        assert!(!super::was_started_as_the_command_line(None));
    }
}
