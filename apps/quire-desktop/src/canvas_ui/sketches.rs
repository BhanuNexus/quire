// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_app::Workspace;
use quire_app::vault::NotePath;
use quire_canvas::ink::Sketch;
use quire_canvas::{Node, NodeKind};

use super::ink::{Gesture, InkTool};
use super::{CanvasSurface, Drag, SketchEntry};

const NEW_SKETCH_SIDE: i64 = 1;
const SKETCH_MARGIN: f32 = 12.0;
const OVER_SKETCH_REACH: f32 = 8.0;
const CONTINUE_SKETCH_REACH: f32 = 240.0;

impl CanvasSurface {
    pub(super) fn sketch_for(&mut self, ws: &Workspace, file: &str) -> Option<&mut SketchEntry> {
        let path = NotePath::new(file);
        let generation = ws.features.canvas.disk_generation(&path);
        let stale = self.sketches.get(&path).is_some_and(|e| !e.dirty && e.disk_gen != generation);
        if !self.sketches.contains_key(&path) || stale {
            let text = self.vault.as_ref()?.read(&path).ok()?;
            if self.sketches.get(&path).is_some_and(|e| e.disk_text == text) {
                if let Some(e) = self.sketches.get_mut(&path) {
                    e.disk_gen = generation;
                }
            } else {
                let sketch = quire_canvas::ink::parse_svg(&text).ok()?;
                self.sketches.insert(path.clone(), SketchEntry { sketch, disk_text: text, disk_gen: generation, dirty: false });
            }
        }
        self.sketches.get_mut(&path)
    }

    pub(super) fn is_sketch(n: &Node) -> bool {
        n.node_kind() == NodeKind::File && n.file.as_deref().is_some_and(|f| f.to_ascii_lowercase().ends_with(".svg"))
    }

    fn new_sketch(&mut self, at: (f32, f32)) -> Option<(String, NotePath)> {
        let vault = self.vault.clone()?;
        let folder = vault.config.attachments_folder.clone();
        let stem = quire_app::vault::sanitize_title(self.path.stem());
        let taken = |p: &NotePath| vault.exists(p) || self.sketches.contains_key(p);
        let path = (1..10_000).map(|n| NotePath::join(&folder, &format!("{stem}-ink-{n}.svg"))).find(|p| !taken(p))?;
        let sketch = Sketch { width: NEW_SKETCH_SIDE as f32, height: NEW_SKETCH_SIDE as f32, items: Vec::new() };
        self.sketches.insert(path.clone(), SketchEntry { sketch, disk_text: String::new(), disk_gen: 0, dirty: true });
        let id = self.new_id();
        let mut n = Node::new(&id, NodeKind::File, at.0 as i64, at.1 as i64, NEW_SKETCH_SIDE, NEW_SKETCH_SIDE);
        n.file = Some(path.as_str().to_string());
        self.canvas.nodes.push(n);
        Some((id, path))
    }

    pub(super) const fn is_new_sketch(n: &Node) -> bool {
        n.width <= NEW_SKETCH_SIDE
    }

    pub(super) fn drawing_scale(n: &Node, s: &Sketch) -> f32 {
        if Self::is_new_sketch(n) { 1.0 } else { Self::sketch_scale(n, s) }
    }

    pub(super) fn sketch_scale(n: &Node, s: &Sketch) -> f32 {
        (n.width as f32 / s.width.max(1.0)).min(n.height as f32 / s.height.max(1.0)).max(1e-3)
    }

    pub(super) fn fit_sketch(&mut self, node: &str, path: &NotePath) {
        let Some(e) = self.sketches.get_mut(path) else { return };
        let Some(n) = self.canvas.node_mut(node) else { return };
        let scale = if e.sketch.width <= NEW_SKETCH_SIDE as f32 { 1.0 } else { Self::sketch_scale(n, &e.sketch) };
        if e.sketch.content_bounds().is_none() {
            return;
        }
        let (dx, dy) = e.sketch.fit(SKETCH_MARGIN);
        n.x -= (dx * scale).round() as i64;
        n.y -= (dy * scale).round() as i64;
        n.width = ((e.sketch.width * scale).round() as i64).max(8);
        n.height = ((e.sketch.height * scale).round() as i64).max(8);
        e.dirty = true;
    }

    pub(super) fn begin_ink(&mut self, ws: &Workspace, tool: InkTool, cp: (f32, f32), pressure: f32) -> Option<Drag> {
        let under = self
            .canvas
            .nodes
            .iter()
            .rev()
            .find(|n| Self::is_sketch(n) && n.rect().expand(OVER_SKETCH_REACH).contains(cp))
            .map(|n| (n.id.clone(), n.file.clone().unwrap_or_default()));
        let last_drawn_in = self
            .active_sketch
            .as_ref()
            .and_then(|id| self.canvas.node(id))
            .filter(|n| n.rect().expand(CONTINUE_SKETCH_REACH).contains(cp))
            .map(|n| (n.id.clone(), n.file.clone().unwrap_or_default()));
        let target = under.or(last_drawn_in);
        if tool == InkTool::Eraser {
            let (id, file) = target?;
            let path = NotePath::new(&file);
            self.sketch_for(ws, &file)?;
            self.checkpoint(std::slice::from_ref(&path));
            let scale = {
                let n = self.canvas.node(&id)?;
                Self::sketch_scale(n, &self.sketches.get(&path)?.sketch)
            };
            let g = Gesture::new(tool, &self.ink, self.zoom * scale);
            return Some(Drag::Ink { node: id, sketch: path, gesture: g });
        }
        let (id, path) = if let Some((id, file)) = target {
            self.sketch_for(ws, &file)?;
            let path = NotePath::new(&file);
            self.checkpoint(std::slice::from_ref(&path));
            (id, path)
        } else {
            self.checkpoint(&[]);
            let (id, path) = self.new_sketch(cp)?;
            (id, path)
        };
        self.active_sketch = Some(id.clone());
        let n = self.canvas.node(&id)?.clone();
        let sk = &self.sketches.get(&path)?.sketch;
        let scale = Self::drawing_scale(&n, sk);
        let mut g = Gesture::new(tool, &self.ink, self.zoom * scale);
        g.push(((cp.0 - n.x as f32) / scale, (cp.1 - n.y as f32) / scale), pressure);
        Some(Drag::Ink { node: id, sketch: path, gesture: g })
    }
}
