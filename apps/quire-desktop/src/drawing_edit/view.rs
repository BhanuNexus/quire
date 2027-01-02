// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::Instant;

use egui::{Pos2, Rect, Vec2};
use quire_canvas::drawing;

use super::drag::rotate_around;
use super::paint::View;
use super::{DrawingEditor, GRID, MAX_ZOOM, MIN_ZOOM};

const HIT_REACH: f32 = 6.0;
const BINDING_REACH: f32 = 8.0;
const ROTATION_HANDLE_DISTANCE: f32 = 24.0;
const FIT_MARGIN: f32 = 60.0;

#[derive(Clone, Copy)]
pub(super) enum Handle {
    Resize(usize),
    Rotation,
}

pub(super) struct Handles {
    pub(super) resize: [Pos2; 8],
    pub(super) rotation: Pos2,
}

impl Handles {
    pub(super) fn at(&self, p: Pos2, reach: f32) -> Option<Handle> {
        let resize = self.resize.iter().position(|h| h.distance(p) < reach).map(Handle::Resize);
        resize.or_else(|| (self.rotation.distance(p) < reach).then_some(Handle::Rotation))
    }
}

impl DrawingEditor {
    pub(super) fn view(&self, rect: Rect) -> View {
        View { rect, offset: self.offset, zoom: self.zoom }
    }

    pub(super) fn fit(&mut self, rect: Rect) {
        let b = self.d.as_ref().and_then(|d| drawing::union_box(drawing::live(&d.state.elements)));
        let (x, y, w, h) = b.unwrap_or((-300.0, -200.0, 600.0, 400.0));
        let (w, h) = (w.max(1.0) as f32 + 2.0 * FIT_MARGIN, h.max(1.0) as f32 + 2.0 * FIT_MARGIN);
        self.zoom = (rect.width() / w).min(rect.height() / h).clamp(MIN_ZOOM, 1.0);
        let c = Vec2::new(x as f32 + w / 2.0 - FIT_MARGIN, y as f32 + h / 2.0 - FIT_MARGIN);
        self.offset = c - rect.size() / 2.0 / self.zoom;
        self.fitted = true;
        self.zoomed_at = Some(Instant::now());
    }

    pub(super) fn zoom_at(&mut self, rect: Rect, at: Pos2, z: f32) {
        let before = self.view(rect).to_scene(at);
        self.zoom = z.clamp(MIN_ZOOM, MAX_ZOOM);
        let after = self.view(rect).to_scene(at);
        self.offset += Vec2::new((before.0 - after.0) as f32, (before.1 - after.1) as f32);
        self.zoomed_at = Some(Instant::now());
    }

    pub(super) fn snapped(&self, p: (f64, f64)) -> (f64, f64) {
        if self.snap { ((p.0 / GRID).round() * GRID, (p.1 / GRID).round() * GRID) } else { p }
    }

    pub(super) fn hit(&self, p: (f64, f64)) -> Option<String> {
        let d = self.d.as_ref()?;
        let tol = f64::from(HIT_REACH / self.zoom);
        d.state
            .elements
            .iter()
            .rev()
            .filter(|e| e.bool("isDeleted") != Some(true))
            .find(|e| drawing::hit(e, p, tol))
            .and_then(|e| e.str("containerId").filter(|_| e.str("type") == Some("text")).or_else(|| e.str("id")))
            .map(str::to_string)
    }

    pub(super) fn select_target(&self, id: &str) -> Vec<String> {
        self.d.as_ref().map_or_else(|| vec![id.to_string()], |d| d.group_of(id))
    }

    pub(super) fn handles(&self, view: View) -> Option<Handles> {
        let [id] = self.sel.as_slice() else { return None };
        let e = self.d.as_ref()?.get(id)?;
        if e.bool("locked") == Some(true) {
            return None;
        }
        let kind = e.str("type").unwrap_or_default();
        let has_end_points_instead = matches!(kind, "arrow" | "line") && drawing::points(e).len() == 2;
        if has_end_points_instead {
            return None;
        }
        let (x, y, w, h) = drawing::bbox(e);
        let a = e.num("angle").unwrap_or(0.0);
        let c = (x + w / 2.0, y + h / 2.0);
        let rot = |p: (f64, f64)| view.to_screen(rotate_around(p, c, a));
        let pts = [
            (x, y),
            (x + w / 2.0, y),
            (x + w, y),
            (x + w, y + h / 2.0),
            (x + w, y + h),
            (x + w / 2.0, y + h),
            (x, y + h),
            (x, y + h / 2.0),
        ];
        let up = f64::from(ROTATION_HANDLE_DISTANCE / view.zoom);
        Some(Handles { resize: pts.map(rot), rotation: rot((x + w / 2.0, y - up)) })
    }

    pub(super) fn end_points(&self, view: View) -> Option<(String, [Pos2; 2])> {
        let [id] = self.sel.as_slice() else { return None };
        let e = self.d.as_ref()?.get(id)?;
        if !matches!(e.str("type"), Some("arrow" | "line")) || e.bool("locked") == Some(true) {
            return None;
        }
        let pts = drawing::points(e);
        let (ox, oy) = (e.num("x").unwrap_or(0.0), e.num("y").unwrap_or(0.0));
        (pts.len() == 2)
            .then(|| (id.clone(), [view.to_screen((ox + pts[0].0, oy + pts[0].1)), view.to_screen((ox + pts[1].0, oy + pts[1].1))]))
    }

    pub(super) fn bind_target(&self, p: (f64, f64), except: &str) -> Option<String> {
        let d = self.d.as_ref()?;
        let tol = f64::from(BINDING_REACH / self.zoom);
        d.state
            .elements
            .iter()
            .rev()
            .filter(|e| e.bool("isDeleted") != Some(true) && e.str("id") != Some(except))
            .filter(|e| matches!(e.str("type"), Some("rectangle" | "ellipse" | "diamond" | "image" | "text" | "frame")))
            .find(|e| {
                let (x, y, w, h) = drawing::aabb(e);
                p.0 >= x - tol && p.0 <= x + w + tol && p.1 >= y - tol && p.1 <= y + h + tol
            })
            .and_then(|e| e.str("id"))
            .map(str::to_string)
    }
}
