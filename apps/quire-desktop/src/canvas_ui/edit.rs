// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::time::Instant;

use egui::{FontId, Id, Key, Rect, Stroke, StrokeKind, Vec2};
use quire_app::vault::NotePath;
use quire_canvas::geom::{self, Align};
use quire_canvas::{Canvas, Edge, Node, NodeKind};

use super::{CanvasSurface, Editing, Snapshot};
use crate::design::access::Access;
use crate::design::tokens::{radius, stroke};
use crate::theme::Palette;

const UNDO_STEPS: usize = 200;

impl CanvasSurface {
    pub(super) fn checkpoint(&mut self, sketches: &[NotePath]) {
        let sk = sketches.iter().filter_map(|p| self.sketches.get(p).map(|e| (p.clone(), e.sketch.clone()))).collect();
        self.undo.push(Snapshot { canvas: self.canvas.clone(), sketches: sk });
        if self.undo.len() > UNDO_STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.touch();
    }

    pub(super) fn touch(&mut self) {
        self.dirty = true;
        self.last_edit = Instant::now();
    }

    pub(super) fn step_back(&mut self) {
        let Some(snap) = self.undo.pop() else { return };
        let replaced = self.restore(snap);
        self.redo.push(replaced);
    }

    pub(super) fn step_forward(&mut self) {
        let Some(snap) = self.redo.pop() else { return };
        let replaced = self.restore(snap);
        self.undo.push(replaced);
    }

    fn restore(&mut self, snap: Snapshot) -> Snapshot {
        let replaced = Snapshot {
            canvas: self.canvas.clone(),
            sketches: snap.sketches.iter().filter_map(|(p, _)| self.sketches.get(p).map(|e| (p.clone(), e.sketch.clone()))).collect(),
        };
        self.canvas = snap.canvas;
        for (p, s) in snap.sketches {
            if let Some(e) = self.sketches.get_mut(&p) {
                e.sketch = s;
                e.dirty = true;
            }
        }
        self.sel.retain(|id| self.canvas.node(id).is_some());
        self.galleys.clear();
        self.touch();
        replaced
    }

    pub(super) fn new_id(&mut self) -> String {
        self.canvas.new_id(&mut self.seed)
    }

    pub(super) fn selected_indices(&self) -> Vec<usize> {
        self.sel.iter().filter_map(|id| self.canvas.node_index(id)).collect()
    }

    pub(super) fn delete_selection(&mut self) {
        if self.sel.is_empty() && self.sel_edge.is_none() {
            return;
        }
        self.checkpoint(&[]);
        for id in std::mem::take(&mut self.sel) {
            self.canvas.remove_node(&id);
        }
        if let Some(e) = self.sel_edge.take() {
            self.canvas.edges.retain(|x| x.id != e);
        }
    }

    pub(super) fn set_color(&mut self, color: Option<String>) {
        if self.sel.is_empty() && self.sel_edge.is_none() {
            return;
        }
        self.checkpoint(&[]);
        for id in self.sel.clone() {
            if let Some(n) = self.canvas.node_mut(&id) {
                n.color.clone_from(&color);
            }
        }
        if let Some(e) = self.sel_edge.clone()
            && let Some(edge) = self.canvas.edges.iter_mut().find(|x| x.id == e)
        {
            edge.color = color;
        }
    }

    pub(super) fn group_selection(&mut self) {
        let idx = self.selected_indices();
        let Some(b) = idx.iter().map(|i| self.canvas.nodes[*i].rect()).reduce(geom::Rect::union) else { return };
        self.checkpoint(&[]);
        let id = self.new_id();
        let mut g = Node::new(&id, NodeKind::Group, 0, 0, 1, 1);
        g.set_rect(b.expand(30.0));
        g.label = Some("Group".into());
        let behind_its_members = idx.iter().copied().min().unwrap_or(0);
        self.canvas.nodes.insert(behind_its_members, g);
        self.sel = vec![id.clone()];
        self.editing = Some(Editing::Label { id, buf: "Group".into() });
    }

    pub(super) fn align(&mut self, how: Option<Align>, distribute: Option<bool>) {
        let idx = self.selected_indices();
        if idx.len() < 2 {
            return;
        }
        self.checkpoint(&[]);
        if let Some(a) = how {
            geom::align(&mut self.canvas, &idx, a);
        }
        if let Some(h) = distribute {
            geom::distribute(&mut self.canvas, &idx, h);
        }
    }

