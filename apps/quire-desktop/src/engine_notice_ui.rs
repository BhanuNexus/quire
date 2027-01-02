// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{RichText, Ui};
use quire_app::Workspace;
use quire_app::ai::{ENGINE_ID, ModelState};

use crate::design::parts::close_button;
use crate::panels::PanelOut;
use crate::registry::FeatureUi;
use crate::theme::Palette;

enum Offer {
    Download(&'static str),
    Cancel,
    Nothing,
}

pub(crate) fn notice(ui: &mut Ui, ws: &mut Workspace, _features: &mut FeatureUi, pal: &Palette) -> PanelOut {
    let Some(need) = ws.engine_need() else { return PanelOut::default() };
    let (words, offer) = match ws.model_state(ENGINE_ID) {
        ModelState::Failed(why) => (format!("The on-device AI engine wasn't downloaded. {why}"), Offer::Download("Try again")),
        ModelState::Queued => ("The on-device AI engine is waiting to download.".into(), Offer::Cancel),
        ModelState::Downloading { done, total, .. } => {
            let percent = (done * 100).checked_div(total).unwrap_or(0);
            (format!("Downloading the on-device AI engine: {percent}%"), Offer::Cancel)
        }
        ModelState::Verifying => ("Checking the on-device AI engine…".into(), Offer::Nothing),
        _ => (need.words(), Offer::Download("Download")),
    };
    ui.add(egui::Label::new(RichText::new(words).color(pal.text)).wrap());
    ui.horizontal(|ui| {
        match offer {
            Offer::Download(label) => {
                if ui.button(label).clicked() {
                    ws.ai_download(ENGINE_ID);
                }
            }
            Offer::Cancel => {
                if ui.button("Cancel").clicked() {
                    ws.ai_cancel(ENGINE_ID);
                }
            }
            Offer::Nothing => {}
        }
        if close_button(ui, "Hide until Quire next starts", pal).clicked() {
            ws.dismiss_engine_notice();
        }
    });
    PanelOut::default()
}
