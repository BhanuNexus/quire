// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{Color32, FontId, Id, Key, Rect, Stroke, StrokeKind, Vec2};
use quire_canvas::drawing;
use quire_canvas::ojson::Json;

use super::paint::View;
use super::{DrawingEditor, Typing, paint};
use crate::design::access::Access;
use crate::design::tokens::{radius, stroke};
use crate::theme::Palette;

impl DrawingEditor {
    pub(super) fn commit_text_size(&mut self, id: &str, raw: &str) {
        let Some(d) = &mut self.d else { return };
        let Some(e) = d.get(id) else { return };
        let size = e.num("fontSize").unwrap_or(20.0);
        let fam = e.num("fontFamily").unwrap_or(5.0) as i64;
        let lh = e.num("lineHeight").unwrap_or(1.25);
        let m = self.ctx.as_ref().map_or_else(|| measure_without_fonts(raw, size, lh), |c| measure(c, raw, size, fam, lh));
        d.set_text(id, raw, m, &mut self.cx);
    }

    fn bound_text(&self, container: &str) -> Option<String> {
        let d = self.d.as_ref()?;
        drawing::live(&d.state.elements).find(|e| e.str("containerId") == Some(container)).and_then(|e| e.str("id")).map(str::to_string)
    }

    pub(super) fn edit_text_of(&mut self, id: &str) {
        let Some(d) = &self.d else { return };
        let Some(e) = d.get(id) else { return };
        if e.bool("locked") == Some(true) {
            return;
        }
        let kind = e.str("type").unwrap_or_default().to_string();
        if kind == "text" {
            let buf = e.str("rawText").or_else(|| e.str("originalText")).or_else(|| e.str("text")).unwrap_or_default().to_string();
            self.typing = Some(Typing { id: id.to_string(), buf, is_new_element: false, focused: false });
            return;
        }
        if !matches!(kind.as_str(), "rectangle" | "ellipse" | "diamond" | "arrow") {
            return;
        }
        if let Some(t) = self.bound_text(id) {
            self.edit_text_of(&t);
            return;
        }
        self.checkpoint();
        let Some(d) = &mut self.d else { return };
        let (cx0, cy0) = drawing::center(d.get(id).expect("checked"));
        let mut style = self.style.clone();
        style.text_align = "center".into();
        let mut t = d.new_element("text", cx0, cy0, &style, &mut self.cx);
        t.set_str("verticalAlign", "middle");
        t.set_str("containerId", id);
        let tid = d.add(t, &mut self.cx);
        let link = Json::Obj(quire_canvas::ojson::Obj(vec![("type".into(), Json::str("text")), ("id".into(), Json::str(&tid))]));
        d.edit(id, &mut self.cx, |o| {
            let mut list = o.arr("boundElements").map_or_default(<[Json]>::to_vec);
            list.push(link);
            o.set("boundElements", Json::Arr(list));
        });
        self.typing = Some(Typing { id: tid, buf: String::new(), is_new_element: true, focused: false });
    }

    pub(super) fn finish_typing(&mut self) {
        let Some(t) = self.typing.take() else { return };
        if t.buf.trim().is_empty() {
            if t.is_new_element {
                if let Some(d) = &mut self.d {
                    self.hist.cancel(&mut d.state);
                }
                self.sel.retain(|s| *s != t.id);
            } else {
                self.checkpoint();
                if let Some(d) = &mut self.d {
                    d.erase(std::slice::from_ref(&t.id), &mut self.cx);
                }
                self.touch();
            }
            return;
        }
        let same = self
            .d
            .as_ref()
            .and_then(|d| d.get(&t.id))
            .is_some_and(|e| e.str("rawText").or_else(|| e.str("originalText")) == Some(t.buf.as_str()));
        if same && !t.is_new_element {
            return;
        }
        if !t.is_new_element {
            self.checkpoint();
        }
        self.commit_text_size(&t.id, &t.buf);
        self.touch();
    }

    pub(super) fn typing_ui(&mut self, ui: &mut egui::Ui, view: View, pal: &Palette) {
        let Some(t) = &mut self.typing else { return };
        let Some(e) = self.d.as_ref().and_then(|d| d.get(&t.id)) else {
            self.typing = None;
            return;
        };
        let (x, y, w, h) = drawing::bbox(e);
        let size = e.num("fontSize").unwrap_or(20.0) as f32 * view.zoom;
        let fam = paint::family(e.num("fontFamily").unwrap_or(5.0) as i64);
        let container = e.str("containerId").and_then(|c| self.d.as_ref()?.get(c)).map(|c| drawing::bbox(c));
        let (bx, by, bw, bh) = container.unwrap_or_else(|| (x, y, w.max(40.0), h.max(f64::from(size / view.zoom) * 1.25)));
        let r = Rect::from_min_max(view.to_screen((bx, by)), view.to_screen((bx + bw, by + bh))).expand(4.0);
        let r = Rect::from_min_size(r.min, Vec2::new(r.width().max(160.0), r.height().max(size * 1.4)));
        ui.painter().rect_filled(r, radius::CHIP, pal.raised.gamma_multiply(0.92));
        ui.painter().rect_stroke(r, radius::CHIP, Stroke::new(stroke::HAIRLINE, pal.accent), StrokeKind::Outside);
        let id = Id::unique(("quire-drawing-text", t.id.as_str()));
        let te = egui::TextEdit::multiline(&mut t.buf)
            .id(id)
            .font(FontId::new(size.clamp(8.0, 96.0), fam))
            .frame(egui::Frame::NONE)
            .desired_width(r.width())
            .text_color(pal.text);
        let resp = ui.put(r, te).named("Text in the drawing");
        if !t.focused {
            resp.request_focus();
            t.focused = true;
        }
        let done = ui.input(|i| i.key_pressed(Key::Escape) || (i.modifiers.command && i.key_pressed(Key::Enter)))
            || (t.focused && resp.lost_focus());
        if done {
            self.finish_typing();
        }
    }

    pub(super) fn new_text(&mut self, p: (f64, f64)) {
        if self.d.is_none() {
            return;
        }
        self.checkpoint();
        let Some(d) = &mut self.d else { return };
        let size = self.style.font_size;
        let e = d.new_element("text", p.0, p.1 - size * 0.6, &self.style, &mut self.cx);
        let id = d.add(e, &mut self.cx);
        self.sel = vec![id.clone()];
        self.typing = Some(Typing { id, buf: String::new(), is_new_element: true, focused: false });
    }
}

fn measure(ctx: &egui::Context, raw: &str, size: f64, family: i64, line_height: f64) -> (f64, f64) {
    let shown = drawing::display_text(raw);
    let font = FontId::new(size as f32, paint::family(family));
    let w = shown
        .lines()
        .map(|l| f64::from(ctx.fonts_mut(|f| f.layout_no_wrap(l.to_string(), font.clone(), Color32::WHITE).size().x)))
        .fold(0.0_f64, f64::max);
    let n = shown.lines().count().max(1) as f64;
    (w.ceil(), (n * size * line_height).ceil())
}

const AVERAGE_CHARACTER_WIDTH: f64 = 0.6;

fn measure_without_fonts(raw: &str, size: f64, line_height: f64) -> (f64, f64) {
    let shown = drawing::display_text(raw);
    let w = shown.lines().map(|l| l.chars().count()).max().unwrap_or(0) as f64 * size * AVERAGE_CHARACTER_WIDTH;
    (w.ceil(), (shown.lines().count().max(1) as f64 * size * line_height).ceil())
}
