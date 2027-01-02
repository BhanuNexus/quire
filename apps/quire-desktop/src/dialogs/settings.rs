// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{RichText, Ui};
use quire_app::{Command, Theme, Workspace};

use super::about::about;
#[cfg(test)]
use super::sync_devices::DevicesPanel;
use super::sync_settings::{SyncForm, sync_settings};
#[cfg(test)]
use super::sync_settings::{SyncMode, SyncVia};
use super::{modal, modal_body_height, modal_width};
use crate::design::access::Access;
use crate::design::icon::Icon;
use crate::design::tokens::{font, height, space};
use crate::theme::Palette;

#[derive(Default)]
pub(crate) struct SettingsState {
    tab: SettingsTab,
    sync: SyncForm,
    problem_details: std::cell::OnceCell<String>,
    #[cfg(test)]
    force_tab: bool,
    features: crate::registry::FeatureUi,
}

impl SettingsState {
    pub(crate) fn sync_tab(_ws: &Workspace) -> Self {
        Self { tab: SettingsTab::Sync, ..Default::default() }
    }

    pub(crate) fn feature_tab(id: &'static str) -> Self {
        Self { tab: SettingsTab::Feature(id), ..Default::default() }
    }

    #[cfg(test)]
    pub(crate) fn every_tab() -> Vec<(&'static str, Self)> {
        let builtin =
            [("settings: editor", SettingsTab::Editor), ("settings: sync", SettingsTab::Sync), ("settings: about", SettingsTab::About)];
        let mut all: Vec<(&'static str, Self)> = builtin
            .into_iter()
            .chain(crate::registry::SETTINGS_TABS.iter().map(|t| ("settings: feature tab", SettingsTab::Feature(t.id))))
            .map(|(name, tab)| (name, Self { tab, force_tab: true, ..Default::default() }))
            .collect();
        for (name, via) in [("settings: sync s3", SyncVia::S3), ("settings: sync webdav", SyncVia::WebDav)] {
            let mut sync = SyncForm { via, ..Default::default() };
            sync.test_result = Some(Err("The storage refused the access key: SignatureDoesNotMatch (The request signature we calculated does not match the signature you provided.)".into()));
            sync.mode = SyncMode::Join;
            all.push((name, Self { tab: SettingsTab::Sync, force_tab: true, sync, ..Default::default() }));
        }
        for step in 0..2 {
            let sync = SyncForm { devices: DevicesPanel::sample(step), ..Default::default() };
            all.push(("settings: sync devices", Self { tab: SettingsTab::Sync, force_tab: true, sync, ..Default::default() }));
        }
        let notes = (0..300)
            .map(|i| quire_app::vault_sync::HeldNote {
                file: format!("{i:032x}"),
                path: format!("A long folder name/Sub folder/Note number {i}.md"),
            })
            .collect();
        let held = quire_app::vault_sync::HeldDeletes { at: 0, notes, settings: false, allowed_until: None };
        let sync = SyncForm {
            held_sample: Some(held),
            show_held: true,
            held_error: Some("The deletes held back changed since they were shown: now 300 instead of 12. Nothing was sent; look at the new list and choose again.".into()),
            ..Default::default()
        };
        all.push(("settings: sync held deletes", Self { tab: SettingsTab::Sync, force_tab: true, sync, ..Default::default() }));
        all
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
enum SettingsTab {
    #[default]
    Editor,
    Sync,
    About,
    Feature(&'static str),
}

pub(crate) fn settings(ctx: &egui::Context, st: &mut SettingsState, ws: &mut Workspace, pal: &Palette) -> (bool, Option<Command>) {
    let mut close = false;
    let mut run = None;
    let before = ws.settings.clone();
    modal(ctx, "quire-settings", pal).show(ctx, |ui| {
        let w = modal_width(ctx, 720.0);
        let body_h = modal_body_height(ctx, 500.0, 150.0);
        ui.set_width(w);
        ui.set_max_width(w);
        let feature_tabs = crate::registry::offered(crate::registry::SETTINGS_TABS, ws);
        #[cfg(test)]
        let forced = st.force_tab;
        #[cfg(not(test))]
        let forced = false;
        if let SettingsTab::Feature(id) = st.tab
            && !forced
            && !feature_tabs.iter().any(|t| t.id == id)
        {
            st.tab = SettingsTab::Editor;
        }
        ui.heading("Settings");
        ui.separator();
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), body_h), egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.set_height(body_h);
            egui::ScrollArea::vertical().id_salt("quire-settings-tabs").max_height(body_h).auto_shrink([true, false]).show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(148.0);
                    let mut tab = |ui: &mut Ui, value: SettingsTab, icon: Icon, label: String| {
                        let r = crate::design::parts::row(ui, &label, st.tab == value, height::ROW, pal, |painter, rect| {
                            let ink = if st.tab == value { pal.strong } else { pal.text };
                            icon.paint(painter, rect.left_center() + egui::vec2(space::LOOSE, 0.0), font::LEAD, ink);
                            painter.text(
                                rect.left_center() + egui::vec2(space::PAGE, 0.0),
                                egui::Align2::LEFT_CENTER,
                                &label,
                                egui::FontId::proportional(font::BODY),
                                ink,
                            );
                        });
                        if r.clicked() {
                            st.tab = value;
                        }
                    };
                    tab(ui, SettingsTab::Editor, Icon::Note, "Editor".into());
                    tab(ui, SettingsTab::Sync, Icon::Sync, "Sync".into());
                    for t in &feature_tabs {
                        tab(ui, SettingsTab::Feature(t.id), t.icon, (t.label)(ws));
                    }
                    tab(ui, SettingsTab::About, Icon::Help, "About".into());
                });
            });
            ui.separator();
            ui.vertical(|ui| {
                egui::ScrollArea::vertical().id_salt(("quire-settings-body", st.tab)).max_height(body_h).auto_shrink([false, false]).show(
                    ui,
                    |ui| {
                        ui.set_max_width(ui.available_width());
                        match st.tab {
                            SettingsTab::Editor => editor_settings(ui, ws),
                            SettingsTab::Sync => sync_settings(ui, &mut st.sync, ws, pal),
                            SettingsTab::About => about(ui, &st.problem_details, ws, pal),
                            SettingsTab::Feature(id) => {
                                if let Some(t) = crate::registry::SETTINGS_TABS.iter().find(|t| t.id == id) {
                                    let out = (t.show)(ui, ws, &mut st.features, pal);
                                    if let Some(c) = out.run {
                                        run = Some(c);
                                    }
                                }
                            }
                        }
                    },
                );
            });
        });
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Done").clicked() {
                close = true;
            }
            ui.label(RichText::new("Changes apply immediately and are saved.").size(font::SMALL).color(pal.muted));
        });
    });
    let s = &ws.settings;
    let ai_changed = (&s.ai_provider, &s.ai_base_url, &s.ai_model, &s.embeddings, &s.embed_model, &s.embed_base_url)
        != (&before.ai_provider, &before.ai_base_url, &before.ai_model, &before.embeddings, &before.embed_model, &before.embed_base_url);
    if ai_changed {
        ws.apply_ai_settings();
    }
    if ws.settings != before {
        ws.save_settings();
    }
    (close, run)
}

