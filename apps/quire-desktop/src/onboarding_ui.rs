// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{RichText, Stroke};
use quire_app::Workspace;
use quire_app::ai::catalog;

use crate::design::access::Access;
use crate::design::tokens::{font, space, stroke};
use crate::overlays::{Overlay, OverlayResult, OverlayView};
use crate::theme::Palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Off,
    Provider,
    Device,
}

pub(crate) struct OnboardingOverlay {
    choice: Option<Choice>,
    decided: bool,
}

impl OnboardingOverlay {
    pub(crate) fn make(_ws: &mut Workspace) -> Box<dyn OverlayView> {
        Box::new(Self { choice: None, decided: false })
    }

    #[cfg(test)]
    pub(crate) fn sample() -> Self {
        Self { choice: Some(Choice::Device), decided: false }
    }
}

fn approx_size(id: &str) -> u64 {
    match id {
        "engine" => 18_000_000,
        "bge-small-en-v1.5" => 130_000_000,
        "multilingual-e5-small" => 470_000_000,
        "qwen3-0.6b-q8" => 640_000_000,
        "qwen3-1.7b-q4km" => 1_100_000_000,
        "qwen3-4b-q4km" => 2_500_000_000,
        "ocrs" => 13_000_000,
        _ => 0,
    }
}

pub(crate) fn size_of(id: &str) -> (u64, bool) {
    match catalog().get(id) {
        Some(e) if e.is_pinned() => (e.size(), true),
        _ => (approx_size(id), false),
    }
}

pub(crate) fn ram_text(id: &str) -> String {
    catalog().get(id).filter(|e| e.min_ram_gb > 0).map_or_else(String::new, |e| format!("for {} GB of memory or more", e.min_ram_gb))
}

pub(crate) fn size_text(id: &str) -> String {
    let (n, exact) = size_of(id);
    let s = quire_app::ai::human_size(n);
    if exact { s } else { format!("about {s}") }
}

fn card(ui: &mut egui::Ui, pal: &Palette, selected: bool, w: f32, h: f32, title: &str, body: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
    let fill = if selected {
        pal.active_bg
    } else if resp.hovered() {
        pal.hover
    } else {
        pal.bg
    };
    let stroke = if selected { Stroke::new(stroke::STRONG, pal.accent) } else { Stroke::new(stroke::HAIRLINE, pal.border) };
    ui.painter().rect(rect, 10.0, fill, stroke, egui::StrokeKind::Inside);
    let inner = rect.shrink2(egui::vec2(16.0, 14.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
    child.label(RichText::new(title).size(font::LEAD).strong().color(pal.strong));
    child.add_space(space::SNUG);
    child.add(egui::Label::new(RichText::new(body).size(font::BODY).color(pal.text)).wrap());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.choice(ui, &format!("{title}. {body}"), selected, pal).clicked()
}

const OFF_BODY: &str = "Everything stays as it is: search, links and suggestions work on this computer without AI models.";
const PROVIDER_BODY: &str =
    "Claude, OpenAI, or a server you run (Ollama, LM Studio). Your notes are sent to it only when you use an AI feature.";
const DEVICE_BODY: &str = "Download small models once; after that they work offline. Nothing leaves this computer.";

impl OverlayView for OnboardingOverlay {
    fn show(&mut self, ctx: &egui::Context, ws: &mut Workspace, pal: &Palette) -> OverlayResult {
        let mut res = OverlayResult::default();
        crate::design::parts::dialog(ctx, "quire-onboarding-ai", pal).show(ctx, |ui| {
            let w = 700.0_f32.min(ctx.content_rect().width() - 48.0);
            ui.set_width(w);
            ui.set_max_width(w);
            self.ask(ui, ws, pal, w, &mut res);
        });
        res
    }

    fn closed(&mut self, ws: &mut Workspace) {
        if !self.decided && !ws.settings.onboarding.ai_done {
            ws.settings.onboarding.ai_done = true;
            ws.save_settings();
        }
    }
}

impl OnboardingOverlay {
    fn ask(&mut self, ui: &mut egui::Ui, ws: &mut Workspace, pal: &Palette, w: f32, res: &mut OverlayResult) {
        ui.label(RichText::new("Would you like AI in Quire?").size(font::HEADING).strong().color(pal.strong));
        ui.add_space(space::HAIR);
        ui.label(RichText::new("Pick one. You can change it any time in Settings → AI.").color(pal.muted));
        ui.add_space(space::LOOSE);
        let narrow = w < 560.0;
        let cards = vec![
            (Choice::Off, "No AI", OFF_BODY),
            (Choice::Provider, "Use a provider", PROVIDER_BODY),
            (Choice::Device, "On this computer", DEVICE_BODY),
        ];
        if narrow {
            for (c, t, b) in cards {
                if card(ui, pal, self.choice == Some(c), w, 92.0, t, b) {
                    self.choice = Some(c);
                }
                ui.add_space(space::BASE);
            }
        } else {
            let n = cards.len() as f32;
            let cw = (w - (n - 1.0) * 10.0) / n;
            let h = 150.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::ROOMY;
                for (c, t, b) in cards {
                    if card(ui, pal, self.choice == Some(c), cw, h, t, b) {
                        self.choice = Some(c);
                    }
                }
            });
            ui.add_space(space::LOOSE);
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Skip").color(pal.muted)).on_hover_text("Decide later in Settings → AI").clicked() {
                res.close = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = match self.choice {
                    Some(Choice::Provider) => "Set up a provider",
                    Some(Choice::Device) => "Next",
                    _ => "Done",
                };
                let go = ui.add_enabled(self.choice.is_some(), egui::Button::new(RichText::new(label).strong()));
                if go.clicked() {
                    match self.choice {
                        Some(Choice::Off) => {
                            ws.onboarding_no_ai();
                            self.decided = true;
                            res.close = true;
                        }
                        Some(Choice::Provider) => {
                            ws.onboarding_provider();
                            self.decided = true;
                            if ws.settings.ai_provider == "local" {
                                ws.settings.ai_provider = "anthropic".into();
                                ws.apply_ai_settings();
                            }
                            res.then = Some(Overlay::Settings(Box::new(crate::dialogs::SettingsState::feature_tab("ai"))));
                        }
                        Some(Choice::Device) => {
                            res.then = Some(Overlay::Feature(Box::new(crate::pack_ui::PackOverlay::from_onboarding(ws))));
                        }
                        None => {}
                    }
                }
            });
        });
    }
}