    pub(super) fn bring_forward(&mut self, front: bool) {
        if self.sel.is_empty() {
            return;
        }
        self.checkpoint(&[]);
        let (mut picked, rest): (Vec<Node>, Vec<Node>) =
            std::mem::take(&mut self.canvas.nodes).into_iter().partition(|n| self.sel.contains(&n.id));
        self.canvas.nodes = if front {
            let mut v = rest;
            v.append(&mut picked);
            v
        } else {
            picked.extend(rest);
            picked
        };
    }

    pub(super) fn copy_text(&self) -> Option<String> {
        if self.sel.is_empty() {
            return None;
        }
        let nodes: Vec<Node> = self.canvas.nodes.iter().filter(|n| self.sel.contains(&n.id)).cloned().collect();
        let edges: Vec<Edge> =
            self.canvas.edges.iter().filter(|e| self.sel.contains(&e.from_node) && self.sel.contains(&e.to_node)).cloned().collect();
        Some(quire_canvas::to_canonical(&Canvas { nodes, edges, ..Canvas::default() }))
    }

    pub(super) fn paste(&mut self, text: &str, at: (f32, f32)) {
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        self.checkpoint(&[]);
        if let Some(c) = quire_canvas::parse(t).ok().filter(|c| !c.nodes.is_empty()) {
            let b = c.bounds().unwrap_or_default();
            let mut map = HashMap::new();
            let mut new_sel = Vec::new();
            for mut n in c.nodes {
                let id = self.new_id();
                map.insert(n.id.clone(), id.clone());
                n.id.clone_from(&id);
                n.x += (at.0 - b.x).round() as i64;
                n.y += (at.1 - b.y).round() as i64;
                new_sel.push(id);
                self.canvas.nodes.push(n);
            }
            for mut e in c.edges {
                let (Some(f), Some(to)) = (map.get(&e.from_node), map.get(&e.to_node)) else { continue };
                e.from_node.clone_from(f);
                e.to_node.clone_from(to);
                e.id = self.new_id();
                self.canvas.edges.push(e);
            }
            self.sel = new_sel;
            return;
        }
        let id = self.new_id();
        let n = if (t.starts_with("http://") || t.starts_with("https://")) && !t.contains(char::is_whitespace) {
            let mut n = Node::new(&id, NodeKind::Link, at.0 as i64, at.1 as i64, 400, 300);
            n.url = Some(t.to_string());
            n
        } else {
            let lines = t.lines().count().clamp(1, 20) as i64;
            let mut n = Node::new(&id, NodeKind::Text, at.0 as i64, at.1 as i64, 260, 40 + 22 * lines);
            n.text = Some(t.to_string());
            n
        };
        self.canvas.nodes.push(n);
        self.sel = vec![id];
    }

    pub(super) fn add_text_card(&mut self, at: (f32, f32)) {
        self.checkpoint(&[]);
        let id = self.new_id();
        let (x, y) = (self.snapped(at.0 - 125.0), self.snapped(at.1 - 30.0));
        let mut n = Node::new(&id, NodeKind::Text, x as i64, y as i64, 250, 60);
        n.text = Some(String::new());
        self.canvas.nodes.push(n);
        self.sel = vec![id.clone()];
        self.editing = Some(Editing::Text { id, buf: String::new(), fresh: true });
    }

    pub(super) fn add_file_card(&mut self, file: &NotePath, at: (f32, f32)) {
        self.checkpoint(&[]);
        let id = self.new_id();
        let ext = file.as_str().rsplit_once('.').map_or_default(|(_, e)| e.to_ascii_lowercase());
        let (w, h) = match ext.as_str() {
            "md" => (400, 400),
            "pdf" => (400, 520),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" => (400, 300),
            _ => (300, 120),
        };
        let mut n = Node::new(&id, NodeKind::File, self.snapped(at.0) as i64, self.snapped(at.1) as i64, w, h);
        n.file = Some(file.as_str().to_string());
        self.canvas.nodes.push(n);
        self.sel = vec![id];
    }

