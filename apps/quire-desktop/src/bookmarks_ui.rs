// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use egui::text::{LayoutJob, TextWrapping};
use egui::{FontId, Response, Ui};
use quire_app::Workspace;
use quire_app::bookmarks::{Bookmark, NamedBookmark};

use crate::design::icon::Icon;
use crate::design::parts::{disclosure, row};
use crate::design::tokens::{font, height, space};
use crate::theme::Palette;

const fn icon_of(bookmark: &Bookmark) -> Icon {
    match bookmark {
        Bookmark::Note(_) => Icon::Note,
        Bookmark::Heading { .. } => Icon::BookmarkFilled,
        Bookmark::Folder(_) => Icon::Folder,
        Bookmark::Search(_) => Icon::Search,
    }
}

pub(crate) fn bookmark_row(ui: &mut Ui, named: &NamedBookmark, pal: &Palette) -> Response {
    let response = icon_row(ui, icon_of(&named.bookmark), &named.name, pal);
    response.on_hover_text(named.bookmark.location())
}

pub(crate) fn icon_row(ui: &mut Ui, icon: Icon, name: &str, pal: &Palette) -> Response {
    row(ui, name, false, height::CONTROL, pal, |painter, rect| {
        icon.paint(painter, rect.left_center() + egui::vec2(space::LOOSE, 0.0), font::LEAD, pal.muted);
        let mut text = LayoutJob::simple_singleline(name.to_string(), FontId::proportional(font::BODY), pal.text);
        text.wrap = TextWrapping::truncate_at_width(rect.width() - space::PAGE);
        let text = painter.layout_job(text);
        painter.galley(rect.left_center() + egui::vec2(space::PAGE, -text.size().y / 2.0), text, pal.text);
    })
}

pub(crate) fn toggle_in_menu(ui: &mut Ui, ws: &Workspace, bookmark: &Bookmark) -> bool {
    let label = if ws.is_bookmarked(bookmark) { "Remove bookmark" } else { "Bookmark" };
    let chosen = ui.button(label).clicked();
    if chosen {
        ui.close();
    }
    chosen
}

#[derive(Default)]
pub(crate) struct BookmarksUi {
    shown: Vec<NamedBookmark>,
}

impl BookmarksUi {
    pub(crate) fn show(&mut self, ui: &mut Ui, ws: &mut Workspace, pal: &Palette) {
        if let Some(bookmarks) = ws.bookmarks() {
            self.shown = bookmarks;
        }
        if self.shown.is_empty() {
            return;
        }
        let (mut opened, mut removed) = (None, None);
        egui::CollapsingHeader::new(egui::RichText::new("Bookmarks").size(font::SMALL).color(pal.muted))
            .icon(disclosure)
            .default_open(true)
            .show_unindented(ui, |ui| {
                ui.spacing_mut().item_spacing.y = space::HAIR;
                for named in &self.shown {
                    let response = bookmark_row(ui, named, pal);
                    if response.clicked() {
                        opened = Some(named.bookmark.clone());
                    }
                    response.context_menu(|ui| {
                        if toggle_in_menu(ui, ws, &named.bookmark) {
                            removed = Some(named.bookmark.clone());
                        }
                    });
                }
            });
        ui.separator();
        if let Some(bookmark) = opened {
            ws.open_bookmark(&bookmark);
        }
        if let Some(bookmark) = removed {
            ws.toggle_bookmark(&bookmark);
        }
    }
}