fn editor_settings(ui: &mut Ui, ws: &mut Workspace) {
    let eval_keys = crate::commands_ui::keys_of(ws, Command::EvaluateLine);
    let s = &mut ws.settings;
    egui::Grid::new("settings-editor").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
        ui.label("Theme");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut s.theme, Theme::System, "System");
            ui.selectable_value(&mut s.theme, Theme::Light, "Light");
            ui.selectable_value(&mut s.theme, Theme::Dark, "Dark");
        });
        ui.end_row();
        ui.label("Font size");
        ui.add(egui::Slider::new(&mut s.font_size, 11.0..=28.0).step_by(1.0)).named("Text size");
        ui.end_row();
        ui.label("Line width");
        ui.add(egui::Slider::new(&mut s.line_width, 50..=160).suffix(" chars")).named("Line width");
        ui.end_row();
        ui.label("Editor");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut s.editor, "fast".to_string(), "Fast").on_hover_text("Virtualized; multi-cursor; handles huge files");
            ui.selectable_value(&mut s.editor, "classic".to_string(), "Classic");
        });
        ui.end_row();
        ui.label("Indent");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut s.indent_unit, "  ".to_string(), "2 spaces");
            ui.selectable_value(&mut s.indent_unit, "    ".to_string(), "4 spaces");
            ui.selectable_value(&mut s.indent_unit, "\t".to_string(), "Tab");
        });
        ui.end_row();
        ui.label("Autosave after");
        let mut secs = s.autosave_ms as f32 / 1000.0;
        if ui.add(egui::Slider::new(&mut secs, 0.3..=10.0).suffix(" s")).named("Seconds before saving").changed() {
            s.autosave_ms = (secs * 1000.0) as u64;
        }
        ui.end_row();
        ui.label("Show");
        ui.vertical(|ui| {
            ui.checkbox(&mut s.inline_images, "Images inline in the editor");
            ui.checkbox(&mut s.live_preview, "Hide Markdown syntax except on the line you're editing");
            ui.checkbox(&mut s.dates_as_links, "Insert dates as [[links]]");
            ui.checkbox(&mut s.inline_calculator, format!("Inline calculator ({eval_keys})"));
        });
        ui.end_row();
        ui.label("Spelling");
        ui.horizontal(|ui| {
            ui.checkbox(&mut s.spell_check, "Underline misspelled words");
            ui.add_enabled_ui(s.spell_check, |ui| {
                egui::ComboBox::from_id_salt("spell-lang")
                    .selected_text(s.spell_language.replace('_', "-"))
                    .show_ui(ui, |ui| {
                        for lang in crate::spell_ui::languages() {
                            let label = lang.replace('_', "-");
                            ui.selectable_value(&mut s.spell_language, lang, label);
                        }
                    })
                    .response
                    .named("Language for spelling");
            });
        });
        ui.end_row();
        ui.label("Quick capture");
        ui.vertical(|ui| {
            ui.checkbox(&mut s.capture_shortcut, format!("{} adds a thought to today's note from any app", crate::capture_key::label()));
            if s.capture_shortcut
                && let Some(why) = crate::capture_key::unavailable()
            {
                ui.label(
                    RichText::new(format!("The shortcut isn't available here ({why}). Quick capture is still in the command palette."))
                        .size(font::SMALL)
                        .color(ui.visuals().weak_text_color()),
                );
            }
        });
        ui.end_row();
    });
}
