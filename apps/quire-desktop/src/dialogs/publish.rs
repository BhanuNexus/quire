// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::RichText;
use quire_app::Workspace;

use super::{modal, modal_width};
use crate::design::access::Access;
use crate::design::tokens::{font, space};
use crate::theme::Palette;

pub(crate) struct PublishState {
    title: String,
    out: String,
    all: bool,
    result: Option<Result<(quire_app::publish::PublishReport, std::path::PathBuf), String>>,
}

impl PublishState {
    pub(crate) fn new(ws: &Workspace) -> Self {
        let out = ws.vault_root().and_then(|r| r.parent().map(|p| p.join(format!("{} site", ws.vault_name()))));
        Self { title: ws.vault_name(), out: out.map_or_default(|p| p.display().to_string()), all: false, result: None }
    }
}

pub(crate) fn publish(ctx: &egui::Context, st: &mut PublishState, ws: &mut Workspace, pal: &Palette) -> bool {
    use quire_app::publish::Selection;
    let mut close = false;
    modal(ctx, "quire-publish", pal).show(ctx, |ui| {
        ui.set_width(modal_width(ctx, 500.0));
        ui.heading("Publish as a website");
        ui.label(
            RichText::new(
                "Turns notes into a folder of web pages with links, backlinks, tags and search. Put it on GitHub Pages, \
                 Netlify, Cloudflare Pages or any web server. Links to notes you don't publish become plain text.",
            )
            .size(font::SMALL)
            .color(pal.muted),
        );
        ui.add_space(space::SNUG);
        egui::Grid::new("pub-grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Site title");
            ui.add(egui::TextEdit::singleline(&mut st.title).desired_width(300.0)).named("Site title");
            ui.end_row();
            ui.label("Notes");
            ui.vertical(|ui| {
                ui.radio_value(&mut st.all, false, "Only notes with publish: true");
                ui.radio_value(&mut st.all, true, "All notes (except publish: false and templates)");
            });
            ui.end_row();
            ui.label("Into folder");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut st.out).desired_width(230.0)).named("Into folder");
                if ui.button("Choose…").clicked()
                    && let Some(p) = rfd::FileDialog::new().pick_folder()
                {
                    st.out = p.display().to_string();
                }
            });
            ui.end_row();
        });
        match &st.result {
            Some(Ok((r, index))) => {
                let more = if r.private_links > 0 {
                    format!(", {} links to unpublished notes left as text", r.private_links)
                } else {
                    String::new()
                };
                ui.label(RichText::new(format!("Published {} pages and {} files{more}.", r.pages, r.files)).color(pal.accent));
                if ui.link("Open the site").clicked() {
                    crate::links_out::open_own_path(ui.ctx(), index);
                }
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(pal.danger).size(font::SMALL));
            }
            None => {}
        }
        ui.separator();
        ui.horizontal(|ui| {
            let ready = !st.out.trim().is_empty() && !st.title.trim().is_empty();
            if ui.add_enabled(ready, egui::Button::new("Publish")).clicked() {
                let out = std::path::PathBuf::from(st.out.trim());
                let which = if st.all { Selection::All } else { Selection::Marked };
                st.result = Some(ws.publish_site(&out, st.title.trim(), which).map(|r| (r, out.join("index.html"))));
            }
            close |= ui.button("Close").clicked();
        });
    });
    close
}
