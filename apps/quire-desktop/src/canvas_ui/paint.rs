// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};
use quire_app::Workspace;
use quire_app::vault::NotePath;
use quire_canvas::geom::{self, Side};
use quire_canvas::{Color, Edge, Node, NodeKind};

#[cfg(feature = "typeset")]
use super::PdfThumb;
use super::ink::Place;
use super::{CARD_CONTENT_ZOOM, CanvasSurface, Drag, Editing, GRID, ink, text};
use crate::design::tokens::{font, radius, stroke};
use crate::theme::Palette;

const LEAST_GAP_BETWEEN_DOTS: f32 = 12.0;
const NOTE_REREAD_AFTER: Duration = Duration::from_secs(3);
const NOTE_PREVIEW_LINES: usize = 12;

impl CanvasSurface {
    fn node_colors(n: Option<&str>, pal: &Palette) -> (Color32, Color32) {
        match n.and_then(Color::parse) {
            Some(c) => {
                let (r, g, b) = c.rgb();
                let border = Color32::from_rgb(r, g, b);
                (border, Color32::from_rgba_unmultiplied(r, g, b, if pal.dark { 40 } else { 26 }))
            }
            None => (pal.border, pal.raised),
        }
    }

    fn card_shapes(&mut self, ui: &egui::Ui, ws: &Workspace, n: &Node, width: f32, pal: &Palette) -> Arc<text::CardPicture> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        n.text.hash(&mut h);
        ((width * 2.0).round() as i64).hash(&mut h);
        ((self.zoom * 100.0).round() as i64).hash(&mut h);
        pal.dark.hash(&mut h);
        pal.text.hash(&mut h);
        let drawn_from = h.finish();
        if let Some((k, g)) = self.galleys.get(&n.id)
            && *k == drawn_from
        {
            return Arc::clone(g);
        }
        let src = n.text.as_deref().unwrap_or_default();
        let md = quire_app::markdown::render::for_preview(src, &|t| ws.attachment_path(t).map(|p| format!("file://{}", p.display())));
        let picture = Arc::new(text::render_markdown(ui, &mut self.md, &md, width, self.zoom, &n.id));
        let is_a_table_measured_first = ui.ctx().will_discard();
        if is_a_table_measured_first || !picture.complete {
            return picture;
        }
        if self.galleys.len() > self.canvas.nodes.len() * 2 + 64 {
            self.galleys.clear();
        }
        self.galleys.insert(n.id.clone(), (drawn_from, Arc::clone(&picture)));
        picture
    }

    fn note_preview(&mut self, ws: &Workspace, path: &NotePath) -> String {
        if let Some((t, s)) = self.previews.notes.get(path)
            && t.elapsed() < NOTE_REREAD_AFTER
        {
            return s.clone();
        }
        let text = ws.vault().and_then(|v| v.read(path).ok()).map_or_else(String::new, |t| {
            let body = quire_app::markdown::frontmatter::parse(&t).map_or(t.as_str(), |fm| &t[fm.range.end..]);
            body.lines().take(NOTE_PREVIEW_LINES).collect::<Vec<_>>().join("\n")
        });
        self.previews.notes.insert(path.clone(), (Instant::now(), text.clone()));
        text
    }

    #[cfg(feature = "typeset")]
    fn pdf_thumb(&mut self, ctx: &egui::Context, path: &NotePath) -> Option<egui::TextureHandle> {
        if !self.previews.pdf.contains_key(path) {
            let bytes = self.vault.as_ref().and_then(|v| v.storage().read_bytes(path).ok());
            let (tx, rx) = crossbeam_channel::bounded(1);
            let c = ctx.clone();
            std::thread::Builder::new()
                .name("quire-canvas-image".into())
                .spawn(move || {
                    let img = bytes.and_then(|b| {
                        let doc = quire_pdf::PdfDoc::open(b).ok()?;
                        let w = doc.page_info(0).ok()?.width.max(1.0);
                        let img = quire_pdf::render_page(&doc, 0, 360.0 / w).ok()?;
                        Some(egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.rgba))
                    });
                    let _ = tx.send(img);
                    c.request_repaint();
                })
                .expect("the system starts a thread");
            self.previews.pdf.insert(path.clone(), PdfThumb::Pending(rx));
        }
        let entry = self.previews.pdf.get_mut(path)?;
        if let PdfThumb::Pending(rx) = entry
            && let Ok(r) = rx.try_recv()
        {
            *entry = match r {
                Some(img) => PdfThumb::Ready(ctx.load_texture(format!("quire-canvas-pdf-{path}"), img, egui::TextureOptions::LINEAR)),
                None => PdfThumb::Failed,
            };
        }
        match entry {
            PdfThumb::Ready(t) => Some(t.clone()),
            _ => None,
        }
    }

    pub(super) fn paint_grid(&self, painter: &egui::Painter, rect: Rect, pal: &Palette) {
        let step = [1.0, 5.0, 25.0, 125.0]
            .into_iter()
            .map(|k| GRID * k * self.zoom)
            .find(|s| *s >= LEAST_GAP_BETWEEN_DOTS)
            .unwrap_or(GRID * 125.0 * self.zoom);
        let dot = if pal.dark { pal.faint.gamma_multiply(0.35) } else { pal.faint.gamma_multiply(0.6) };
        let first = self.to_screen(rect, (0.0, 0.0));
        let x0 = rect.left() + (first.x - rect.left()).rem_euclid(step);
        let y0 = rect.top() + (first.y - rect.top()).rem_euclid(step);
        let cols = ((rect.right() - x0) / step).ceil().max(0.0) as usize;
        let rows = ((rect.bottom() - y0) / step).ceil().max(0.0) as usize;
        for j in 0..rows {
            for i in 0..cols {
                let p = Pos2::new(x0 + i as f32 * step, y0 + j as f32 * step);
                painter.rect_filled(Rect::from_center_size(p, Vec2::splat(1.5)), 0.0, dot);
            }
        }
    }

    pub(super) fn paint_edge(&self, painter: &egui::Painter, rect: Rect, e: &Edge, (from, to): (geom::Rect, geom::Rect), pal: &Palette) {
        let c = geom::curve(from, e.from_side.as_deref().and_then(Side::parse), to, e.to_side.as_deref().and_then(Side::parse));
        let color = e.color.as_deref().and_then(Color::parse).map_or(pal.muted, |c| {
            let (r, g, b) = c.rgb();
            Color32::from_rgb(r, g, b)
        });
        let selected = self.sel_edge.as_deref() == Some(e.id.as_str());
        let w = if selected { 3.0 } else { 2.0 } * self.zoom.clamp(0.5, 1.5);
        let pts: Vec<Pos2> = geom::flatten(&c, 24).into_iter().map(|p| self.to_screen(rect, p)).collect();
        if selected {
            painter.add(egui::Shape::line(pts.clone(), Stroke::new(w + 4.0, pal.selection)));
        }
        painter.add(egui::Shape::line(pts.clone(), Stroke::new(w, color)));
        let head = |tip: Pos2, dir: Vec2| {
            let s = 10.0 * self.zoom.clamp(0.5, 1.5);
            let n = Vec2::new(-dir.y, dir.x);
            painter.add(egui::Shape::convex_polygon(
                vec![tip, tip - dir * s + n * s * 0.5, tip - dir * s - n * s * 0.5],
                color,
                Stroke::NONE,
            ));
        };
        if e.arrow_at_to() {
            let d = geom::end_direction(&c);
            head(pts[pts.len() - 1], Vec2::new(d.0, d.1));
        }
        if e.arrow_at_from() {
            let d = (c[0].0 - c[1].0, c[0].1 - c[1].1);
            let len = d.0.hypot(d.1).max(1e-3);
            head(pts[0], Vec2::new(d.0 / len, d.1 / len));
        }
        let editing_this = matches!(&self.editing, Some(Editing::EdgeLabel { id, .. }) if *id == e.id);
        if let Some(l) = e.label.as_deref().filter(|l| !l.is_empty() && !editing_this) {
            let mid = self.to_screen(rect, geom::bezier_point(&c, 0.5));
            let g = painter.layout_no_wrap(l.to_string(), FontId::proportional(font::SMALL * self.zoom.clamp(0.6, 1.4)), pal.text);
            let r = Rect::from_center_size(mid, g.size() + Vec2::new(10.0, 4.0));
            painter.rect_filled(r, radius::CHIP, pal.bg);
            painter.galley(r.min + Vec2::new(5.0, 2.0), g, pal.text);
        }
    }

    pub(super) fn paint_node(&mut self, ui: &egui::Ui, painter: &egui::Painter, ws: &Workspace, rect: Rect, i: usize, pal: &Palette) {
        let n = self.canvas.nodes[i].clone();
        let r = self.screen_rect(rect, n.rect());
        let selected = self.sel.contains(&n.id);
        let (border, fill) = Self::node_colors(n.color.as_deref(), pal);
        let z = self.zoom;
        let radius = (8.0 * z).clamp(2.0, 10.0);
        let detail = z >= CARD_CONTENT_ZOOM;
        match n.node_kind() {
            NodeKind::Group => {
                let fill = n.color.as_deref().and_then(Color::parse).map_or_else(
                    || pal.panel.gamma_multiply(0.5),
                    |c| {
                        let (rr, g, b) = c.rgb();
                        Color32::from_rgba_unmultiplied(rr, g, b, 18)
                    },
                );
                painter.rect_filled(r, radius, fill);
                painter.rect_stroke(
                    r,
                    radius,
                    Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { pal.accent } else { border }),
                    StrokeKind::Inside,
                );
                let editing_label = matches!(&self.editing, Some(Editing::Label { id, .. }) if *id == n.id);
                if !editing_label && let Some(l) = n.label.as_deref().filter(|l| !l.is_empty()) {
                    let size = (15.0 * z).clamp(9.0, 26.0);
                    let g = painter.layout_no_wrap(
                        l.to_string(),
                        FontId::new(size, egui::FontFamily::Name(crate::theme::BOLD.into())),
                        pal.muted,
                    );
                    painter.galley(Pos2::new(r.left() + 4.0, r.top() - g.size().y - 4.0), g, pal.muted);
                }
                return;
            }
            _ => {
                if !Self::is_sketch(&n) {
                    painter.rect_filled(r, radius, if n.color.is_some() { pal.raised } else { fill });
                    if n.color.is_some() {
                        painter.rect_filled(r, radius, fill);
                    }
                    painter.rect_stroke(r, radius, Stroke::new(if n.color.is_some() { 2.0 } else { 1.0 }, border), StrokeKind::Inside);
                }
            }
        }
        let inner = r.shrink((12.0 * z).clamp(3.0, 14.0));
        let clip = painter.with_clip_rect(r.intersect(rect));
        if detail {
            match n.node_kind() {
                NodeKind::Text => {
                    let editing_this = matches!(&self.editing, Some(Editing::Text { id, .. }) if *id == n.id);
                    if !editing_this {
                        let src = n.text.as_deref().unwrap_or_default();
                        let drawn = text::mermaid(src).is_some_and(|m| self.paint_diagram(ui, &clip, inner, m, pal));
                        if !drawn {
                            let picture = self.card_shapes(ui, ws, &n, inner.width(), pal);
                            clip.extend(picture.shapes.iter().map(|s| text::moved(s, inner.min.to_vec2())));
                        }
                    }
                }
                NodeKind::File => self.paint_file(ui, &clip, ws, &n, r, inner, pal),
                NodeKind::Link => {
                    let url = n.url.clone().unwrap_or_default();
                    let host = url.split("://").nth(1).and_then(|s| s.split('/').next()).unwrap_or(&url).to_string();
                    clip.text(inner.min, Align2::LEFT_TOP, format!("🔗 {host}"), FontId::proportional(font::BODY * z), pal.strong);
                    clip.text(
                        inner.min + Vec2::new(0.0, 22.0 * z),
                        Align2::LEFT_TOP,
                        &url,
                        FontId::proportional(font::CAPTION * z),
                        pal.link,
                    );
                    clip.text(
                        inner.left_bottom(),
                        Align2::LEFT_BOTTOM,
                        "Double-click to open in the browser",
                        FontId::proportional(font::CAPTION * z),
                        pal.faint,
                    );
                }
                NodeKind::Group | NodeKind::Other => {
                    clip.text(
                        inner.min,
                        Align2::LEFT_TOP,
                        format!("{} (kept as it is)", n.kind),
                        FontId::proportional(font::SMALL * z),
                        pal.muted,
                    );
                }
            }
        } else {
            if r.height() > 10.0 && r.width() > 20.0 {
                let size = (r.height() * 0.25).clamp(6.0, 14.0);
                clip.text(r.left_top() + Vec2::new(4.0, 3.0), Align2::LEFT_TOP, n.title(), FontId::proportional(size), pal.muted);
            }
            if Self::is_sketch(&n)
                && let Some(f) = n.file.clone()
                && let Some(e) = self.sketch_for(ws, &f)
            {
                let scale = Self::sketch_scale(&n, &e.sketch) * z;
                ink::paint_sketch(&clip, &e.sketch, Place { origin: r.min, scale }, pal);
            }
        }
        if selected {
            painter.rect_stroke(r.expand(2.0), radius + 2.0, Stroke::new(stroke::STRONG, pal.accent), StrokeKind::Outside);
            if self.sel.len() == 1 {
                let h = Rect::from_center_size(r.right_bottom(), Vec2::splat(9.0));
                painter.rect_filled(h, radius::MARK, pal.accent);
            }
        }
    }

    fn paint_diagram(&self, ui: &egui::Ui, painter: &egui::Painter, inner: Rect, src: &str, pal: &Palette) -> bool {
        if !crate::typeset_ui::AVAILABLE {
            return false;
        }
        match crate::typeset_ui::request(ui.ctx(), &crate::typeset_ui::Job::Diagram { source: src.to_string(), dark: pal.dark }) {
            crate::typeset_ui::Out::Ready(p) => {
                let s = (inner.width() / p.size.x).min(inner.height() / p.size.y).min(self.zoom * 1.5);
                let r = Rect::from_center_size(inner.center(), p.size * s);
                painter.image(p.texture.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            crate::typeset_ui::Out::Pending => {
                painter.text(inner.center(), Align2::CENTER_CENTER, "Drawing the diagram…", FontId::proportional(font::SMALL), pal.muted);
            }
            crate::typeset_ui::Out::Failed(e) => {
                painter.text(inner.min, Align2::LEFT_TOP, format!("Diagram error: {e}"), FontId::proportional(font::SMALL), pal.danger);
            }
        }
        true
    }

    fn paint_file(&mut self, ui: &egui::Ui, painter: &egui::Painter, ws: &Workspace, n: &Node, r: Rect, inner: Rect, pal: &Palette) {
        let z = self.zoom;
        let Some(file) = n.file.clone() else { return };
        let path = NotePath::new(&file);
        let ext = file.rsplit_once('.').map_or_default(|(_, e)| e.to_ascii_lowercase());
        if Self::is_sketch(n) {
            let drawing = match &self.drag {
                Some(Drag::Ink { node, gesture, .. }) if *node == n.id => Some(gesture.clone()),
                _ => None,
            };
            if let Some(e) = self.sketch_for(ws, &file) {
                let scale = Self::sketch_scale(n, &e.sketch) * z;
                ink::paint_sketch(painter, &e.sketch, Place { origin: r.min, scale }, pal);
                if let Some(g) = drawing {
                    g.paint(painter, Place { origin: r.min, scale }, pal);
                }
            } else {
                painter.text(
                    inner.min,
                    Align2::LEFT_TOP,
                    format!("Missing drawing: {file}"),
                    FontId::proportional(font::SMALL * z),
                    pal.warn,
                );
            }
            return;
        }
        let exists = ws.vault().is_some_and(|v| v.exists(&path));
        if !exists {
            painter.text(inner.min, Align2::LEFT_TOP, format!("Missing: {file}"), FontId::proportional(font::BODY * z), pal.warn);
            return;
        }
        let title_h = 22.0 * z;
        painter.text(
            inner.min,
            Align2::LEFT_TOP,
            format!("{}{}", path.file_name(), n.subpath.as_deref().unwrap_or_default()),
            FontId::new(font::BODY * z, egui::FontFamily::Name(crate::theme::BOLD.into())),
            pal.muted,
        );
        let body = Rect::from_min_max(inner.min + Vec2::new(0.0, title_h), inner.max);
        match ext.as_str() {
            _ if quire_canvas::excalidraw::is_drawing(path.as_str()) => {
                if let Some(abs) = ws.vault().and_then(|v| v.storage().absolute(&path)) {
                    egui::Image::new(format!("file://{}", abs.display())).maintain_aspect_ratio(true).paint_at(ui, body);
                }
            }
            "md" => {
                let src = self.note_preview(ws, &path);
                let job = text::markdown_job(&src, body.width(), 13.0 * z, pal);
                painter.add(egui::Shape::galley(body.min, painter.layout_job(job), pal.text));
            }
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => {
                if let Some(abs) = ws.vault().and_then(|v| v.storage().absolute(&path)) {
                    egui::Image::new(format!("file://{}", abs.display())).maintain_aspect_ratio(true).paint_at(ui, body);
                }
            }
            "pdf" => {
                #[cfg(feature = "typeset")]
                if let Some(t) = self.pdf_thumb(ui.ctx(), &path) {
                    let s = t.resolution_vec2();
                    let k = (body.width() / s.x).min(body.height() / s.y);
                    let rr = Rect::from_min_size(body.center_top() - Vec2::new(s.x * k / 2.0, 0.0), s * k);
                    painter.image(t.id(), rr, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    return;
                }
                painter.text(body.center(), Align2::CENTER_CENTER, "PDF", FontId::proportional(font::DISPLAY * z), pal.faint);
            }
            _ => {
                painter.text(body.center(), Align2::CENTER_CENTER, ext.to_uppercase(), FontId::proportional(font::HEADING * z), pal.faint);
            }
        }
    }
}