    pub(super) fn finish_editing(&mut self) {
        let Some(e) = self.editing.take() else { return };
        match e {
            Editing::Text { id, buf, fresh } => {
                let old = self.canvas.node(&id).and_then(|n| n.text.clone()).unwrap_or_default();
                if buf.trim().is_empty() && fresh {
                    self.canvas.remove_node(&id);
                    self.undo.pop();
                    self.sel.clear();
                } else if buf != old {
                    if !fresh {
                        self.checkpoint(&[]);
                    }
                    if let Some(n) = self.canvas.node_mut(&id) {
                        let lines = buf.lines().count().max(1) as i64;
                        n.height = n.height.max(28 + 22 * lines.min(30));
                        n.text = Some(buf);
                    }
                    self.touch();
                }
            }
            Editing::Label { id, buf } => {
                if self.canvas.node(&id).and_then(|n| n.label.clone()).unwrap_or_default() != buf {
                    self.checkpoint(&[]);
                    if let Some(n) = self.canvas.node_mut(&id) {
                        n.label = (!buf.trim().is_empty()).then_some(buf);
                    }
                }
            }
            Editing::EdgeLabel { id, buf } => {
                if self.canvas.edge(&id).and_then(|e| e.label.clone()).unwrap_or_default() != buf {
                    self.checkpoint(&[]);
                    if let Some(e) = self.canvas.edges.iter_mut().find(|e| e.id == id) {
                        e.label = (!buf.trim().is_empty()).then_some(buf);
                    }
                }
            }
        }
    }

    pub(super) fn start_editing(&mut self, id: &str) {
        let Some(n) = self.canvas.node(id) else { return };
        self.editing = match n.node_kind() {
            NodeKind::Text => Some(Editing::Text { id: id.to_string(), buf: n.text.clone().unwrap_or_default(), fresh: false }),
            NodeKind::Group => Some(Editing::Label { id: id.to_string(), buf: n.label.clone().unwrap_or_default() }),
            _ => None,
        };
    }

    pub(super) fn editor(&mut self, ui: &mut egui::Ui, rect: Rect, pal: &Palette) {
        let Some(ed) = &mut self.editing else { return };
        let z = self.zoom;
        let (area, buf, multiline) = match ed {
            Editing::Text { id, buf, .. } => {
                let Some(n) = self.canvas.node(id) else { return };
                let r = Rect::from_min_size(
                    rect.min + (Vec2::new(n.x as f32, n.y as f32) - self.offset) * z,
                    Vec2::new(n.width as f32, n.height.max(60) as f32) * z,
                );
                (r.shrink((12.0 * z).clamp(3.0, 14.0)), buf, true)
            }
            Editing::Label { id, buf } => {
                let Some(n) = self.canvas.node(id) else { return };
                let top = rect.min + (Vec2::new(n.x as f32, n.y as f32) - self.offset) * z;
                (Rect::from_min_size(top - Vec2::new(0.0, 30.0 * z.max(0.6)), Vec2::new(260.0, 26.0)), buf, false)
            }
            Editing::EdgeLabel { id, buf } => {
                let Some(e) = self.canvas.edge(id) else { return };
                let Some(c) = geom::edge_curve(&self.canvas, e) else { return };
                let m = geom::bezier_point(&c, 0.5);
                let mid = rect.min + (Vec2::new(m.0, m.1) - self.offset) * z;
                (Rect::from_center_size(mid, Vec2::new(180.0, 24.0)), buf, false)
            }
        };
        let id = Id::unique(("quire-canvas-edit", self.path.as_str()));
        let font = FontId::proportional((14.0 * z).clamp(9.0, 40.0));
        ui.painter().rect_filled(area.expand(4.0), radius::CHIP, pal.raised);
        ui.painter().rect_stroke(area.expand(4.0), radius::CHIP, Stroke::new(stroke::HAIRLINE, pal.accent), StrokeKind::Outside);
        let te = if multiline { egui::TextEdit::multiline(buf) } else { egui::TextEdit::singleline(buf) };
        let r = ui
            .put(area, te.id(id).font(font).frame(egui::Frame::NONE).desired_width(area.width()).text_color(pal.text))
            .named("Text of the card");
        if !r.has_focus() && !r.lost_focus() {
            r.request_focus();
        }
        let done = ui.input(|i| i.key_pressed(Key::Escape)) || (!multiline && ui.input(|i| i.key_pressed(Key::Enter))) || r.lost_focus();
        if done {
            self.finish_editing();
        }
    }
}
