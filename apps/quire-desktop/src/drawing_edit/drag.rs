// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{Pos2, Vec2};
use quire_canvas::drawing;
use quire_canvas::ojson::Json;

use super::paint::View;
use super::tool::Tool;
use super::view::Handles;
use super::{Drag, DrawingEditor};

const HANDLE_REACH: f32 = 8.0;
const ANGLE_STEP: f64 = std::f64::consts::PI / 12.0;
const LEAST_PEN_MOVE: f64 = 1.5;
const SMALLEST_DRAWN: f64 = 3.0;

impl DrawingEditor {
    pub(super) fn start_select_drag(&mut self, view: View, sp: Pos2, p: (f64, f64), shift: bool, alt: bool) {
        if let Some(Handles { resize, rotation }) = self.handles(view) {
            let id = self.sel[0].clone();
            let e = self.d.as_ref().and_then(|d| d.get(&id)).cloned();
            if let Some(e) = e {
                if rotation.distance(sp) < HANDLE_REACH {
                    let c = drawing::center(&e);
                    self.checkpoint();
                    self.drag = Some(Drag::Rotate { ids: vec![id], center: c, last: (p.1 - c.1).atan2(p.0 - c.0) });
                    return;
                }
                if let Some(h) = resize.iter().position(|h| h.distance(sp) < HANDLE_REACH) {
                    let b = drawing::bbox(&e);
                    self.checkpoint();
                    self.drag =
                        Some(Drag::Resize { id, handle: h, start: b, angle: e.num("angle").unwrap_or(0.0), aspect: b.2 / b.3.max(1e-6) });
                    return;
                }
            }
        }
        if let Some((id, ends)) = self.end_points(view)
            && let Some(i) = ends.iter().position(|e| e.distance(sp) < HANDLE_REACH)
        {
            self.checkpoint();
            self.drag = Some(Drag::Point { id, index: i });
            return;
        }
        match self.hit(p) {
            Some(id) => {
                let group = self.select_target(&id);
                if !self.sel.contains(&id) {
                    if shift {
                        self.sel.extend(group);
                    } else {
                        self.sel = group;
                    }
                }
                self.checkpoint();
                if alt {
                    let sel = self.unlocked_sel();
                    if let Some(d) = &mut self.d {
                        self.sel = d.duplicate(&sel, 0.0, 0.0, &mut self.cx);
                    }
                }
                self.drag = Some(Drag::Move { last: p, moved: false, dup: alt });
            }
            None => self.drag = Some(Drag::Marquee { start: p, now: p, additive: shift }),
        }
    }

    pub(super) fn start_create(&mut self, kind: &str, p: (f64, f64)) {
        self.checkpoint();
        let p = if kind == "freedraw" { p } else { self.snapped(p) };
        let Some(d) = &mut self.d else { return };
        let e = d.new_element(kind, p.0, p.1, &self.style, &mut self.cx);
        let id = d.add(e, &mut self.cx);
        self.sel = vec![id.clone()];
        self.drag = Some(Drag::Create { id, start: p });
    }

