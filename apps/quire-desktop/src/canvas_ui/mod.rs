// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#[cfg(any(test, feature = "bench"))]
mod bench;
mod edit;
mod ink;
mod loader;
mod menus;
mod open;
mod paint;
mod pointer;
mod review;
mod saving;
mod sketches;
mod text;
mod view;

#[cfg(any(test, feature = "bench"))]
pub(crate) use bench::bench_thousand_cards;
pub(crate) use ink::SketchSurface;
pub(crate) use loader::install as install_sketch_loader;
pub(crate) use review::{CanvasUi, banner, banner_available};
pub(crate) use saving::write_checked;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Rect, RichText, Vec2};
use quire_app::Workspace;
use quire_app::vault::{NotePath, Vault};
use quire_canvas::Canvas;
use quire_canvas::geom::{self, Side};
use quire_canvas::ink::Sketch;

use self::ink::{Gesture, InkSettings, InkTool};
use crate::design::tokens::{font, inset};
use crate::panels::PanelOut;
use crate::surfaces::Surface;
use crate::theme::Palette;

const GRID: f32 = 20.0;
const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 4.0;
const CARD_CONTENT_ZOOM: f32 = 0.45;
const SAVE_AFTER: Duration = Duration::from_millis(600);
const RETRY_AFTER: Duration = SAVE_AFTER.saturating_mul(4);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Select,
    Hand,
    Ink(InkTool),
}

#[derive(Debug, Clone)]
enum Drag {
    Pan,
    Move { start: (f32, f32), origins: Vec<(String, i64, i64)>, moved: bool },
    Resize { id: String, start: geom::Rect, aspect: Option<f32> },
    Marquee { start: (f32, f32), additive: bool },
    Connect { from: String, side: Side, to: (f32, f32) },
    Ink { node: String, sketch: NotePath, gesture: Gesture },
}

#[derive(Debug, Clone)]
enum Editing {
    Text { id: String, buf: String, fresh: bool },
    Label { id: String, buf: String },
    EdgeLabel { id: String, buf: String },
}

#[derive(Debug, Clone)]
struct MenuTarget {
    at: (f32, f32),
    node: Option<String>,
    edge: Option<String>,
}

#[derive(Clone)]
struct Snapshot {
    canvas: Canvas,
    sketches: Vec<(NotePath, Sketch)>,
}

struct SketchEntry {
    sketch: Sketch,
    disk_text: String,
    disk_gen: u64,
    dirty: bool,
}

#[derive(Default)]
struct AddPopup {
    query: String,
    focused: bool,
    at: (f32, f32),
}

#[derive(Default)]
struct Previews {
    notes: HashMap<NotePath, (Instant, String)>,
    #[cfg(feature = "typeset")]
    pdf: HashMap<NotePath, PdfThumb>,
}

#[cfg(feature = "typeset")]
enum PdfThumb {
    Pending(crossbeam_channel::Receiver<Option<egui::ColorImage>>),
    Ready(egui::TextureHandle),
    Failed,
}

pub(crate) struct CanvasSurface {
    path: NotePath,
    vault: Option<Vault>,
    loaded: bool,
    canvas: Canvas,
    error: Option<String>,
    disk_text: String,
    disk_gen: u64,
    dirty: bool,
    last_edit: Instant,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    offset: Vec2,
    zoom: f32,
    fitted: bool,
    sel: Vec<String>,
    sel_edge: Option<String>,
    mode: Mode,
    ink: InkSettings,
    active_sketch: Option<String>,
    drag: Option<Drag>,
    editing: Option<Editing>,
    grid: bool,
    snap: bool,
    galleys: HashMap<String, (u64, Arc<text::CardPicture>)>,
    md: egui_commonmark::CommonMarkCache,
    previews: Previews,
    sketches: HashMap<NotePath, SketchEntry>,
    seed: u64,
    add: Option<AddPopup>,
    menu_at: Option<MenuTarget>,
    last_frame_ms: f32,
    ctx: Option<egui::Context>,
    save_failed: bool,
    version_without_copy: Option<String>,
}

