// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{Pos2, Rect, Vec2};
use quire_canvas::geom;

use super::{CanvasSurface, GRID, MAX_ZOOM, MIN_ZOOM};

impl CanvasSurface {
    pub(super) fn to_screen(&self, rect: Rect, p: (f32, f32)) -> Pos2 {
        rect.min + (Vec2::new(p.0, p.1) - self.offset) * self.zoom
    }

    pub(super) fn to_canvas(&self, rect: Rect, s: Pos2) -> (f32, f32) {
        let v = self.offset + (s - rect.min) / self.zoom;
        (v.x, v.y)
    }

    pub(super) fn screen_rect(&self, rect: Rect, r: geom::Rect) -> Rect {
        Rect::from_min_size(self.to_screen(rect, (r.x, r.y)), Vec2::new(r.w, r.h) * self.zoom)
    }

    pub(super) fn fit(&mut self, rect: Rect) {
        let b = self.canvas.bounds().unwrap_or(geom::Rect::new(-200.0, -150.0, 400.0, 300.0)).expand(60.0);
        self.zoom = (rect.width() / b.w).min(rect.height() / b.h).clamp(MIN_ZOOM, 1.0);
        let c = b.center();
        self.offset = Vec2::new(c.0, c.1) - rect.size() / 2.0 / self.zoom;
        self.fitted = true;
    }

    pub(super) fn zoom_at(&mut self, rect: Rect, at: Pos2, factor: f32) {
        let before = self.to_canvas(rect, at);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let after = self.to_canvas(rect, at);
        self.offset += Vec2::new(before.0 - after.0, before.1 - after.1);
    }

    pub(super) fn snapped(&self, v: f32) -> f32 {
        if self.snap { geom::snap(v, GRID) } else { v }
    }
}
