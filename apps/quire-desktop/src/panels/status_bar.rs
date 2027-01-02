// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::text::{LayoutJob, TextFormat};
use egui::{FontId, RichText};
use quire_app::{Command, Workspace};

use super::PanelOut;
use crate::design::access::text_button;
use crate::design::tokens::font;
use crate::theme::Palette;

fn word_count(ui: &mut egui::Ui, pal: &Palette, st: &quire_app::markdown::Stats, goal: Option<usize>) {
    use quire_app::word_goal;
    let wc = word_goal::word_count(st.words, goal);
    let font = FontId::proportional(font::SMALL);
    let fmt = |color: egui::Color32| TextFormat { font_id: font.clone(), color, ..Default::default() };
    let mut job = LayoutJob::default();
    job.append(&wc.text, 0.0, fmt(pal.muted));
    if wc.reached {
        let check = ui.fonts_mut(|f| f.has_glyph(&font, '✓'));
        job.append(" · ", 0.0, fmt(pal.muted));
        job.append(if check { word_goal::REACHED } else { word_goal::REACHED_TEXT }, 0.0, fmt(pal.added));
    }
    let rest = format!(" · {} chars · {} min read", word_goal::count(st.chars), st.reading_minutes.max(1));
    job.append(&rest, 0.0, fmt(pal.muted));
    let r = ui.label(job);
    if let Some(g) = goal {
        r.on_hover_text(format!("Goal: {} words (the note's goal property)", word_goal::count(g)));
    }
}

pub(crate) fn status_bar(ui: &mut egui::Ui, ws: &Workspace, pal: &Palette, surface: bool) -> PanelOut {
    let mut out = PanelOut::default();
    ui.horizontal(|ui| {
        let small = |s: String| RichText::new(s).size(font::SMALL).color(pal.muted);
        if let Some(doc) = ws.active_doc().filter(|_| !surface) {
            let (l, c) = doc.caret_line_col();
            if doc.large {
                let b = doc.buffer();
                ui.label(small(format!("{} lines · {} chars", b.len_lines(), b.len_chars())));
            } else {
                let ex = doc.extracted();
                let st = ex.stats;
                word_count(ui, pal, &st, ex.front_matter.as_ref().and_then(quire_app::markdown::FrontMatter::word_goal));
            }
            ui.separator();
            ui.label(small(format!("Ln {l}, Col {c}")));
            if doc.large {
                ui.separator();
                let classic = ws.settings.editor == "classic";
                let (label, tip) = if classic {
                    ("plain mode", "The classic editor turns off styling for files this large")
                } else {
                    ("large file", "Outline, word count and preview are off for files this large; editing and styling stay fast")
                };
                ui.label(RichText::new(label).size(font::SMALL).color(pal.warn)).on_hover_text(tip);
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            for item in ws.status_items() {
                let color = if item.warn { pal.warn } else { pal.muted };
                let r = text_button(ui, egui::Label::new(RichText::new(&item.text).size(font::SMALL).color(color)), pal)
                    .on_hover_text(&item.tooltip);
                if let Some(c) = item.command
                    && r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                {
                    out.run = Some(c);
                }
                ui.separator();
            }
            {
                use quire_app::vault_sync::SyncStatus;
                let st = &ws.sync.status;
                if *st != SyncStatus::Off {
                    let (color, hover) = match st {
                        SyncStatus::Synced(at) => (pal.muted, format!("Up to date (checked {}s ago)", at.elapsed().as_secs())),
                        SyncStatus::Syncing => (pal.accent, "Syncing".to_string()),
                        SyncStatus::Offline(e) => (pal.warn, format!("Can't sync right now; will keep trying.\n{e}")),
                        SyncStatus::Waiting(e) => (pal.warn, e.clone()),
                        SyncStatus::Error(e) => (pal.danger, e.clone()),
                        SyncStatus::Elsewhere(e) => (pal.muted, e.clone()),
                        SyncStatus::Off => (pal.muted, String::new()),
                    };
                    if text_button(ui, egui::Label::new(RichText::new(st.label()).size(font::SMALL).color(color)), pal)
                        .on_hover_text(hover)
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        out.run = Some(Command::SyncSettings);
                    }
                    ui.separator();
                }
            }
            if let Some(r) = &ws.updates.available {
                let link = text_button(
                    ui,
                    egui::Label::new(RichText::new(format!("↑ Quire {} available", r.version)).size(font::SMALL).color(pal.accent)),
                    pal,
                )
                .on_hover_text("Open the release page. Right-click to skip this version.")
                .on_hover_cursor(egui::CursorIcon::PointingHand);
                if link.clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(r.url.clone()));
                }
                link.context_menu(|ui| {
                    if ui.button("Skip this version").clicked() {
                        out.skip_update = true;
                        ui.close();
                    }
                });
                ui.separator();
            }
            let conflicts = ws.conflict_copy_count();
            if conflicts > 0 {
                let label = format!("⚠ {conflicts} sync conflict{}", if conflicts == 1 { "" } else { "s" });
                if text_button(ui, egui::Label::new(RichText::new(label).size(font::SMALL).color(pal.warn)), pal)
                    .on_hover_text("A sync tool saved a conflicting copy of a note. Click to merge it back.")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    out.run = Some(Command::ResolveSyncConflicts);
                }
                ui.separator();
            }
            let s = ws.index().status();
            let n = ws.index().note_count();
            ui.label(small(if s.busy && s.total > 0 { format!("Indexing {}/{}", s.indexed, s.total) } else { format!("{n} notes") }));
            ui.separator();
            let sem = if ws.index().semantic_busy() {
                "Learning meanings…".to_string()
            } else {
                match ws.index().semantic() {
                    Some(si) => format!("≈ {} passages", si.len()),
                    None => "≈ —".into(),
                }
            };
            ui.label(small(sem)).on_hover_text("On-device semantic index used by search, related notes and Ask");
            ui.separator();
            if let Some(doc) = ws.active_doc() {
                let state = if doc.conflict {
                    RichText::new("Changed on disk").color(pal.warn)
                } else if doc.path.is_none() {
                    small("Scratchpad".into())
                } else if doc.last_save_failed() {
                    RichText::new("Not saved").color(pal.danger)
                } else if doc.is_dirty() {
                    small("Editing…".into())
                } else {
                    small("Saved".into())
                };
                ui.label(state.size(font::SMALL));
            }
        });
    });
    out
}