    pub(super) fn continue_drag(&mut self, drag: Drag, p: (f64, f64), pointer_delta: Vec2, shift: bool) {
        match drag {
            Drag::Pan => {
                self.offset -= pointer_delta / self.zoom;
            }
            Drag::Move { last, moved, dup } => {
                let (mut dx, mut dy) = (p.0 - last.0, p.1 - last.1);
                if self.snap {
                    let corner = self
                        .d
                        .as_ref()
                        .and_then(|d| drawing::union_box(self.sel.iter().filter_map(|id| d.get(id))))
                        .map_or_default(|b| (b.0, b.1));
                    let target = self.snapped((corner.0 + dx, corner.1 + dy));
                    (dx, dy) = (target.0 - corner.0, target.1 - corner.1);
                }
                if dx == 0.0 && dy == 0.0 {
                    return;
                }
                let sel = self.unlocked_sel();
                if let Some(d) = &mut self.d {
                    d.translate(&sel, dx, dy, &mut self.cx);
                }
                self.drag = Some(Drag::Move { last: (last.0 + dx, last.1 + dy), moved: moved || dx != 0.0 || dy != 0.0, dup });
                self.touch();
            }
            Drag::Resize { id, handle, start, angle, aspect } => {
                let (x, y, w, h) = start;
                let c0 = (x + w / 2.0, y + h / 2.0);
                let q = rotate_around(p, c0, -angle);
                let q = self.snapped(q);
                let (mut x0, mut y0, mut x1, mut y1) = (x, y, x + w, y + h);
                match handle {
                    0 => (x0, y0) = q,
                    1 => y0 = q.1,
                    2 => (x1, y0) = q,
                    3 => x1 = q.0,
                    4 => (x1, y1) = q,
                    5 => y1 = q.1,
                    6 => (x0, y1) = q,
                    _ => x0 = q.0,
                }
                let is_text = self.d.as_ref().and_then(|d| d.get(&id)).is_some_and(|e| e.str("type") == Some("text"));
                if (shift || is_text) && handle % 2 == 0 {
                    let (nw, nh) = ((x1 - x0).abs(), (y1 - y0).abs());
                    let (nw, nh) = if nw / aspect > nh { (nw, nw / aspect) } else { (nh * aspect, nh) };
                    match handle {
                        0 => (x0, y0) = (x1 - nw, y1 - nh),
                        2 => (x1, y0) = (x0 + nw, y1 - nh),
                        4 => (x1, y1) = (x0 + nw, y0 + nh),
                        _ => (x0, y1) = (x1 - nw, y0 + nh),
                    }
                }
                let (nx0, nx1) = (x0.min(x1), x0.max(x1));
                let (ny0, ny1) = (y0.min(y1), y0.max(y1));
                let (nw, nh) = ((nx1 - nx0).max(1.0), (ny1 - ny0).max(1.0));
                let cl = rotate_around((nx0 + nw / 2.0, ny0 + nh / 2.0), c0, angle);
                if let Some(d) = &mut self.d {
                    d.resize(&id, (cl.0 - nw / 2.0, cl.1 - nh / 2.0, nw, nh), &mut self.cx);
                }
                self.touch();
            }
            Drag::Rotate { ids, center, last } => {
                let a = (p.1 - center.1).atan2(p.0 - center.0);
                let mut delta = a - last;
                if shift {
                    let cur = self.d.as_ref().and_then(|d| d.get(&ids[0])).and_then(|e| e.num("angle")).unwrap_or(0.0);
                    let target = ((cur + delta) / ANGLE_STEP).round() * ANGLE_STEP;
                    delta = target - cur;
                    if delta.abs() < 1e-9 {
                        return;
                    }
                }
                if let Some(d) = &mut self.d {
                    d.rotate(&ids, delta, center, &mut self.cx);
                }
                self.drag = Some(Drag::Rotate { ids, center, last: last + delta });
                self.touch();
            }
            Drag::Marquee { start, additive, .. } => self.drag = Some(Drag::Marquee { start, now: p, additive }),
            Drag::Create { id, start } => {
                let snapped = self.snapped(p);
                let zoom = f64::from(self.zoom);
                let Some(d) = &mut self.d else { return };
                let kind = d.get(&id).and_then(|e| e.str("type")).unwrap_or_default().to_string();
                match kind.as_str() {
                    "freedraw" => {
                        let Some(e) = d.get(&id) else { return };
                        let mut pts = drawing::points(e);
                        let (ox, oy) = (e.num("x").unwrap_or(0.0), e.num("y").unwrap_or(0.0));
                        let rel = (p.0 - ox, p.1 - oy);
                        if pts.last().is_none_or(|l| (l.0 - rel.0).hypot(l.1 - rel.1) * zoom >= LEAST_PEN_MOVE) {
                            pts.push(rel);
                            d.edit(&id, &mut self.cx, |o| drawing::set_points(o, &pts));
                        }
                    }
                    "arrow" | "line" => {
                        let mut q = snapped;
                        if shift {
                            let (dx, dy) = (q.0 - start.0, q.1 - start.1);
                            let a = (dy.atan2(dx) / ANGLE_STEP).round() * ANGLE_STEP;
                            let len = dx.hypot(dy);
                            q = (start.0 + len * a.cos(), start.1 + len * a.sin());
                        }
                        let rel = [(0.0, 0.0), (q.0 - start.0, q.1 - start.1)];
                        d.edit(&id, &mut self.cx, |o| drawing::set_points(o, &rel));
                    }
                    _ => {
                        let q = snapped;
                        let (mut w, mut h) = (q.0 - start.0, q.1 - start.1);
                        if shift {
                            let m = w.abs().max(h.abs());
                            (w, h) = (m * w.signum(), m * h.signum());
                        }
                        let (x, y) = (start.0.min(start.0 + w), start.1.min(start.1 + h));
                        d.edit(&id, &mut self.cx, |o| {
                            o.set_num("x", x);
                            o.set_num("y", y);
                            o.set_num("width", w.abs());
                            o.set_num("height", h.abs());
                        });
                    }
                }
                self.touch();
            }
            Drag::Point { id, index } => {
                let q = self.snapped(p);
                let Some(d) = &mut self.d else { return };
                let Some(e) = d.get(&id) else { return };
                let (ox, oy) = (e.num("x").unwrap_or(0.0), e.num("y").unwrap_or(0.0));
                let mut abs: Vec<(f64, f64)> = drawing::points(e).into_iter().map(|(a, b)| (ox + a, oy + b)).collect();
                if index < abs.len() {
                    abs[index] = q;
                }
                let (nx, ny) = abs[0];
                let rel: Vec<(f64, f64)> = abs.iter().map(|(a, b)| (a - nx, b - ny)).collect();
                d.edit(&id, &mut self.cx, |o| {
                    o.set_num("x", nx);
                    o.set_num("y", ny);
                    drawing::set_points(o, &rel);
                });
                self.touch();
            }
            Drag::Erase { mut hits } => {
                if let Some(id) = self.hit(p)
                    && !hits.contains(&id)
                {
                    hits.push(id);
                }
                self.drag = Some(Drag::Erase { hits });
            }
        }
    }

