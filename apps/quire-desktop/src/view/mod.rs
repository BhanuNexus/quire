// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod a11y;
mod folds;
mod heights;
mod keyboard;
mod line_layout;
mod line_paint;
mod live_preview;
mod mouse;
mod pane;
mod selections;
pub(crate) mod settings;
mod spelling_menu;
mod suggestions;
mod table;
mod theme_colors;
mod vim;

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Galley, Id, Pos2, Rect};
use folds::{HeadingLines, HiddenLines};
use heights::HeightIndex;
use live_preview::{Block, Deco, EmbedLines};
use quire_app::DocId;
use quire_app::index::views::ViewBlock;
use quire_app::markdown::{StyleRun, blocks};
use quire_app::suggest::SuggestKind;
use quire_app::text::Selection;
use spelling_menu::SpellMenu;
use table::TableLayout;

const TOP_MARGIN: f32 = 36.0;
const BOTTOM_MARGIN: f32 = 240.0;
const BLINK: Duration = Duration::from_millis(530);

pub(crate) fn editor_id(doc: DocId) -> Id {
    Id::unique(("quire-editor", doc.0))
}

#[derive(Clone, Copy, PartialEq)]
enum DragMode {
    Char(usize),
    Word(usize, usize),
    Line(usize, usize),
}

struct DocView {
    synced_rev: u64,
    layout_key: (u32, u32, bool, bool),
    heights: HeightIndex,
    extra: Vec<Selection>,
    preedit: Option<String>,
    drag: Option<DragMode>,
    last_click: Option<(Instant, Pos2, u8)>,
    blink_start: Instant,
    preferred_x: Option<f32>,
    runs: Option<(u64, Range<usize>, Rc<Vec<StyleRun>>)>,
    blocks: Option<(u64, Rc<Vec<Range<usize>>>)>,
    view_blocks: Option<(u64, Rc<Vec<ViewBlock>>)>,
    figures: Option<(u64, Rc<Vec<blocks::Figure>>)>,
    headings: Option<(u64, HeadingLines)>,
    spell_menu: Option<SpellMenu>,
    block_memo: (u64, HashMap<usize, Block>),
    view_rects: Vec<Rect>,
    scroll_key: Option<String>,
    own_rev: u64,
    suggest_pick: usize,
    suggest_for: Option<(usize, SuggestKind, String)>,
    suggest_dismissed: Option<(usize, SuggestKind)>,
    task_boxes: Vec<(Rect, usize, bool)>,
    folded: Vec<usize>,
    hidden: Option<HiddenLines>,
    fold_toggles: Vec<(Rect, usize)>,
    figure_boxes: Vec<(Rect, usize, usize)>,
    embeds: Option<(u64, EmbedLines)>,
    restored: bool,
}

impl DocView {
    fn new() -> Self {
        Self {
            synced_rev: u64::MAX,
            layout_key: (0, 0, false, false),
            heights: HeightIndex::default(),
            extra: Vec::new(),
            preedit: None,
            drag: None,
            last_click: None,
            blink_start: Instant::now(),
            preferred_x: None,
            runs: None,
            blocks: None,
            view_blocks: None,
            figures: None,
            headings: None,
            spell_menu: None,
            block_memo: (u64::MAX, HashMap::new()),
            view_rects: Vec::new(),
            scroll_key: None,
            own_rev: u64::MAX,
            suggest_pick: 0,
            suggest_for: None,
            suggest_dismissed: None,
            task_boxes: Vec::new(),
            folded: Vec::new(),
            hidden: None,
            fold_toggles: Vec::new(),
            figure_boxes: Vec::new(),
            embeds: None,
            restored: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct FastEditor {
    suggesting: bool,
    views: HashMap<DocId, DocView>,
    pub scroll_to_caret: bool,
    pub request_focus: bool,
    galleys: HashMap<usize, Arc<Galley>>,
    decos: HashMap<usize, Vec<Deco>>,
    tables: HashMap<usize, Rc<TableLayout>>,
    spell: Option<Arc<quire_spell::Speller>>,
    vim: vim::VimView,
    embeds: crate::embed_edit::EmbedEditors,
    pub selection_rect: Option<Rect>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Changes {
    moved: bool,
    edited: bool,
}

impl Changes {
    const fn any(self) -> bool {
        self.moved || self.edited
    }

    const fn add(&mut self, other: Self) {
        self.moved |= other.moved;
        self.edited |= other.edited;
    }
}

impl FastEditor {
    pub(crate) fn forget(&mut self, docs: &[DocId]) {
        self.views.retain(|k, _| docs.contains(k));
        self.embeds.retain(|d, _| docs.contains(&d));
    }

    pub(crate) fn has_extra_cursors(&self, doc: DocId) -> bool {
        self.views.get(&doc).is_some_and(|v| !v.extra.is_empty())
    }

    pub(crate) const fn suggesting(&self) -> bool {
        self.suggesting
    }

    fn forget_layouts(&mut self) {
        self.galleys.clear();
        self.decos.clear();
        self.tables.clear();
    }
}