impl CanvasSurface {
    pub(crate) fn new(path: &NotePath) -> Self {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0x5eed, |d| d.as_nanos() as u64);
        Self {
            path: path.clone(),
            vault: None,
            loaded: false,
            canvas: Canvas::default(),
            error: None,
            disk_text: String::new(),
            disk_gen: 0,
            dirty: false,
            last_edit: Instant::now(),
            undo: Vec::new(),
            redo: Vec::new(),
            offset: Vec2::ZERO,
            zoom: 1.0,
            fitted: false,
            sel: Vec::new(),
            sel_edge: None,
            mode: Mode::Select,
            ink: InkSettings::default(),
            active_sketch: None,
            drag: None,
            editing: None,
            grid: true,
            snap: true,
            galleys: HashMap::new(),
            md: egui_commonmark::CommonMarkCache::default(),
            previews: Previews::default(),
            sketches: HashMap::new(),
            seed,
            add: None,
            menu_at: None,
            last_frame_ms: 0.0,
            ctx: None,
            save_failed: false,
            version_without_copy: None,
        }
    }
}

impl Surface for CanvasSurface {
    fn path(&self) -> &NotePath {
        &self.path
    }

    fn tick(&mut self, ws: &mut Workspace) {
        if !self.loaded {
            return;
        }
        self.finish_editing();
        if ws.features.canvas.disk_generation(&self.path) != self.disk_gen {
            self.absorb(ws);
        }
        if self.has_unsaved() && (!self.save_failed || self.last_edit.elapsed() >= SAVE_AFTER) {
            self.save(ws);
        }
        if self.has_unsaved()
            && self.save_failed
            && let Some(ctx) = &self.ctx
        {
            ctx.request_repaint_after(RETRY_AFTER);
        }
    }

    fn close(&mut self, ws: &mut Workspace) {
        if self.loaded {
            self.finish_editing();
            if self.has_unsaved() {
                self.save(ws);
            }
        }
    }

    fn unsaved(&self) -> bool {
        self.has_unsaved()
    }

    fn discard(&mut self) {
        self.drop_edits();
    }

    fn save_copy_as(&mut self, _ws: &mut Workspace, to: &NotePath) -> Result<(), String> {
        self.save_copy_to(to)
    }

    fn show(&mut self, ui: &mut egui::Ui, ws: &mut Workspace, pal: &Palette) -> PanelOut {
        let t0 = Instant::now();
        if self.ctx.is_none() {
            self.ctx = Some(ui.ctx().clone());
        }
        if !self.loaded {
            self.load(ws);
        } else if ws.features.canvas.disk_generation(&self.path) != self.disk_gen {
            self.absorb(ws);
        }
        if self.has_unsaved() && self.drag.is_none() && self.editing.is_none() {
            if self.last_edit.elapsed() >= SAVE_AFTER {
                self.save(ws);
            } else {
                ui.ctx().request_repaint_after(SAVE_AFTER);
            }
        }
        if let Some(e) = self.error.clone().filter(|_| !self.has_unsaved()) {
            let mut out = PanelOut::default();
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.3);
                ui.label(RichText::new(self.path.file_name()).size(font::HEADING).color(pal.strong));
                ui.label(RichText::new(format!("This canvas can't be read: {e}")).color(pal.muted));
                ui.label(RichText::new("Quire won't change the file. Open it as text to fix it.").color(pal.muted));
                if ui.button("Open as text").clicked() {
                    out.jumped = ws.open_note(&self.path).is_some();
                }
            });
            return out;
        }
        let rect_hint = ui.available_rect_before_wrap();
        let canvas_rect = Rect::from_min_max(rect_hint.min + Vec2::new(0.0, 36.0), rect_hint.max);
        egui::Frame::NONE.fill(pal.panel).inner_margin(inset::TOOLBAR).show(ui, |ui| {
            self.toolbar(ui, Some(canvas_rect), pal);
        });
        let out = self.canvas_area(ui, ws, pal);
        self.add_popup(ui.ctx(), ws, pal);
        self.last_frame_ms = t0.elapsed().as_secs_f32() * 1000.0;
        out
    }
}

#[cfg(test)]
mod tests;
