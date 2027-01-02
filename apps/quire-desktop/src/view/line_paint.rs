// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

use egui::text::{CCursor, CharIndex};
use egui::{Color32, CornerRadius, CursorIcon, FontFamily, FontId, Galley, Painter, Pos2, Rect, Stroke, Ui, Vec2};
use quire_app::markdown::callout::{CalloutKind, KINDS};

use super::line_layout::Cx;
use super::live_preview::{Block, Deco, callout_color, callout_icon_width};
use crate::design::tokens::{radius, stroke};

pub(super) const WHOLE_TEXTURE: Rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
const BLOCK_MARGIN: f32 = 14.0;
const BLOCK_END_PADDING: f32 = 4.0;
const BAR_WIDTH: f32 = 3.0;
const WAVE_STEP: f32 = 2.5;
const FOLD_ARROW_GUTTER: f32 = 40.0;
const TASK_MARKER_CHARS: usize = "[ ]".len();

pub(super) struct LinePaint<'a> {
    pub(super) painter: &'a Painter,
    pub(super) galley: &'a Galley,
    pub(super) cx: &'a Cx<'a>,
    pub(super) pos: Pos2,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LineEnd {
    Included,
    Left,
}

pub(super) struct Checkbox {
    pub(super) click_area: Rect,
    pub(super) mark_column: usize,
    pub(super) done: bool,
}

fn callout_kind(index: usize) -> &'static CalloutKind {
    &KINDS[index.min(KINDS.len() - 1)]
}

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(crate::theme::BOLD.into()))
}

fn corners(joined_above: bool, joined_below: bool, rounding: u8) -> CornerRadius {
    let (above, below) = (if joined_above { 0 } else { rounding }, if joined_below { 0 } else { rounding });
    CornerRadius { nw: above, ne: above, sw: below, se: below }
}

