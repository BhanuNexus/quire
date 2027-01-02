// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;

use egui::{Id, Key, Rect, RichText, TextureHandle, Vec2};
use quire_app::Workspace;
use quire_app::drawings;
use quire_app::vault::NotePath;
use quire_app::workspace::NoticeLevel;
use quire_canvas::drawing::Drawing;
use quire_canvas::excalidraw;

use super::DrawingEditor;
use super::tool::Tool;
use crate::design::parts::close_button;
use crate::theme::Palette;

impl DrawingEditor {
    pub(super) fn texture(
        images: &mut HashMap<String, Option<TextureHandle>>,
        ws: &Workspace,
        path: &NotePath,
        d: &Drawing,
        ctx: &egui::Context,
        id: &str,
    ) -> Option<TextureHandle> {
        images
            .entry(id.to_string())
            .or_insert_with(|| {
                let bytes = picture_bytes(ws, path, &d.file_ref(id)?)?;
                let max_side = ctx.input(|i| i.max_texture_side) as u32;
                let img = crate::drawing_ui::decode_picture(&bytes, max_side)?;
                let size = [img.width() as usize, img.height() as usize];
                let ci = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                Some(ctx.load_texture(format!("quire-drawing-{id}"), ci, egui::TextureOptions::LINEAR))
            })
            .clone()
    }

    fn add_picture(&mut self, ws: &mut Workspace, file: &NotePath, rect: Rect) {
        let Some(vault) = ws.vault() else { return };
        let mime = drawings::picture_type(file.as_str()).unwrap_or("image/png");
        let bytes =
            if vault.locked_folder(file).is_some() { ws.read_locked_attachment(file) } else { vault.storage().read_bytes(file).ok() };
        let Some(bytes) = bytes else {
            return;
        };
        let Some((w, h)) = crate::drawing_ui::picture_size(&bytes).filter(|(w, h)| {
            (1..=crate::drawing_ui::MAX_PICTURE_SIDE).contains(w) && (1..=crate::drawing_ui::MAX_PICTURE_SIDE).contains(h)
        }) else {
            ws.notify(
                NoticeLevel::Warn,
                format!(
                    "{} can't be added: not a picture, or larger than {} pixels on a side",
                    file.file_name(),
                    crate::drawing_ui::MAX_PICTURE_SIDE
                ),
            );
            return;
        };
        let (w, h) = (f64::from(w), f64::from(h));
        let s = (400.0 / w.max(h)).min(1.0);
        let (w, h) = (w * s, h * s);
        let center = self.view(rect).to_scene(rect.center());
        self.checkpoint();
        let Some(d) = &mut self.d else { return };
        let data_url = (!d.is_note()).then(|| {
            use base64::Engine as _;
            format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes))
        });
        let fid = d.add_file(file.as_str(), mime, data_url, &mut self.cx);
        let mut e = d.new_element("image", center.0 - w / 2.0, center.1 - h / 2.0, &self.style, &mut self.cx);
        e.set_num("width", w);
        e.set_num("height", h);
        e.set_str("fileId", &fid);
        let id = d.add(e, &mut self.cx);
        self.sel = vec![id];
        self.tool = Tool::Select;
        self.touch();
    }

    pub(super) fn picker_ui(&mut self, ctx: &egui::Context, ws: &mut Workspace, pal: &Palette, rect: Rect) {
        let Some(q) = self.picker.as_mut() else { return };
        let mut chosen = None;
        let mut close = false;
        egui::Area::new(Id::unique(("quire-drawing-picker", self.uid)))
            .fixed_pos(rect.min + Vec2::new(12.0, 8.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).fill(pal.raised).show(ui, |ui| {
                    ui.set_width(320.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Add a picture from the vault").strong());
                        if close_button(ui, "Close", pal).clicked() {
                            close = true;
                        }
                    });
                    let r = ui.add(egui::TextEdit::singleline(q).hint_text("Filter…").desired_width(f32::INFINITY));
                    if !r.has_focus() && q.is_empty() {
                        r.request_focus();
                    }
                    let ql = q.to_lowercase();
                    let files: Vec<NotePath> = ws
                        .other_files()
                        .into_iter()
                        .filter(|p| drawings::picture_type(p.as_str()).is_some() && p.as_str().to_lowercase().contains(&ql))
                        .take(200)
                        .collect();
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        if files.is_empty() {
                            ui.label(RichText::new("No pictures found.").color(pal.muted));
                        }
                        for f in files {
                            if ui.selectable_label(false, f.as_str()).clicked() {
                                chosen = Some(f);
                            }
                        }
                    });
                });
            });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            close = true;
        }
        if let Some(f) = chosen {
            self.picker = None;
            self.add_picture(ws, &f, rect);
        } else if close {
            self.picker = None;
            self.tool = Tool::Select;
        }
    }
}

fn picture_bytes(ws: &Workspace, drawing: &NotePath, f: &excalidraw::FileRef) -> Option<Vec<u8>> {
    use base64::Engine as _;
    match f {
        excalidraw::FileRef::DataUrl(u) => base64::engine::general_purpose::STANDARD.decode(u.split_once(";base64,")?.1.trim()).ok(),
        excalidraw::FileRef::Vault(rel) => {
            let vault = ws.vault()?;
            if let Some(p) = drawings::embedded_file(vault, drawing, rel, &|_| true) {
                return vault.storage().read_bytes(&p).ok();
            }
            drawings::picture_type(rel)?;
            match ws.attachment_source(rel)? {
                quire_app::attach::AttachmentSource::Locked(p) => ws.read_locked_attachment(&p),
                quire_app::attach::AttachmentSource::File(_) => None,
            }
        }
    }
}
