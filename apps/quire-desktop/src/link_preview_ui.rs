// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use std::sync::Arc;

use egui::{Id, Label, Response, RichText, Ui};
use quire_app::Workspace;
use quire_app::link_preview::{LinkPreview, LinkTarget, PreviewBlock};

use crate::design::tokens::{font, inset, radius, space};
use crate::theme::{Palette, title_font};

const CARD_WIDTH: f32 = 380.0;

#[derive(Clone)]
struct LastPreview {
    target: LinkTarget,
    notes_version: (u64, u64),
    preview: Arc<LinkPreview>,
}

pub(crate) fn preview_on_hover(response: &Response, ws: &Workspace, target: &LinkTarget, pal: &Palette) {
    response.clone().on_hover_ui_at_pointer(|ui| {
        if let Some(preview) = remembered_preview(ui.ctx(), ws, target) {
            egui::Frame::NONE.inner_margin(inset::MENU).show(ui, |ui| card(ui, &preview, pal));
        }
    });
}

fn remembered_preview(ctx: &egui::Context, ws: &Workspace, target: &LinkTarget) -> Option<Arc<LinkPreview>> {
    let id = Id::unique("quire-link-preview");
    let notes_version = ws.notes_version();
    let last: Option<LastPreview> = ctx.data(|data| data.get_temp(id));
    if let Some(last) = last.filter(|last| last.target == *target && last.notes_version == notes_version) {
        return Some(last.preview);
    }
    let preview = Arc::new(ws.preview_link(target)?);
    let next = LastPreview { target: target.clone(), notes_version, preview: Arc::clone(&preview) };
    ctx.data_mut(|data| data.insert_temp(id, next));
    Some(preview)
}

fn card(ui: &mut Ui, preview: &LinkPreview, pal: &Palette) {
    ui.set_max_width(CARD_WIDTH);
    ui.spacing_mut().item_spacing.y = space::SNUG;
    match preview {
        LinkPreview::NotCreated { name } => {
            ui.label(RichText::new(name).font(title_font(font::LEAD)).color(pal.strong));
            ui.label(RichText::new("This note doesn't exist yet. Follow the link to create it.").size(font::SMALL).color(pal.muted));
        }
        LinkPreview::Note { path, title, blocks, shortened } => {
            ui.label(RichText::new(title).font(title_font(font::LEAD)).color(pal.strong));
            ui.label(RichText::new(path.as_str()).size(font::CAPTION).color(pal.muted));
            if blocks.is_empty() {
                ui.label(RichText::new("This note is empty.").size(font::SMALL).color(pal.muted));
            }
            for block in blocks {
                show_block(ui, block, pal);
            }
            if *shortened {
                ui.label(RichText::new("…").color(pal.muted));
            }
        }
    }
}

fn show_block(ui: &mut Ui, block: &PreviewBlock, pal: &Palette) {
    let words = |text: &str| RichText::new(text).size(font::SMALL).color(pal.text);
    match block {
        PreviewBlock::Heading(text) => {
            ui.add(Label::new(RichText::new(text).font(title_font(font::BODY)).color(pal.strong)).wrap());
        }
        PreviewBlock::Paragraph(text) => {
            ui.add(Label::new(words(text)).wrap());
        }
        PreviewBlock::Item(text) => {
            ui.horizontal_top(|ui| {
                ui.label(words("•").color(pal.muted));
                ui.add(Label::new(words(text)).wrap());
            });
        }
        PreviewBlock::Code(text) => {
            egui::Frame::NONE.fill(pal.code_bg).corner_radius(radius::CHIP).inner_margin(inset::CONTROL).show(ui, |ui| {
                ui.add(Label::new(words(text).monospace()).wrap());
            });
        }
    }
}