impl LinePaint<'_> {
    fn caret_at(&self, column: usize) -> Rect {
        self.galley.pos_from_cursor(CCursor::new(column)).translate(self.pos.to_vec2())
    }

    pub(super) fn character(&self, column: usize, has_next: bool) -> Rect {
        let here = self.caret_at(column);
        let next = if has_next { self.caret_at(column + 1) } else { here };
        let same_row = (next.top() - here.top()).abs() < 1.0;
        let width = if next.left() > here.left() && same_row { next.left() - here.left() } else { self.cx.size * 0.55 };
        Rect::from_min_size(here.min, Vec2::new(width, here.height()))
    }

    pub(super) fn highlight(&self, columns: Range<usize>, color: Color32, line_end: LineEnd) {
        let (from, to) = (columns.start, columns.end);
        let mut row_start = 0;
        for (k, row) in self.galley.rows.iter().enumerate() {
            let len = row.glyphs.len();
            let row_end = row_start + len;
            let last_row = k + 1 == self.galley.rows.len();
            if to >= row_start && from <= row_end && (from < row_end || last_row) {
                let left = if from > row_start { row.x_offset(CharIndex(from - row_start)) } else { 0.0 };
                let mut right = if to < row_end { row.x_offset(CharIndex(to - row_start)) } else { row.size.x };
                if last_row && line_end == LineEnd::Included {
                    right += self.cx.size * 0.4;
                }
                if right > left {
                    let r = Rect::from_min_max(
                        Pos2::new(self.pos.x + row.pos.x + left, self.pos.y + row.pos.y),
                        Pos2::new(self.pos.x + row.pos.x + right, self.pos.y + row.pos.y + row.size.y),
                    );
                    self.painter.rect_filled(r, radius::MARK, color);
                }
            }
            row_start += len;
        }
    }

    pub(super) fn fold_arrow(&self, ctx: &egui::Context, folded: bool, pointer: Option<Pos2>) -> Option<Rect> {
        let pal = self.cx.pal;
        let heading = Rect::from_min_size(
            Pos2::new(self.pos.x - FOLD_ARROW_GUTTER, self.pos.y),
            Vec2::new(self.cx.wrap + FOLD_ARROW_GUTTER, self.galley.size().y),
        );
        if !folded && !pointer.is_some_and(|p| heading.contains(p)) {
            return None;
        }
        let first_row = self.galley.rows.first().map_or_else(|| self.cx.row_h(), |r| r.size.y);
        let arrow = Rect::from_center_size(Pos2::new(self.pos.x - 26.0, self.pos.y + first_row / 2.0), Vec2::splat(18.0));
        let over = pointer.is_some_and(|p| arrow.contains(p));
        if over {
            self.painter.rect_filled(arrow, radius::CHIP, pal.hover);
            ctx.set_cursor_icon(CursorIcon::PointingHand);
        }
        let c = arrow.center();
        let s = 4.5;
        let triangle = if folded {
            vec![Pos2::new(c.x - s * 0.6, c.y - s), Pos2::new(c.x + s * 0.8, c.y), Pos2::new(c.x - s * 0.6, c.y + s)]
        } else {
            vec![Pos2::new(c.x - s, c.y - s * 0.6), Pos2::new(c.x + s, c.y - s * 0.6), Pos2::new(c.x, c.y + s * 0.8)]
        };
        let color = if over || folded { pal.muted } else { pal.faint };
        self.painter.add(egui::Shape::convex_polygon(triangle, color, Stroke::NONE));
        Some(arrow)
    }

    pub(super) fn folded_pill(&self) -> Rect {
        let end = self.galley.rows.last().map_or(self.pos, |r| Pos2::new(self.pos.x + r.rect().right(), self.pos.y + r.rect().center().y));
        let pill = Rect::from_min_size(Pos2::new(end.x + 10.0, end.y - 9.0), Vec2::new(30.0, 18.0));
        self.painter.rect_filled(pill, radius::CARD, self.cx.pal.hover);
        for dot in [-1.0, 0.0, 1.0] {
            self.painter.circle_filled(pill.center() + Vec2::new(dot * 6.0, 0.0), 1.8, self.cx.pal.muted);
        }
        pill
    }

    pub(super) fn block(&self, block: Block, joined_above: bool, joined_below: bool, bottom: f32) {
        let pal = self.cx.pal;
        let left = self.pos.x - BLOCK_MARGIN;
        let extra_top = if joined_above { 0.0 } else { BLOCK_END_PADDING };
        let extra_bottom = if joined_below { 0.0 } else { BLOCK_END_PADDING };
        let background = Rect::from_min_max(
            Pos2::new(left, self.pos.y - extra_top),
            Pos2::new(self.pos.x + self.cx.wrap + BLOCK_MARGIN, bottom + extra_bottom),
        );
        match block {
            Block::None => {}
            Block::Callout(kind) => {
                let color = callout_color(callout_kind(kind));
                let rounded = corners(joined_above, joined_below, 6);
                self.painter.rect_filled(background, rounded, color.gamma_multiply(if pal.dark { 0.16 } else { 0.10 }));
                let bar = Rect::from_min_max(background.left_top(), Pos2::new(left + BAR_WIDTH, background.bottom()));
                self.painter.rect_filled(bar, CornerRadius { ne: 0, se: 0, ..rounded }, color);
            }
            Block::Quote => {
                let bar = Rect::from_min_max(Pos2::new(left, self.pos.y), Pos2::new(left + BAR_WIDTH, bottom));
                self.painter.rect_filled(bar, corners(joined_above, joined_below, 2), pal.faint);
            }
            Block::Code | Block::FrontMatter => {
                let fill = if block == Block::FrontMatter { pal.code_bg.gamma_multiply(0.6) } else { pal.code_bg };
                self.painter.rect_filled(background, corners(joined_above, joined_below, 8), fill);
            }
        }
    }

    pub(super) fn decoration(&self, ui: &Ui, deco: Deco) -> Option<Checkbox> {
        let pal = self.cx.pal;
        match deco {
            Deco::Math { col, tex, w, h, baseline } => {
                let at = self.caret_at(col);
                let text_baseline = at.center().y + self.cx.size * 0.33;
                let r = Rect::from_min_size(Pos2::new(at.left() - w - 1.0, text_baseline - baseline), Vec2::new(w, h));
                self.painter.image(tex, r, WHOLE_TEXTURE, Color32::WHITE);
            }
            Deco::Misspelled { start, end } => self.wavy_underline(start..end),
            Deco::Callout { kind, col, label } => self.callout_title(callout_kind(kind), col, label),
            Deco::Bullet(col) => {
                let (a, b) = (self.caret_at(col), self.caret_at(col + 1));
                let c = Pos2::new(f32::midpoint(a.left(), b.left()), a.center().y);
                self.painter.circle_filled(c, (self.cx.size * 0.16).max(2.5), pal.muted);
            }
            Deco::Task { col, done } => {
                return Some(Checkbox { click_area: self.checkbox(ui, col, done).expand(3.0), mark_column: col + 1, done });
            }
            Deco::Rule => self.line_across(self.caret_at(0).center().y, self.cx.wrap, pal.border),
            Deco::TableLine { width, strong } => {
                let height = self.galley.size().y;
                let (y, color) = if strong { (height / 2.0, pal.faint) } else { (height, pal.border) };
                self.line_across(self.pos.y + y, width, color);
            }
        }
        None
    }

    fn line_across(&self, y: f32, width: f32, color: Color32) {
        self.painter.line_segment([Pos2::new(self.pos.x, y), Pos2::new(self.pos.x + width, y)], Stroke::new(stroke::HAIRLINE, color));
    }

    fn wavy_underline(&self, columns: Range<usize>) {
        let mut row_start = 0;
        for row in &self.galley.rows {
            let len = row.glyphs.len();
            let (first, end) = (row_start, row_start + len);
            row_start = end;
            if columns.end <= first || columns.start >= end {
                continue;
            }
            let left = self.pos.x + row.pos.x + row.x_offset(CharIndex(columns.start.max(first) - first));
            let right = self.pos.x + row.pos.x + row.x_offset(CharIndex(columns.end.min(end) - first));
            let y = self.pos.y + row.pos.y + row.size.y - 3.0;
            let steps = ((right - left) / WAVE_STEP).floor().max(0.0) as usize;
            let wave: Vec<Pos2> =
                (0..=steps).map(|k| Pos2::new(left + k as f32 * WAVE_STEP, if k % 2 == 1 { y - 1.6 } else { y + 0.4 })).collect();
            if wave.len() > 1 {
                self.painter.add(egui::Shape::line(wave, Stroke::new(stroke::HAIRLINE, self.cx.pal.danger)));
            }
        }
    }

    fn callout_title(&self, kind: &CalloutKind, col: usize, label: bool) {
        let color = callout_color(kind);
        let title = self.caret_at(col);
        let icon_width = callout_icon_width(self.cx.size);
        let diameter = (self.cx.size * 1.05).round();
        let left = if label { title.left() } else { title.left() - icon_width };
        let center = Pos2::new(left + diameter / 2.0, title.center().y);
        self.painter.circle_filled(center, diameter / 2.0, color);
        self.painter.text(center, egui::Align2::CENTER_CENTER, kind.glyph, bold((self.cx.size * 0.62).round()), Color32::WHITE);
        if label {
            let beside_the_icon = Pos2::new(left + icon_width, title.center().y);
            self.painter.text(beside_the_icon, egui::Align2::LEFT_CENTER, kind.label, bold(self.cx.size), color);
        }
    }

    fn checkbox(&self, ui: &Ui, col: usize, done: bool) -> Rect {
        let pal = self.cx.pal;
        let (a, b) = (self.caret_at(col), self.caret_at(col + TASK_MARKER_CHARS));
        let side = (self.cx.size * 0.95).round();
        let center = Pos2::new(f32::midpoint(a.left(), b.left()), a.center().y);
        let r = Rect::from_center_size(center, Vec2::splat(side));
        if done {
            self.painter.rect_filled(r, radius::CHIP, pal.accent);
            let tick = [(0.26, 0.53), (0.43, 0.70), (0.75, 0.33)].map(|(x, y)| Pos2::new(r.left() + side * x, r.top() + side * y));
            let ink = Stroke::new(stroke::REGULAR, if pal.dark { pal.bg } else { Color32::WHITE });
            self.painter.line_segment([tick[0], tick[1]], ink);
            self.painter.line_segment([tick[1], tick[2]], ink);
        } else {
            let hovered = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| r.contains(p));
            let outline = Stroke::new(stroke::REGULAR, if hovered { pal.accent } else { pal.muted });
            self.painter.rect_stroke(r, 4.0, outline, egui::StrokeKind::Inside);
            if hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
        }
        r
    }
}