    pub(super) fn end_drag(&mut self, p: (f64, f64)) {
        let Some(drag) = self.drag.take() else { return };
        match drag {
            Drag::Move { moved: false, dup: false, .. } => {
                if let Some(d) = &mut self.d {
                    self.hist.cancel(&mut d.state);
                }
            }
            Drag::Marquee { start, now, additive } => {
                let (x0, y0, x1, y1) = (start.0.min(now.0), start.1.min(now.1), start.0.max(now.0), start.1.max(now.1));
                let Some(d) = &self.d else { return };
                let inside: Vec<String> = drawing::live(&d.state.elements)
                    .filter(|e| e.get("containerId").is_none_or(Json::is_null))
                    .filter(|e| {
                        let (x, y, w, h) = drawing::aabb(e);
                        x >= x0 && y >= y0 && x + w <= x1 && y + h <= y1
                    })
                    .filter_map(|e| e.str("id").map(str::to_string))
                    .collect();
                let mut sel: Vec<String> = if additive { self.sel.clone() } else { Vec::new() };
                for id in inside {
                    for g in d.group_of(&id) {
                        if !sel.contains(&g) {
                            sel.push(g);
                        }
                    }
                }
                self.sel = sel;
            }
            Drag::Create { id, .. } => {
                let Some(d) = &mut self.d else { return };
                let Some(e) = d.get(&id) else { return };
                let (_, _, w, h) = drawing::bbox(e);
                let kind = e.str("type").unwrap_or_default().to_string();
                if w.hypot(h) * f64::from(self.zoom) < SMALLEST_DRAWN {
                    self.hist.cancel(&mut d.state);
                    self.sel.clear();
                    return;
                }
                if kind == "arrow" {
                    let pts = drawing::points(e);
                    let (ox, oy) = (e.num("x").unwrap_or(0.0), e.num("y").unwrap_or(0.0));
                    let ends = [(ox + pts[0].0, oy + pts[0].1), p];
                    for (i, at) in ends.into_iter().enumerate() {
                        if let Some(t) = self.bind_target(at, &id)
                            && let Some(d) = &mut self.d
                        {
                            d.bind(&id, i == 0, &t, &mut self.cx);
                        }
                    }
                }
                self.tool = Tool::Select;
                self.touch();
            }
            Drag::Point { id, index } => {
                let is_arrow = self.d.as_ref().and_then(|d| d.get(&id)).is_some_and(|e| e.str("type") == Some("arrow"));
                if is_arrow && let Some(t) = self.bind_target(p, &id) {
                    if let Some(d) = &mut self.d {
                        d.bind(&id, index == 0, &t, &mut self.cx);
                    }
                } else if is_arrow && let Some(d) = &mut self.d {
                    let key = if index == 0 { "startBinding" } else { "endBinding" };
                    let bound = d.get(&id).and_then(|e| e.obj(key)).is_some();
                    if bound {
                        d.edit(&id, &mut self.cx, |o| o.set(key, Json::Null));
                    }
                }
                self.touch();
            }
            Drag::Erase { hits } => {
                if !hits.is_empty() {
                    self.checkpoint();
                    if let Some(d) = &mut self.d {
                        d.erase(&hits, &mut self.cx);
                    }
                    self.sel.retain(|s| !hits.contains(s));
                    self.touch();
                }
            }
            Drag::Pan | Drag::Move { .. } | Drag::Resize { .. } | Drag::Rotate { .. } => {}
        }
    }
}

pub(super) fn rotate_around(p: (f64, f64), c: (f64, f64), a: f64) -> (f64, f64) {
    if a == 0.0 {
        return p;
    }
    let (s, co) = a.sin_cos();
    let (dx, dy) = (p.0 - c.0, p.1 - c.1);
    (c.0 + dx * co - dy * s, c.1 + dx * s + dy * co)
}
