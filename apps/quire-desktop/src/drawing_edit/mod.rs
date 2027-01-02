// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod canvas;
mod drag;
mod edit;
mod paint;
mod pictures;
mod saving;
mod style_panel;
mod tool;
mod toolbar;
mod typing;
mod view;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, UiBuilder, Vec2};
use quire_app::Workspace;
use quire_app::drawings;
use quire_app::vault::{NotePath, Vault};
use quire_app::workspace::NoticeLevel;
use quire_canvas::drawing::{self, Cx, Drawing, History, Style};
use quire_canvas::excalidraw;

use self::tool::Tool;
use crate::design::tokens::{font, radius, stroke};
use crate::panels::PanelOut;
use crate::surfaces::Surface;
use crate::theme::Palette;

const SAVE_AFTER: Duration = Duration::from_millis(600);
const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 10.0;
const GRID: f64 = 20.0;
const ZOOM_REST: Duration = Duration::from_millis(150);
const PANEL_W: f32 = 228.0;

#[derive(Debug, Clone)]
enum Drag {
    Pan,
    Move { last: (f64, f64), moved: bool, dup: bool },
    Resize { id: String, handle: usize, start: (f64, f64, f64, f64), angle: f64, aspect: f64 },
    Rotate { ids: Vec<String>, center: (f64, f64), last: f64 },
    Marquee { start: (f64, f64), now: (f64, f64), additive: bool },
    Create { id: String, start: (f64, f64) },
    Point { id: String, index: usize },
    Erase { hits: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Elsewhere {
    Changed(String),
    Deleted,
}

impl Elsewhere {
    fn from(theirs: Option<String>) -> Self {
        theirs.map_or(Self::Deleted, Self::Changed)
    }

    fn text(&self) -> Option<&str> {
        match self {
            Self::Changed(t) => Some(t),
            Self::Deleted => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keep {
    Mine,
    Theirs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnConflict {
    Ask,
    KeepACopy,
}

#[derive(Debug, Clone)]
struct Typing {
    id: String,
    buf: String,
    is_new_element: bool,
    focused: bool,
}

thread_local! {
    static AS_MARKDOWN: std::cell::RefCell<HashSet<NotePath>> = std::cell::RefCell::new(HashSet::new());
}

struct LinkDraft {
    element: String,
    saved: String,
    typed: String,
}

pub(crate) struct DrawingEditor {
    path: NotePath,
    loaded: bool,
    d: Option<Drawing>,
    error: Option<String>,
    disk_text: String,
    disk_gen: u64,
    dirty: bool,
    last_edit: Instant,
    conflict: Option<Elsewhere>,
    save_failed: Option<Instant>,
    hist: History,
    cx: Cx,
    offset: Vec2,
    zoom: f32,
    fitted: bool,
    zoomed_at: Option<Instant>,
    tool: Tool,
    style: Style,
    sel: Vec<String>,
    drag: Option<Drag>,
    typing: Option<Typing>,
    grid: bool,
    snap: bool,
    cache: paint::Cache,
    images: HashMap<String, Option<TextureHandle>>,
    panel: bool,
    picker: Option<String>,
    link_draft: Option<LinkDraft>,
    vault: Option<Vault>,
    ctx: Option<egui::Context>,
    locked_folder: bool,
    done: bool,
    last_frame_ms: f32,
    drawn: paint::Drawn,
    last_rect: Rect,
    notice: Option<String>,
    uid: u64,
    unsaved: Option<std::rc::Rc<std::cell::Cell<bool>>>,
    save_seen: u64,
}

impl DrawingEditor {
    pub(crate) fn new(path: &NotePath) -> Self {
        Self {
            path: path.clone(),
            loaded: false,
            d: None,
            error: None,
            disk_text: String::new(),
            disk_gen: 0,
            dirty: false,
            last_edit: Instant::now(),
            conflict: None,
            save_failed: None,
            hist: History::default(),
            cx: Cx::now(),
            offset: Vec2::ZERO,
            zoom: 1.0,
            fitted: false,
            zoomed_at: None,
            tool: Tool::Select,
            style: Style::default(),
            sel: Vec::new(),
            drag: None,
            typing: None,
            grid: false,
            snap: false,
            cache: paint::Cache::default(),
            images: HashMap::new(),
            panel: true,
            picker: None,
            link_draft: None,
            vault: None,
            ctx: None,
            locked_folder: false,
            done: false,
            last_frame_ms: 0.0,
            drawn: paint::Drawn::default(),
            last_rect: Rect::NOTHING,
            notice: None,
            unsaved: None,
            save_seen: 0,
            uid: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
        }
    }
}

impl Surface for DrawingEditor {
    fn path(&self) -> &NotePath {
        &self.path
    }

    fn title(&self) -> String {
        self.title_text()
    }

    fn done(&self) -> bool {
        self.done && !self.dirty
    }

    fn unsaved(&self) -> bool {
        self.dirty
    }

    fn discard(&mut self) {
        self.dirty = false;
        self.conflict = None;
        self.typing = None;
        if let Some(f) = &self.unsaved {
            f.set(false);
        }
    }

    fn suggested_copy(&self) -> NotePath {
        let (stem, ext) = drawings::split_name(&self.path);
        NotePath::join(self.path.folder(), &format!("{stem} (copy){ext}"))
    }

    fn save_copy_as(&mut self, _ws: &mut Workspace, to: &NotePath) -> Result<(), String> {
        let (Some(d), Some(vault)) = (&self.d, &self.vault) else { return Err("Nothing to save".into()) };
        if !excalidraw::is_drawing(to.as_str()) {
            return Err("Keep the drawing's ending (.excalidraw.md, .excalidraw.json or .excalidraw) so it opens as a drawing".into());
        }
        match vault.write_if(to, None, &d.to_text()) {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!("{} already exists; pick another name", to.file_name())),
            Err(e) => Err(e.to_string()),
        }
    }

    fn show(&mut self, ui: &mut egui::Ui, ws: &mut Workspace, pal: &Palette) -> PanelOut {
        let started = Instant::now();
        let mut out = PanelOut::default();
        if self.ctx.is_none() {
            self.ctx = Some(ui.ctx().clone());
        }
        if !self.loaded {
            self.load(ws);
        }
        self.absorb(ws);
        if let Some(n) = self.notice.take() {
            ws.notify(NoticeLevel::Info, n);
        }
        self.toolbar(ui, ws, pal, &mut out);
        self.conflict_bar(ui, ws, pal);
        let avail = ui.available_rect_before_wrap();
        let (canvas_rect, panel_rect) = if self.panel && avail.width() > PANEL_W * 2.0 {
            let split = avail.right() - PANEL_W;
            (
                Rect::from_min_max(avail.min, Pos2::new(split - 1.0, avail.bottom())),
                Some(Rect::from_min_max(Pos2::new(split, avail.top()), avail.max)),
            )
        } else {
            (avail, None)
        };
        ui.allocate_rect(avail, Sense::hover());
        self.last_rect = canvas_rect;
        let mut canvas_ui = ui.new_child(UiBuilder::new().max_rect(canvas_rect));
        canvas_ui.set_clip_rect(canvas_rect.intersect(ui.clip_rect()));
        self.canvas(&mut canvas_ui, ws, pal, canvas_rect, &mut out);
        if let Some(pr) = panel_rect {
            ui.painter().rect_filled(pr, radius::SQUARE, pal.panel);
            ui.painter().line_segment([pr.left_top(), pr.left_bottom()], Stroke::new(stroke::HAIRLINE, pal.border));
            let mut pui = ui.new_child(UiBuilder::new().max_rect(pr.shrink2(Vec2::new(10.0, 8.0))));
            self.panel_ui(&mut pui, ws, pal, &mut out);
        }
        self.picker_ui(&ui.ctx().clone(), ws, pal, canvas_rect);
        let info = format!(
            "{} elements · {} drawn{} · {:.1} ms",
            self.d.as_ref().map_or(0, |d| drawing::live(&d.state.elements).count()),
            self.drawn.elements,
            if self.drawn.tessellated > 0 { format!(" ({} new)", self.drawn.tessellated) } else { String::new() },
            self.last_frame_ms
        );
        ui.painter().text(
            canvas_rect.left_bottom() + Vec2::new(8.0, -6.0),
            Align2::LEFT_BOTTOM,
            info,
            FontId::proportional(font::CAPTION),
            Color32::from_gray(140),
        );
        self.autosave(ws);
        self.report_unsaved(ws);
        self.last_frame_ms = started.elapsed().as_secs_f32() * 1000.0;
        out
    }

    fn tick(&mut self, ws: &mut Workspace) {
        if !self.loaded {
            return;
        }
        self.drag = None;
        self.finish_typing();
        self.absorb(ws);
        self.autosave(ws);
        self.report_unsaved(ws);
    }

    fn close(&mut self, ws: &mut Workspace) {
        if self.loaded {
            self.drag = None;
            self.finish_typing();
            self.save_as(ws, OnConflict::KeepACopy);
            if self.dirty && self.conflict.is_some() {
                self.keep_edits_in_copy(ws);
            }
            self.report_unsaved(ws);
        }
    }
}

pub(crate) fn open(ws: &mut Workspace, surfaces: &mut crate::surfaces::Surfaces, path: &NotePath) {
    AS_MARKDOWN.with_borrow_mut(|m| m.remove(path));
    if let Some(id) = ws.docs().iter().find(|d| d.path.as_ref() == Some(path)).map(|d| d.id) {
        ws.close(id);
    }
    surfaces.open(Box::new(DrawingEditor::new(path)));
}

pub(crate) fn route(ws: &mut Workspace, surfaces: &mut crate::surfaces::Surfaces) {
    if surfaces.active.is_some() {
        return;
    }
    let Some(path) = ws.active_doc().and_then(|d| d.path.clone()).filter(|p| excalidraw::is_drawing(p.as_str())) else { return };
    if AS_MARKDOWN.with_borrow(|m| m.contains(&path)) {
        return;
    }
    open(ws, surfaces, &path);
}

pub(crate) fn embed_target(ws: &Workspace, target: &str) -> Option<NotePath> {
    let t = target.split(['|', '#']).next().unwrap_or(target).trim();
    if !excalidraw::is_drawing(t) {
        return None;
    }
    let vault = ws.vault()?;
    let with_md = if t.to_ascii_lowercase().ends_with(".md") { t.to_string() } else { format!("{t}.md") };
    for cand in [t, with_md.as_str()] {
        if let Some(p) = vault.resolve_file(cand) {
            return Some(p);
        }
        let p = NotePath::new(cand);
        if vault.exists(&p) {
            return Some(p);
        }
    }
    let stem = t.trim_end_matches(".md");
    ws.index().read().resolve(stem, None)
}

#[cfg(test)]
mod tests;
