// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::time::Instant;

use egui::{Align2, CursorIcon, FontId, Id, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use quire_app::Workspace;
use quire_canvas::geom::{self, Side};
use quire_canvas::{Edge, Node, NodeKind};

use super::ink::{InkTool, Place};
use super::{CanvasSurface, Drag, Editing, GRID, MenuTarget, Mode, ink};
use crate::design::access::Access;
use crate::design::tokens::{font, radius, stroke};
use crate::panels::PanelOut;
use crate::theme::Palette;

const SIDE_HANDLE_REACH: f32 = 8.0;
const RESIZE_HANDLE_REACH: f32 = 9.0;
const EDGE_REACH: f32 = 8.0;

impl CanvasSurface {
    fn side_handle_at(&self, rect: Rect, n: &Node, p: Pos2) -> Option<Side> {
        let r = n.rect();
        Side::ALL.into_iter().find(|s| {
            let a = s.anchor(r);
            self.to_screen(rect, a).distance(p) <= SIDE_HANDLE_REACH
        })
    }

    fn handle_keys(&mut self, ui: &egui::Ui, rect: Rect, pointer: Option<Pos2>) {
        let events = ui.input(|i| i.events.clone());
        let mods = ui.input(|i| i.modifiers);
        let at = pointer.map_or_else(|| self.to_canvas(rect, rect.center()), |p| self.to_canvas(rect, p));
        for e in events {
            match e {
                egui::Event::Copy | egui::Event::Cut => {
                    if let Some(t) = self.copy_text() {
                        ui.ctx().copy_text(t);
                        if matches!(e, egui::Event::Cut) {
                            self.delete_selection();
                        }
                    }
                }
                egui::Event::Paste(t) => self.paste(&t, at),
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    let cmd = modifiers.command;
                    match key {
                        Key::Delete | Key::Backspace => self.delete_selection(),
                        Key::Z if cmd && !modifiers.shift => self.step_back(),
                        Key::Z if cmd && modifiers.shift => self.step_forward(),
                        Key::Y if cmd => self.step_forward(),
                        Key::A if cmd => self.sel = self.canvas.nodes.iter().map(|n| n.id.clone()).collect(),
                        Key::G if cmd => self.group_selection(),
                        Key::D if cmd => {
                            if let Some(t) = self.copy_text() {
                                let b = self
                                    .selected_indices()
                                    .iter()
                                    .map(|i| self.canvas.nodes[*i].rect())
                                    .reduce(geom::Rect::union)
                                    .unwrap_or_default();
                                self.paste(&t, (b.x + 30.0, b.y + 30.0));
                            }
                        }
                        Key::Num0 if cmd => self.fit(rect),
                        Key::Escape => {
                            self.sel.clear();
                            self.sel_edge = None;
                            self.mode = Mode::Select;
                        }
                        Key::Enter if self.sel.len() == 1 => {
                            let id = self.sel[0].clone();
                            self.start_editing(&id);
                        }
                        Key::V if !cmd => self.mode = Mode::Select,
                        Key::H if !cmd => self.mode = Mode::Hand,
                        Key::P if !cmd => self.mode = Mode::Ink(InkTool::Draw(quire_canvas::ink::Tool::Pen)),
                        Key::E if !cmd => self.mode = Mode::Ink(InkTool::Eraser),
                        Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown if !self.sel.is_empty() => {
                            let step = if mods.shift {
                                GRID * 5.0
                            } else if self.snap {
                                GRID
                            } else {
                                1.0
                            };
                            let (dx, dy) = match key {
                                Key::ArrowLeft => (-step, 0.0),
                                Key::ArrowRight => (step, 0.0),
                                Key::ArrowUp => (0.0, -step),
                                _ => (0.0, step),
                            };
                            self.checkpoint(&[]);
                            for id in self.sel.clone() {
                                if let Some(n) = self.canvas.node_mut(&id) {
                                    n.x += dx as i64;
                                    n.y += dy as i64;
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

    pub(super) fn canvas_area(&mut self, ui: &mut egui::Ui, ws: &mut Workspace, pal: &Palette) -> PanelOut {
        let mut out = PanelOut::default();
        let avail = ui.available_rect_before_wrap();
        let (rect, resp) = ui.allocate_exact_size(avail.size(), Sense::click_and_drag());
        let resp = resp.drawing_surface("Canvas");
        let focus_id = resp.id;
        if !self.fitted {
            self.fit(rect);
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, radius::SQUARE, pal.bg);
        if self.grid {
            self.paint_grid(&painter, rect, pal);
        }
        let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p));
        let space = ui.input(|i| i.key_down(Key::Space)) && self.editing.is_none();

        if let Some(p) = pointer
            && self.add.is_none()
        {
            let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
            if (zoom - 1.0).abs() > 1e-4 {
                self.zoom_at(rect, p, zoom);
            } else if scroll != Vec2::ZERO && self.editing.is_none() {
                self.offset -= scroll / self.zoom;
            }
        }

        self.paint_visible(ui, &painter, ws, rect, pal);

        let canvas_p = pointer.map(|p| self.to_canvas(rect, p));
        self.show_link_under_pointer(ui, rect, pointer);
        self.paint_side_handles(&painter, rect, canvas_p, pal);

        let mods = ui.input(|i| i.modifiers);
        if resp.clicked() || resp.drag_started() || resp.secondary_clicked() {
            resp.request_focus();
        }
        let middle = ui.input(|i| i.pointer.middle_down());
        if resp.drag_started()
            && let Some(p) = ui.input(|i| i.pointer.press_origin()).or_else(|| resp.interact_pointer_pos())
        {
            if self.editing.is_some() {
                self.finish_editing();
            }
            let cp = self.to_canvas(rect, p);
            self.drag = if middle || space || self.mode == Mode::Hand {
                Some(Drag::Pan)
            } else if let Mode::Ink(tool) = self.mode {
                self.begin_ink(ws, tool, cp, ink::pressure(ui))
            } else {
                Some(self.begin_select_drag(rect, p, cp, mods.shift))
            };
        }
        if resp.dragged()
            && let Some(p) = resp.interact_pointer_pos()
        {
            self.continue_drag(ui, rect, p, resp.drag_delta());
        }
        if resp.drag_stopped() {
            self.end_drag();
        }
        if resp.double_clicked()
            && let Some(cp) = canvas_p
            && self.mode == Mode::Select
        {
            out.jumped |= self.double_click(ws, ui.ctx(), cp);
        } else if resp.clicked()
            && self.mode == Mode::Select
            && !mods.shift
            && !mods.command
            && let Some(url) = pointer.and_then(|p| self.link_at(rect, p))
        {
            self.finish_editing();
            out.jumped |= Self::follow_link(ws, ui.ctx(), &url);
        } else if resp.clicked()
            && let Some(cp) = canvas_p
            && self.mode == Mode::Select
        {
            self.click(cp, mods.shift || mods.command);
        }
        if resp.secondary_clicked()
            && let Some(cp) = canvas_p
        {
            self.aim_context_menu(cp);
        }
        let mut menu_open = false;
        resp.context_menu(|ui| {
            menu_open = true;
            self.context_menu(ui, ws, &mut out);
        });
        if !menu_open {
            self.menu_at = None;
        }

        self.paint_drag(&painter, rect, pointer, pal);
        if self.canvas.nodes.is_empty() && self.editing.is_none() {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Double-click to add a card · drag from a card's side to connect · P to draw",
                FontId::proportional(font::LEAD),
                pal.muted,
            );
        }
        if let Some(p) = pointer {
            ui.ctx().set_cursor_icon(self.cursor_at(rect, p, space));
        }

        self.editor(ui, rect, pal);
        let focused = ui.memory(|m| m.has_focus(focus_id)) || (pointer.is_some() && ui.memory(|m| m.focused().is_none()));
        if focused && self.editing.is_none() && self.add.is_none() {
            self.handle_keys(ui, rect, pointer);
        }
        out
    }

    fn paint_visible(&mut self, ui: &egui::Ui, painter: &egui::Painter, ws: &Workspace, rect: Rect, pal: &Palette) {
        let view = {
            let a = self.to_canvas(rect, rect.min);
            let b = self.to_canvas(rect, rect.max);
            geom::Rect::from_corners(a, b).expand(40.0)
        };
        let visible: Vec<usize> = (0..self.canvas.nodes.len()).filter(|i| view.intersects(self.canvas.nodes[*i].rect())).collect();

        let (groups, cards): (Vec<usize>, Vec<usize>) = visible.iter().partition(|i| self.canvas.nodes[**i].kind == "group");
        for i in groups {
            self.paint_node(ui, painter, ws, rect, i, pal);
        }
        let mut rects: HashMap<&str, geom::Rect> = HashMap::new();
        if !self.canvas.edges.is_empty() {
            for n in &self.canvas.nodes {
                rects.entry(&n.id).or_insert_with(|| n.rect());
            }
        }
        for e in &self.canvas.edges {
            let (Some(a), Some(b)) = (rects.get(e.from_node.as_str()), rects.get(e.to_node.as_str())) else { continue };
            if view.intersects(a.union(*b)) {
                self.paint_edge(painter, rect, e, (*a, *b), pal);
            }
        }
        for i in cards {
            self.paint_node(ui, painter, ws, rect, i, pal);
        }
    }

    fn show_link_under_pointer(&self, ui: &egui::Ui, rect: Rect, pointer: Option<Pos2>) {
        if let Some(p) = pointer
            && let Some(url) = self.link_to_follow(rect, p)
        {
            let shown = quire_app::markdown::render::parse_note_url(&url).map_or_else(
                || url.clone(),
                |(t, h)| match h {
                    Some(h) => format!("{t} › {h}"),
                    None => t,
                },
            );
            egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), Id::unique("quire-card-link"), egui::PopupAnchor::Pointer)
                .show(|ui| ui.label(format!("Open {shown}")));
        }
    }

    fn link_to_follow(&self, rect: Rect, pointer: Pos2) -> Option<String> {
        if self.mode == Mode::Select && self.drag.is_none() { self.link_at(rect, pointer) } else { None }
    }

    fn paint_side_handles(&self, painter: &egui::Painter, rect: Rect, canvas_p: Option<(f32, f32)>, pal: &Palette) {
        let hovered_node = canvas_p.and_then(|p| geom::node_at(&self.canvas, p, false));
        if self.mode == Mode::Select
            && self.drag.is_none()
            && self.editing.is_none()
            && let Some(i) = hovered_node.or_else(|| self.sel.first().and_then(|id| self.canvas.node_index(id)))
            && self.canvas.nodes[i].kind != "group"
        {
            let r = self.canvas.nodes[i].rect();
            for s in Side::ALL {
                let p = self.to_screen(rect, s.anchor(r));
                painter.circle_filled(p, 5.0, pal.bg);
                painter.circle_stroke(p, 5.0, Stroke::new(stroke::REGULAR, pal.accent));
            }
        }
    }

    fn paint_drag(&self, painter: &egui::Painter, rect: Rect, pointer: Option<Pos2>, pal: &Palette) {
        match &self.drag {
            Some(Drag::Marquee { start, .. }) => {
                if let Some(p) = pointer {
                    let a = self.to_screen(rect, *start);
                    let r = Rect::from_two_pos(a, p);
                    painter.rect_filled(r, radius::MARK, pal.selection.gamma_multiply(0.35));
                    painter.rect_stroke(r, radius::MARK, Stroke::new(stroke::HAIRLINE, pal.accent), StrokeKind::Inside);
                }
            }
            Some(Drag::Connect { from, side, to }) => {
                if let Some(n) = self.canvas.node(from) {
                    let target = geom::node_at(&self.canvas, *to, false).map(|i| self.canvas.nodes[i].rect());
                    let c = match target {
                        Some(t) => geom::curve(n.rect(), Some(*side), t, None),
                        None => geom::curve(n.rect(), Some(*side), geom::Rect::new(to.0, to.1, 0.0, 0.0), None),
                    };
                    let pts: Vec<Pos2> = geom::flatten(&c, 24).into_iter().map(|p| self.to_screen(rect, p)).collect();
                    painter.add(egui::Shape::line(pts, Stroke::new(stroke::STRONG, pal.accent)));
                }
            }
            Some(Drag::Ink { node, gesture, .. }) if self.canvas.node(node).is_some_and(Self::is_new_sketch) => {
                let n = self.canvas.node(node).cloned();
                if let Some(n) = n {
                    gesture.paint(painter, Place { origin: self.to_screen(rect, (n.x as f32, n.y as f32)), scale: self.zoom }, pal);
                }
            }
            _ => {}
        }
    }

    fn is_over_resize_handle(&self, rect: Rect, p: Pos2) -> bool {
        self.sel.len() == 1
            && self
                .canvas
                .node(&self.sel[0])
                .is_some_and(|n| self.screen_rect(rect, n.rect()).right_bottom().distance(p) < RESIZE_HANDLE_REACH)
    }

    fn cursor_at(&self, rect: Rect, pointer: Pos2, space: bool) -> CursorIcon {
        match (&self.drag, self.mode) {
            (Some(Drag::Pan), _) => CursorIcon::Grabbing,
            (_, Mode::Hand) => CursorIcon::Grab,
            _ if space => CursorIcon::Grab,
            (_, Mode::Ink(_)) => CursorIcon::Crosshair,
            (Some(Drag::Move { .. }), _) => CursorIcon::Move,
            _ if self.is_over_resize_handle(rect, pointer) => CursorIcon::ResizeNwSe,
            _ if self.link_to_follow(rect, pointer).is_some() => CursorIcon::PointingHand,
            _ => CursorIcon::Default,
        }
    }

    fn double_click(&mut self, ws: &mut Workspace, ctx: &egui::Context, cp: (f32, f32)) -> bool {
        let hit = geom::node_at(&self.canvas, cp, false).filter(|i| {
            let n = &self.canvas.nodes[*i];
            n.kind != "group" || !n.rect().contains(cp)
        });
        match hit {
            Some(i) => {
                let id = self.canvas.nodes[i].id.clone();
                match self.canvas.nodes[i].node_kind() {
                    NodeKind::Text | NodeKind::Group => self.start_editing(&id),
                    _ => return self.open_card(ws, ctx, &id),
                }
            }
            None => match geom::edge_at(&self.canvas, cp, EDGE_REACH / self.zoom) {
                Some(e) => {
                    let id = self.canvas.edges[e].id.clone();
                    let buf = self.canvas.edges[e].label.clone().unwrap_or_default();
                    self.sel_edge = Some(id.clone());
                    self.editing = Some(Editing::EdgeLabel { id, buf });
                }
                None => self.add_text_card(cp),
            },
        }
        false
    }

    fn click(&mut self, cp: (f32, f32), add_to_selection: bool) {
        self.finish_editing();
        if let Some(i) = geom::node_at(&self.canvas, cp, false) {
            let id = self.canvas.nodes[i].id.clone();
            self.sel_edge = None;
            if add_to_selection {
                if let Some(k) = self.sel.iter().position(|s| *s == id) {
                    self.sel.remove(k);
                } else {
                    self.sel.push(id);
                }
            } else {
                self.sel = vec![id];
            }
        } else {
            self.sel.clear();
            self.sel_edge = geom::edge_at(&self.canvas, cp, EDGE_REACH / self.zoom).map(|e| self.canvas.edges[e].id.clone());
        }
    }

    fn aim_context_menu(&mut self, cp: (f32, f32)) {
        let node = geom::node_at(&self.canvas, cp, true).map(|i| self.canvas.nodes[i].id.clone());
        let edge = if node.is_none() {
            geom::edge_at(&self.canvas, cp, EDGE_REACH / self.zoom).map(|e| self.canvas.edges[e].id.clone())
        } else {
            None
        };
        if let Some(n) = &node
            && !self.sel.contains(n)
        {
            self.sel = vec![n.clone()];
        }
        if edge.is_some() {
            self.sel_edge.clone_from(&edge);
        }
        self.menu_at = Some(MenuTarget { at: cp, node, edge });
    }

    fn begin_select_drag(&mut self, rect: Rect, p: Pos2, cp: (f32, f32), shift: bool) -> Drag {
        if self.is_over_resize_handle(rect, p)
            && let Some(n) = self.canvas.node(&self.sel[0])
        {
            let aspect = Self::is_sketch(n).then(|| n.height as f32 / n.width.max(1) as f32);
            let d = Drag::Resize { id: n.id.clone(), start: n.rect(), aspect };
            self.checkpoint(&[]);
            return d;
        }
        let candidates: Vec<usize> =
            geom::node_at(&self.canvas, cp, false).into_iter().chain(self.sel.first().and_then(|id| self.canvas.node_index(id))).collect();
        for i in candidates {
            let n = &self.canvas.nodes[i];
            if n.kind != "group"
                && let Some(side) = self.side_handle_at(rect, n, p)
            {
                return Drag::Connect { from: n.id.clone(), side, to: cp };
            }
        }
        if let Some(i) = geom::node_at(&self.canvas, cp, false) {
            let id = self.canvas.nodes[i].id.clone();
            if !self.sel.contains(&id) {
                if shift {
                    self.sel.push(id);
                } else {
                    self.sel = vec![id];
                }
            }
            self.sel_edge = None;
            let mut moving: Vec<String> = self.sel.clone();
            for g in self.selected_indices() {
                if self.canvas.nodes[g].kind == "group" {
                    for m in geom::group_members(&self.canvas, g) {
                        let mid = self.canvas.nodes[m].id.clone();
                        if !moving.contains(&mid) {
                            moving.push(mid);
                        }
                    }
                }
            }
            let origins = moving.iter().filter_map(|id| self.canvas.node(id).map(|n| (id.clone(), n.x, n.y))).collect();
            Drag::Move { start: cp, origins, moved: false }
        } else {
            if !shift {
                self.sel.clear();
            }
            self.sel_edge = None;
            Drag::Marquee { start: cp, additive: shift }
        }
    }

    fn continue_drag(&mut self, ui: &egui::Ui, rect: Rect, p: Pos2, delta: Vec2) {
        let cp = self.to_canvas(rect, p);
        let snap = self.snap;
        match self.drag.take() {
            Some(Drag::Pan) => {
                self.offset -= delta / self.zoom;
                self.drag = Some(Drag::Pan);
            }
            Some(Drag::Move { start, origins, moved }) => {
                if !moved {
                    self.checkpoint(&[]);
                }
                let (dx, dy) = (cp.0 - start.0, cp.1 - start.1);
                let (snapped_dx, snapped_dy) = origins.first().map_or((dx, dy), |(_, x, y)| {
                    let nx = if snap { geom::snap(*x as f32 + dx, GRID) } else { *x as f32 + dx };
                    let ny = if snap { geom::snap(*y as f32 + dy, GRID) } else { *y as f32 + dy };
                    (nx - *x as f32, ny - *y as f32)
                });
                for (id, x, y) in &origins {
                    if let Some(n) = self.canvas.node_mut(id) {
                        n.x = x + snapped_dx.round() as i64;
                        n.y = y + snapped_dy.round() as i64;
                    }
                }
                self.touch();
                self.drag = Some(Drag::Move { start, origins, moved: true });
            }
            Some(Drag::Resize { id, start, aspect }) => {
                let mut w = (cp.0 - start.x).max(40.0);
                let mut h = (cp.1 - start.y).max(30.0);
                if snap {
                    w = geom::snap(start.x + w, GRID) - start.x;
                    h = geom::snap(start.y + h, GRID) - start.y;
                }
                if let Some(a) = aspect {
                    h = w * a;
                }
                if let Some(n) = self.canvas.node_mut(&id) {
                    n.set_rect(geom::Rect::new(start.x, start.y, w.max(20.0), h.max(20.0)));
                }
                self.galleys.remove(&id);
                self.touch();
                self.drag = Some(Drag::Resize { id, start, aspect });
            }
            Some(Drag::Marquee { start, additive }) => {
                let hits = geom::nodes_in(&self.canvas, geom::Rect::from_corners(start, cp));
                let ids: Vec<String> = hits.into_iter().map(|i| self.canvas.nodes[i].id.clone()).collect();
                if additive {
                    for id in ids {
                        if !self.sel.contains(&id) {
                            self.sel.push(id);
                        }
                    }
                } else {
                    self.sel = ids;
                }
                self.drag = Some(Drag::Marquee { start, additive });
            }
            Some(Drag::Connect { from, side, .. }) => self.drag = Some(Drag::Connect { from, side, to: cp }),
            Some(Drag::Ink { node, sketch, mut gesture }) => {
                if let Some(n) = self.canvas.node(&node).cloned()
                    && let Some(e) = self.sketches.get_mut(&sketch)
                {
                    let scale = Self::drawing_scale(&n, &e.sketch);
                    let sp = ((cp.0 - n.x as f32) / scale, (cp.1 - n.y as f32) / scale);
                    gesture.push(sp, ink::pressure(ui));
                    if gesture.tool == InkTool::Eraser && ink::erase(&mut e.sketch, sp, gesture.size / 2.0) {
                        e.dirty = true;
                        self.dirty = true;
                        self.last_edit = Instant::now();
                    }
                }
                self.drag = Some(Drag::Ink { node, sketch, gesture });
            }
            None => {}
        }
    }

    pub(super) fn end_drag(&mut self) {
        match self.drag.take() {
            Some(Drag::Connect { from, side, to }) => {
                if let Some(i) = geom::node_at(&self.canvas, to, false).filter(|i| self.canvas.nodes[*i].id != from) {
                    let target = self.canvas.nodes[i].clone();
                    let to_side = Side::ALL
                        .into_iter()
                        .min_by(|a, b| {
                            let d = |s: Side| {
                                let q = s.anchor(target.rect());
                                (q.0 - to.0).hypot(q.1 - to.1)
                            };
                            d(*a).total_cmp(&d(*b))
                        })
                        .unwrap_or(Side::Left);
                    self.checkpoint(&[]);
                    let id = self.new_id();
                    let mut e = Edge::new(id, from, target.id);
                    e.from_side = Some(side.name().into());
                    e.to_side = Some(to_side.name().into());
                    self.canvas.edges.push(e);
                } else if geom::node_at(&self.canvas, to, false).is_none() {
                    self.checkpoint(&[]);
                    let id = self.new_id();
                    let mut n = Node::new(&id, NodeKind::Text, (to.0 - 125.0) as i64, (to.1 - 30.0) as i64, 250, 60);
                    n.text = Some(String::new());
                    self.canvas.nodes.push(n);
                    let eid = self.new_id();
                    let mut e = Edge::new(eid, from, id.clone());
                    e.from_side = Some(side.name().into());
                    self.canvas.edges.push(e);
                    self.sel = vec![id.clone()];
                    self.editing = Some(Editing::Text { id, buf: String::new(), fresh: false });
                }
            }
            Some(Drag::Ink { node, sketch, gesture }) => {
                let scale = self
                    .canvas
                    .node(&node)
                    .and_then(|n| self.sketches.get(&sketch).map(|e| Self::drawing_scale(n, &e.sketch)))
                    .unwrap_or(1.0);
                if let Some(item) = gesture.finish(0.5 / (self.zoom * scale)) {
                    if let Some(e) = self.sketches.get_mut(&sketch) {
                        e.sketch.items.push(item);
                        e.dirty = true;
                    }
                    self.fit_sketch(&node, &sketch);
                    self.touch();
                } else if gesture.tool != InkTool::Eraser {
                    if self.sketches.get(&sketch).is_some_and(|e| e.sketch.items.is_empty()) {
                        self.canvas.remove_node(&node);
                        self.sketches.remove(&sketch);
                        self.undo.pop();
                        self.active_sketch = None;
                    }
                } else {
                    self.fit_sketch(&node, &sketch);
                }
            }
            Some(Drag::Pan | Drag::Marquee { .. } | Drag::Move { .. } | Drag::Resize { .. }) | None => {}
        }
    }
}
