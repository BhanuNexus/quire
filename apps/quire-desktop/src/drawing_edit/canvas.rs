// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashSet;

use egui::{Align2, Color32, CursorIcon, FontId, Id, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use quire_app::Workspace;
use quire_canvas::drawing::{self, Align, Drawing, Z};

use super::drag::rotate_around;
use super::paint::View;
use super::tool::Tool;
use super::view::{Handle, Handles};
use super::{Drag, DrawingEditor, GRID, ZOOM_REST, paint};
use crate::design::access::Access;
use crate::design::tokens::{font, radius, stroke};
use crate::panels::PanelOut;
use crate::theme::Palette;

const ACCENT: Color32 = Color32::from_rgb(105, 101, 219);
const CLOSEST_GRID_LINES: f64 = 6.0;

struct LinkBadge {
    rect: Rect,
    link: String,
}

impl DrawingEditor {
    pub(super) fn open_link(ws: &mut Workspace, ctx: &egui::Context, link: &str, out: &mut PanelOut) {
        let l = link.trim();
        if let Some(inner) = l.strip_prefix("[[").and_then(|x| x.split("]]").next()) {
            let target = inner.split('|').next().unwrap_or(inner);
            let (note, heading) = target.split_once('#').map_or((target, None), |(n, h)| (n, Some(h)));
            if quire_app::canvas_state::open_file_link(ws, note, heading) {
                return;
            }
            out.jumped = ws.open_link(note, heading).is_some();
            return;
        }
        if l.starts_with("http://") || l.starts_with("https://") || l.starts_with("mailto:") {
            ctx.open_url(egui::OpenUrl::new_tab(l));
        } else if !l.is_empty() {
            out.jumped = ws.open_link(l, None).is_some();
        }
    }

    pub(super) fn canvas(&mut self, ui: &mut egui::Ui, ws: &mut Workspace, pal: &Palette, rect: Rect, out: &mut PanelOut) {
        let resp = ui.interact(rect, Id::unique(("quire-drawing-canvas", self.uid)), Sense::click_and_drag()).drawing_surface("Drawing");
        if !self.fitted {
            self.fit(rect);
        }
        let ctx = ui.ctx().clone();
        let painter = ui.painter_at(rect);
        let bg = self.d.as_ref().and_then(Drawing::background).map_or(Color32::WHITE, |c| {
            let [r, g, b, _] = c.0;
            Color32::from_rgb(r, g, b)
        });
        painter.rect_filled(rect, radius::SQUARE, bg);
        let view = self.view(rect);
        if self.grid {
            self.paint_grid(&painter, view);
        }

        let zoom_is_at_rest = self.zoomed_at.is_none_or(|t| t.elapsed() >= ZOOM_REST);
        if zoom_is_at_rest {
            self.zoomed_at = None;
        } else {
            ctx.request_repaint_after(ZOOM_REST);
        }
        let faded: Vec<String> = match &self.drag {
            Some(Drag::Erase { hits }) => hits.clone(),
            _ => Vec::new(),
        };
        let skip = self.typing.as_ref().map(|t| t.id.clone());
        if let Some(d) = &self.d {
            let (images, path) = (&mut self.images, &self.path);
            let mut tex = |id: &str| Self::texture(images, ws, path, d, &ctx, id);
            self.drawn =
                paint::draw(&painter, &d.state.elements, &mut self.cache, view, zoom_is_at_rest, &mut tex, &faded, skip.as_deref());
            let ids: HashSet<&str> = d.state.elements.iter().filter_map(|e| e.str("id")).collect();
            self.cache.retain(&ids);
        } else {
            let msg = self.error.clone().unwrap_or_else(|| "Reading the drawing…".into());
            painter.text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(font::BODY), pal.danger);
            return;
        }

        let badges = self.paint_link_badges(&painter, view, pal);
        self.paint_selection(&painter, view, pal);

        let pointer = resp.hover_pos().or_else(|| resp.interact_pointer_pos());
        let (scroll, zoom_delta, mods, space) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers, i.key_down(Key::Space)));
        if resp.hovered() && self.typing.is_none() {
            if (zoom_delta - 1.0).abs() > 1e-4 {
                if let Some(p) = pointer {
                    self.zoom_at(rect, p, self.zoom * zoom_delta);
                }
            } else if scroll != Vec2::ZERO {
                self.offset -= scroll / self.zoom;
            }
        }
        let scene_at = pointer.map(|p| self.view(rect).to_scene(p));
        let middle = ui.input(|i| i.pointer.middle_down());
        if resp.drag_started() {
            self.finish_typing();
            resp.request_focus();
            let pressed_at = ui.input(|i| i.pointer.press_origin()).or(pointer).unwrap_or_default();
            let p = self.view(rect).to_scene(pressed_at);
            if self.tool == Tool::Hand || space || middle {
                self.drag = Some(Drag::Pan);
            } else if self.tool == Tool::Eraser {
                self.drag = Some(Drag::Erase { hits: self.hit(p).into_iter().collect() });
            } else if self.tool == Tool::Select {
                self.start_select_drag(view, pressed_at, p, mods.shift, mods.alt);
            } else if let Some(kind) = self.tool.element_type() {
                self.start_create(kind, p);
            }
        }
        if let (Some(drag), Some(p)) = (self.drag.clone(), scene_at)
            && (resp.dragged() || middle)
        {
            self.continue_drag(drag, p, ui.input(|i| i.pointer.delta()), mods.shift);
        }
        if resp.drag_stopped() || (self.drag.is_some() && !ui.input(|i| i.pointer.any_down())) {
            self.end_drag(scene_at.unwrap_or_default());
        }
        if resp.clicked() {
            resp.request_focus();
            self.finish_typing();
            let sp = pointer.unwrap_or_default();
            let p = scene_at.unwrap_or_default();
            if let Some(LinkBadge { link, .. }) = badges.iter().find(|b| b.rect.contains(sp)) {
                Self::open_link(ws, &ctx, link, out);
            } else if mods.command
                && let Some(link) = self.hit(p).and_then(|id| self.d.as_ref()?.get(&id)?.str("link").map(str::to_string))
            {
                Self::open_link(ws, &ctx, &link, out);
            } else {
                self.click(p, mods.shift);
            }
        }
        if resp.double_clicked() && self.typing.is_none() && self.tool == Tool::Select {
            let p = scene_at.unwrap_or_default();
            self.double_click(p);
        }

        if let Some(sp) = pointer.filter(|_| resp.hovered()) {
            ui.ctx().set_cursor_icon(self.cursor_at(view, sp, scene_at, &badges));
        }

        let focused = resp.has_focus() || (ui.memory(|m| m.focused().is_none()) && resp.hovered());
        if focused && self.typing.is_none() && self.picker.is_none() {
            if ui.memory(|m| m.focused().is_none()) {
                resp.request_focus();
            }
            let id = resp.id;
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(id, egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() });
            });
            self.keys(ui, rect, scene_at);
        }
        self.typing_ui(ui, self.view(rect), pal);
    }

    fn paint_grid(&self, painter: &egui::Painter, view: View) {
        if f64::from(self.zoom) * GRID < CLOSEST_GRID_LINES {
            return;
        }
        let rect = view.rect;
        let vis = view.visible();
        let line = Color32::from_black_alpha(18);
        let step = GRID as f32;
        let (gx0, gx1) = ((vis.min.x / step).floor() as i64, (vis.max.x / step).ceil() as i64);
        for gx in gx0..=gx1 {
            let sx = view.to_screen((gx as f64 * GRID, 0.0)).x;
            painter.line_segment([Pos2::new(sx, rect.top()), Pos2::new(sx, rect.bottom())], Stroke::new(stroke::HAIRLINE, line));
        }
        let (gy0, gy1) = ((vis.min.y / step).floor() as i64, (vis.max.y / step).ceil() as i64);
        for gy in gy0..=gy1 {
            let sy = view.to_screen((0.0, gy as f64 * GRID)).y;
            painter.line_segment([Pos2::new(rect.left(), sy), Pos2::new(rect.right(), sy)], Stroke::new(stroke::HAIRLINE, line));
        }
    }

    fn paint_link_badges(&self, painter: &egui::Painter, view: View, pal: &Palette) -> Vec<LinkBadge> {
        let mut badges: Vec<LinkBadge> = Vec::new();
        if let Some(d) = &self.d {
            for e in drawing::live(&d.state.elements) {
                let Some(l) = e.str("link").filter(|l| !l.trim().is_empty()) else { continue };
                if e.str("type") == Some("text") && e.str("containerId").is_some_and(|c| !c.is_empty()) {
                    continue;
                }
                let (x, y, w, _) = drawing::aabb(e);
                let p = view.to_screen((x + w, y));
                let r = Rect::from_center_size(p + Vec2::new(10.0, -10.0), Vec2::splat(18.0));
                if r.intersects(view.rect) {
                    painter.rect_filled(r, radius::CHIP, pal.raised);
                    painter.rect_stroke(r, radius::CHIP, Stroke::new(stroke::HAIRLINE, ACCENT), StrokeKind::Inside);
                    painter.text(r.center(), Align2::CENTER_CENTER, "↗", FontId::proportional(font::SMALL), ACCENT);
                    badges.push(LinkBadge { rect: r, link: l.to_string() });
                }
            }
        }
        badges
    }

    fn paint_selection(&self, painter: &egui::Painter, view: View, pal: &Palette) {
        if let Some(d) = &self.d {
            for id in &self.sel {
                let Some(e) = d.get(id) else { continue };
                let (x, y, w, h) = drawing::bbox(e);
                let a = e.num("angle").unwrap_or(0.0);
                let c = (x + w / 2.0, y + h / 2.0);
                let pad = f64::from(4.0 / self.zoom);
                let corners = [(x - pad, y - pad), (x + w + pad, y - pad), (x + w + pad, y + h + pad), (x - pad, y + h + pad)]
                    .map(|corner| view.to_screen(rotate_around(corner, c, a)));
                let col = if e.bool("locked") == Some(true) { pal.muted } else { ACCENT };
                for i in 0..4 {
                    painter.extend(egui::Shape::dashed_line(
                        &[corners[i], corners[(i + 1) % 4]],
                        Stroke::new(stroke::HAIRLINE, col),
                        4.0,
                        3.0,
                    ));
                }
            }
        }
        if let Some(Handles { resize, rotation }) = self.handles(view) {
            for h in &resize {
                let r = Rect::from_center_size(*h, Vec2::splat(8.0));
                painter.rect_filled(r, radius::MARK, Color32::WHITE);
                painter.rect_stroke(r, radius::MARK, Stroke::new(stroke::HAIRLINE, ACCENT), StrokeKind::Inside);
            }
            painter.circle(rotation, 4.5, Color32::WHITE, Stroke::new(stroke::HAIRLINE, ACCENT));
        }
        if let Some((_, ends)) = self.end_points(view) {
            for p in ends {
                painter.circle(p, 5.0, Color32::WHITE, Stroke::new(stroke::REGULAR, ACCENT));
            }
        }
        if let Some(Drag::Marquee { start, now, .. }) = &self.drag {
            let r = Rect::from_two_pos(view.to_screen(*start), view.to_screen(*now));
            painter.rect_filled(r, radius::SQUARE, ACCENT.gamma_multiply(0.08));
            painter.rect_stroke(r, radius::SQUARE, Stroke::new(stroke::HAIRLINE, ACCENT), StrokeKind::Inside);
        }
    }

    fn cursor_at(&self, view: View, sp: Pos2, scene_at: Option<(f64, f64)>, badges: &[LinkBadge]) -> CursorIcon {
        match (&self.drag, self.tool) {
            (Some(Drag::Pan), _) => CursorIcon::Grabbing,
            (_, Tool::Hand) => CursorIcon::Grab,
            (_, Tool::Select) => {
                if badges.iter().any(|b| b.rect.contains(sp)) {
                    CursorIcon::PointingHand
                } else if let Some(handle) = self.handles(view).and_then(|h| h.at(sp, 7.0)) {
                    match handle {
                        Handle::Rotation => CursorIcon::Alias,
                        Handle::Resize(i) => {
                            [CursorIcon::ResizeNwSe, CursorIcon::ResizeVertical, CursorIcon::ResizeNeSw, CursorIcon::ResizeHorizontal]
                                [i % 4]
                        }
                    }
                } else if scene_at.and_then(|p| self.hit(p)).is_some() {
                    CursorIcon::Move
                } else {
                    CursorIcon::Default
                }
            }
            (_, Tool::Text) => CursorIcon::Text,
            _ => CursorIcon::Crosshair,
        }
    }

    pub(super) fn click(&mut self, p: (f64, f64), shift: bool) {
        match self.tool {
            Tool::Select => match self.hit(p) {
                Some(id) => {
                    let group = self.select_target(&id);
                    if shift {
                        if self.sel.contains(&id) {
                            self.sel.retain(|s| !group.contains(s));
                        } else {
                            self.sel.extend(group);
                        }
                    } else {
                        self.sel = group;
                    }
                }
                None => self.sel.clear(),
            },
            Tool::Text => {
                self.new_text(p);
                self.tool = Tool::Select;
            }
            Tool::Eraser => {
                if let Some(id) = self.hit(p) {
                    self.checkpoint();
                    if let Some(d) = &mut self.d {
                        d.erase(std::slice::from_ref(&id), &mut self.cx);
                    }
                    self.sel.retain(|s| *s != id);
                    self.touch();
                }
            }
            _ => {}
        }
    }

    fn double_click(&mut self, p: (f64, f64)) {
        if self.typing.is_some() {
            return;
        }
        match self.hit(p) {
            Some(id) => self.edit_text_of(&id),
            None => self.new_text(p),
        }
    }

    pub(super) fn keys(&mut self, ui: &egui::Ui, rect: Rect, at: Option<(f64, f64)>) {
        let events = ui.input(|i| i.events.clone());
        let at = at.unwrap_or_else(|| self.view(rect).to_scene(rect.center()));
        for e in events {
            match e {
                egui::Event::Copy | egui::Event::Cut => {
                    if let Some(t) = self.copy() {
                        ui.ctx().copy_text(t);
                        if matches!(e, egui::Event::Cut) {
                            self.delete_sel();
                        }
                    }
                }
                egui::Event::Paste(t) => self.paste(&t, at),
                egui::Event::Key { key, pressed: true, modifiers: m, .. } => {
                    let cmd = m.command;
                    match key {
                        Key::Delete | Key::Backspace => self.delete_sel(),
                        Key::Z if cmd && m.shift => self.redo(),
                        Key::Z if cmd => self.undo(),
                        Key::Y if cmd => self.redo(),
                        Key::A if cmd => self.select_all(),
                        Key::D if cmd => self.duplicate(),
                        Key::L if cmd && m.shift => self.toggle_lock(),
                        Key::CloseBracket if cmd => self.on_sel(|d, s, cx| d.reorder(s, Z::Forward, cx)),
                        Key::OpenBracket if cmd => self.on_sel(|d, s, cx| d.reorder(s, Z::Backward, cx)),
                        Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown if cmd && m.shift => {
                            let a = match key {
                                Key::ArrowLeft => Align::Left,
                                Key::ArrowRight => Align::Right,
                                Key::ArrowUp => Align::Top,
                                _ => Align::Bottom,
                            };
                            if self.sel.len() > 1 {
                                self.on_sel(|d, s, cx| d.align(s, a, cx));
                            }
                        }
                        Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown if !cmd => {
                            let step = if self.snap {
                                GRID
                            } else if m.shift {
                                5.0
                            } else {
                                1.0
                            };
                            let (dx, dy) = match key {
                                Key::ArrowLeft => (-step, 0.0),
                                Key::ArrowRight => (step, 0.0),
                                Key::ArrowUp => (0.0, -step),
                                _ => (0.0, step),
                            };
                            self.on_sel(|d, s, cx| d.translate(s, dx, dy, cx));
                        }
                        Key::Num0 if cmd => {
                            self.zoom_at(rect, rect.center(), 1.0);
                        }
                        Key::Num1 if m.shift && !cmd => self.fitted = false,
                        Key::Quote if cmd => self.grid = !self.grid,
                        Key::Escape => {
                            self.sel.clear();
                            self.tool = Tool::Select;
                        }
                        Key::Enter if self.sel.len() == 1 && !cmd => {
                            let id = self.sel[0].clone();
                            self.edit_text_of(&id);
                        }
                        k if !cmd && !m.alt && !m.shift => {
                            if let Some(t) = Tool::for_key(k) {
                                self.tool = t;
                                if t == Tool::Image {
                                    self.picker = Some(String::new());
                                }
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}
