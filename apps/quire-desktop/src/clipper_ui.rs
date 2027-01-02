// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! "Save pages from your browser" in Settings, Connections.

use egui::RichText;
use quire_app::clipper;

use crate::theme::Palette;

/// An update can move Quire: browsers that are connected must find it again.
pub(crate) fn refresh_in_background() {
    let refresh = || drop(clipper::refresh());
    drop(std::thread::Builder::new().name("quire-clipper".into()).spawn(refresh));
}

/// What the section shows: read from disk when opened and after a change.
#[derive(Default)]
pub(crate) struct ClipperUi {
    connected: Option<Vec<&'static str>>,
    problem: Option<String>,
}

impl ClipperUi {
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let connected = self.connected.get_or_insert_with(clipper::connected).clone();
        ui.label("The Quire browser extension saves the page you are reading, or what you selected, as a note in raw/. It works while Quire is closed.");
        if connected.is_empty() {
            if ui.button("Connect browsers").clicked() {
                let result = clipper::connect().map(drop);
                self.changed(result);
            }
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("Connected: {}", connected.join(", "))).color(pal.accent));
                if ui.button("Disconnect").clicked() {
                    let result = clipper::disconnect();
                    self.changed(result);
                }
            });
            ui.label(RichText::new("Restart a browser that was open, then add the extension to it.").color(pal.muted));
        }
        if let Some(problem) = &self.problem {
            ui.label(RichText::new(problem).color(pal.danger));
        }
    }

    fn changed(&mut self, result: Result<(), String>) {
        self.problem = result.err();
        self.connected = None;
    }
}
