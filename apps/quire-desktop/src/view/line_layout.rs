// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use egui::text::{CCursor, CharIndex};
use egui::{Align, Color32, Galley, Pos2, Rect, Stroke, Ui, Vec2};
use quire_app::document::Document;
use quire_app::markdown::{StyleRun, blocks};
use quire_app::text::Buffer;

use super::live_preview::{Block, Deco, callout_color, callout_icon_width, hideable_marker, hideable_rule};
use super::table::{split_sections, table_range, table_row_job};
use super::theme_colors::{ThemeCx, recolor};
use super::{DocView, FastEditor, TOP_MARGIN};
use crate::design::tokens::stroke;
use crate::highlight::build_job;
use crate::theme::{FontSupport, Palette};

const FULL_HIGHLIGHT_BYTES: usize = 256 * 1024;
const WINDOW_SLACK_LINES: usize = 120;

pub(super) struct Cx<'a> {
    pub(super) pal: &'a Palette,
    pub(super) fonts: FontSupport,
    pub(super) size: f32,
    pub(super) wrap: f32,
    pub(super) live: Option<Vec<Range<usize>>>,
    pub(super) theme: Option<ThemeCx>,
}

pub(super) struct Placement {
    pub(super) origin: Pos2,
    pub(super) text_left: f32,
    pub(super) viewport: Rect,
}

impl Placement {
    pub(super) fn line_top(&self, view: &mut DocView, line: usize) -> f32 {
        self.origin.y + TOP_MARGIN + view.heights.top(line)
    }

    pub(super) fn visible_rect(&self) -> Rect {
        self.viewport.translate(self.origin.to_vec2())
    }
}

impl Cx<'_> {
    pub(super) fn row_h(&self) -> f32 {
        self.size * 1.55
    }
}

fn row_of(g: &Galley, col: usize) -> (usize, usize) {
    let mut start = 0;
    let last = g.rows.len().saturating_sub(1);
    for (i, r) in g.rows.iter().enumerate() {
        let len = r.glyphs.len();
        if col < start + len || i == last {
            return (i, start);
        }
        start += len;
    }
    (0, 0)
}

fn row_start(g: &Galley, row: usize) -> usize {
    g.rows.iter().take(row).map(|r| r.glyphs.len()).sum()
}

impl FastEditor {
    fn estimate(buf: &Buffer, line: usize, cx: &Cx<'_>) -> f32 {
        let chars = buf.line_range(line).len() as f32;
        let per_row = (cx.wrap / (cx.size * 0.52)).max(8.0);
        cx.row_h() * (chars / per_row).ceil().max(1.0)
    }

    pub(super) fn sync(view: &mut DocView, doc: &Document, cx: &Cx<'_>, inline_images: bool) {
        let key = (cx.wrap.to_bits(), cx.size.to_bits(), cx.pal.dark, inline_images);
        let buf = doc.buffer();
        let mut reset = view.layout_key != key || view.synced_rev == u64::MAX || view.synced_rev > doc.revision();
        if !reset && view.synced_rev != doc.revision() {
            match doc.line_deltas_since(view.synced_rev) {
                Some(ds) => {
                    for d in ds {
                        view.heights.splice(d.start_line, d.old_lines, d.new_lines, cx.row_h());
                        let shift = d.new_lines as isize - d.old_lines as isize;
                        view.folded.retain(|&l| l < d.start_line + 1 || l >= d.start_line + d.old_lines);
                        for l in &mut view.folded {
                            if *l >= d.start_line + d.old_lines && d.old_lines + d.new_lines > 0 {
                                *l = (*l as isize + shift).max(0) as usize;
                            }
                        }
                        view.hidden = None;
                    }
                }
                None => reset = true,
            }
        }
        if !reset && view.heights.len() != buf.len_lines() {
            reset = true;
        }
        if reset {
            view.heights.reset(buf.len_lines(), |l| Self::estimate(buf, l, cx));
            view.layout_key = key;
        }
        if view.synced_rev != doc.revision() {
            if doc.revision() != view.own_rev {
                view.extra.clear();
            }
            view.synced_rev = doc.revision();
        }
    }

    pub(super) fn runs_for(view: &mut DocView, doc: &Document, lines: Range<usize>) -> Rc<Vec<StyleRun>> {
        let buf = doc.buffer();
        let rev = doc.revision();
        if buf.len_bytes() <= FULL_HIGHLIGHT_BYTES && !doc.large {
            return doc.style_runs();
        }
        let need = buf.char_to_byte(buf.line_to_char(lines.start))..buf.char_to_byte(buf.line_to_char(lines.end.min(buf.len_lines())));
        if let Some((r, w, runs)) = &view.runs
            && *r == rev
            && w.start <= need.start
            && w.end >= need.end
        {
            return Rc::clone(runs);
        }
        let text = doc.text();
        let bl = match &view.blocks {
            Some((r, b)) if *r == rev => Rc::clone(b),
            _ => {
                let b = Rc::new(blocks::verbatim_blocks(&text));
                view.blocks = Some((rev, Rc::clone(&b)));
                b
            }
        };
        let l0 = lines.start.saturating_sub(WINDOW_SLACK_LINES);
        let l1 = (lines.end + WINDOW_SLACK_LINES).min(buf.len_lines());
        let w = buf.char_to_byte(buf.line_to_char(l0))..buf.char_to_byte(buf.line_to_char(l1));
        let runs = Rc::new(blocks::highlight_window(&text, w.clone(), &bl));
        view.runs = Some((rev, w, Rc::clone(&runs)));
        runs
    }

    pub(super) fn line_runs(view: &mut DocView, doc: &Document, line: usize) -> (String, Vec<StyleRun>) {
        let buf = doc.buffer();
        let lr = buf.line_range(line);
        let text = buf.slice(lr.clone());
        let b0 = buf.char_to_byte(lr.start);
        let b1 = b0 + text.len();
        let runs = Self::runs_for(view, doc, line..line + 1);
        let i = runs.partition_point(|r| r.range.end <= b0);
        let local = runs[i..]
            .iter()
            .take_while(|r| r.range.start < b1)
            .map(|r| StyleRun { range: r.range.start.max(b0) - b0..r.range.end.min(b1) - b0, style: r.style })
            .filter(|r| r.range.start < r.range.end)
            .collect();
        (text, local)
    }

    pub(super) fn galley(&mut self, ui: &Ui, view: &mut DocView, doc: &Document, line: usize, cx: &Cx<'_>) -> Arc<Galley> {
        if let Some(g) = self.galleys.get(&line) {
            return Arc::clone(g);
        }
        let buf = doc.buffer();
        let lr = buf.line_range(line);
        let text = buf.slice(lr.clone());
        let b0 = buf.char_to_byte(lr.start);
        let b1 = b0 + text.len();
        let runs = Self::runs_for(view, doc, line..line + 1);
        let i = runs.partition_point(|r| r.range.end <= b0);
        let local: Vec<StyleRun> = runs[i..]
            .iter()
            .take_while(|r| r.range.start < b1)
            .map(|r| StyleRun { range: r.range.start.max(b0) - b0..r.range.end.min(b1) - b0, style: r.style })
            .filter(|r| r.range.start < r.range.end)
            .collect();
        let caret = doc.selection().head;
        let (text, local, pre_range) = match view.preedit.as_deref().filter(|p| !p.is_empty()) {
            Some(pre) if buf.char_to_line(caret) == line => {
                let off = buf.char_to_byte(caret) - b0;
                let n = pre.len();
                let mut t = text.clone();
                t.insert_str(off, pre);
                let shifted: Vec<StyleRun> = local
                    .into_iter()
                    .flat_map(|r| {
                        if r.range.end <= off {
                            vec![r]
                        } else if r.range.start >= off {
                            vec![StyleRun { range: r.range.start + n..r.range.end + n, style: r.style }]
                        } else {
                            vec![
                                StyleRun { range: r.range.start..off, style: r.style },
                                StyleRun { range: off + n..r.range.end + n, style: r.style },
                            ]
                        }
                    })
                    .collect();
                (std::borrow::Cow::Owned(t), shifted, Some(off..off + n))
            }
            _ => (std::borrow::Cow::Borrowed(text.as_str()), local, None),
        };
        let mut job = build_job(&text, &local, cx.pal, cx.size, cx.fonts);
        recolor(&mut job, &text, &local, cx);
        let mut decos = Vec::new();
        let table = cx
            .live
            .as_ref()
            .filter(|_| pre_range.is_none())
            .and_then(|revealed| table_range(buf, line).filter(|(a, b, _)| !revealed.iter().any(|r| r.start <= *b && *a < r.end)));
        if let Some(range) = table {
            let t = self.table_layout(ui, view, doc, range, cx);
            let width = t.width(cx.size).min(cx.wrap);
            if line == t.separator {
                for sec in &mut job.sections {
                    sec.format.font_id.size = 0.5;
                    sec.format.color = Color32::TRANSPARENT;
                    sec.format.background = Color32::TRANSPARENT;
                    sec.format.line_height = Some(cx.size * 0.5);
                }
                decos.push(Deco::TableLine { width, strong: true });
            } else {
                let own = &t.widths[line - t.first];
                job = table_row_job(job, &text, line == t.first, cx, Some((&t.cols, own)));
                if line != t.first && line != t.last {
                    decos.push(Deco::TableLine { width, strong: false });
                }
            }
        } else if let Some(revealed) = &cx.live
            && pre_range.is_none()
            && !revealed.iter().any(|r| r.contains(&line))
        {
            let is_task = local.iter().any(|r| r.style.marker && matches!(text[r.range.clone()].trim(), "[ ]" | "[x]" | "[X]"));
            for run in local.iter().filter(|r| r.style.marker && !r.style.code_block && !r.style.conflict && !r.style.front_matter) {
                let raw = &text[run.range.clone()];
                let t = raw.trim();
                let line_start = text[..run.range.start].trim().is_empty();
                let col = text[..run.range.start + (raw.len() - raw.trim_start().len())].chars().count();
                let replaced = match t {
                    "-" | "*" | "+" if line_start => {
                        if !is_task {
                            decos.push(Deco::Bullet(col));
                        }
                        true
                    }
                    "[ ]" | "[x]" | "[X]" => {
                        decos.push(Deco::Task { col, done: t != "[ ]" });
                        true
                    }
                    _ if line_start && text.trim() == t && hideable_rule(t) => {
                        decos.push(Deco::Rule);
                        true
                    }
                    _ => false,
                };
                let hide = !replaced && (hideable_marker(raw, line_start) || (line_start && t == ">"));
                if !replaced && !hide {
                    continue;
                }
                for sec in &mut job.sections {
                    if sec.byte_range.start.0 >= run.range.start && sec.byte_range.end.0 <= run.range.end {
                        sec.format.color = Color32::TRANSPARENT;
                        sec.format.background = Color32::TRANSPARENT;
                        sec.format.strikethrough = Stroke::NONE;
                        sec.format.underline = Stroke::NONE;
                        if hide {
                            sec.format.font_id.size = 0.5;
                            sec.format.line_height = None;
                        }
                    }
                }
            }
        }
        if let Some(sp) = &self.spell
            && pre_range.is_none()
            && !local.iter().any(|r| r.style.code_block || r.style.front_matter || r.style.conflict)
        {
            let caret_col = (buf.char_to_line(caret) == line).then(|| caret - lr.start);
            let mut lc = quire_spell::LineContext::new();
            for r in sp.misspellings(&text, &mut lc) {
                let skip = local.iter().any(|run| (run.style.code || run.style.math) && run.range.start < r.end && r.start < run.range.end);
                let (a, b) = (text[..r.start].chars().count(), text[..r.end].chars().count());
                if skip || caret_col.is_some_and(|c| c >= a && c <= b) {
                    continue;
                }
                decos.push(Deco::Misspelled { start: a, end: b });
            }
        }
        let revealed_line = cx.live.as_ref().is_none_or(|revealed| revealed.iter().any(|r| r.contains(&line)));
        let math_crosses_lines =
            runs[i..].iter().take_while(|r| r.range.start < b1).any(|r| r.style.math && (r.range.start < b0 || r.range.end > b1));
        let in_figure = Self::figures_of(view, doc).iter().any(|f| f.first_line <= line && line <= f.last_line);
        if crate::typeset_ui::AVAILABLE
            && !revealed_line
            && pre_range.is_none()
            && table.is_none()
            && !math_crosses_lines
            && !in_figure
            && local.iter().any(|r| r.style.math)
            && !text.trim_start().starts_with("$$")
        {
            let mut spans: Vec<Range<usize>> = Vec::new();
            for r in local.iter().filter(|r| r.style.math && !r.style.code_block) {
                match spans.last_mut() {
                    Some(last) if last.end >= r.range.start => last.end = last.end.max(r.range.end),
                    _ => spans.push(r.range.clone()),
                }
            }
            for sp in &mut spans {
                while sp.start > 0 && text.as_bytes()[sp.start - 1] == b'$' {
                    sp.start -= 1;
                }
                while sp.end < text.len() && text.as_bytes()[sp.end] == b'$' {
                    sp.end += 1;
                }
            }
            for sp in spans {
                let latex = text[sp.clone()].trim_matches('$').trim();
                if latex.is_empty() {
                    continue;
                }
                let math_job = crate::typeset_ui::Job::Math {
                    latex: latex.to_string(),
                    display: text[sp.clone()].starts_with("$$"),
                    size: cx.size.round() as u32,
                    color: crate::typeset_ui::rgba(cx.pal.text),
                };
                let out = crate::typeset_ui::request(ui.ctx(), &math_job);
                match out {
                    crate::typeset_ui::Out::Ready(p) => {
                        split_sections(&mut job, &[sp.start, sp.end]);
                        let row_h = (cx.size * 1.45).max(p.size.y + 4.0);
                        let mut first = true;
                        for sec in &mut job.sections {
                            if sec.byte_range.start.0 >= sp.start && sec.byte_range.end.0 <= sp.end {
                                sec.format.color = Color32::TRANSPARENT;
                                sec.format.background = Color32::TRANSPARENT;
                                sec.format.font_id.size = 0.5;
                                sec.format.line_height = Some(row_h);
                                if first {
                                    sec.leading_space = p.size.x + 2.0;
                                    first = false;
                                }
                            }
                        }
                        let col = text[..sp.start].chars().count();
                        decos.push(Deco::Math { col, tex: p.texture.id(), w: p.size.x, h: p.size.y, baseline: p.baseline });
                    }
                    crate::typeset_ui::Out::Failed(_) => {
                        split_sections(&mut job, &[sp.start, sp.end]);
                        for sec in &mut job.sections {
                            if sec.byte_range.start.0 >= sp.start && sec.byte_range.end.0 <= sp.end {
                                sec.format.color = cx.pal.warn;
                            }
                        }
                    }
                    crate::typeset_ui::Out::Pending => {}
                }
            }
        }
        let revealed_here = cx.live.as_ref().is_none_or(|revealed| revealed.iter().any(|r| r.contains(&line)));
        if !revealed_here && pre_range.is_none() && table.is_none() && !local.iter().any(|r| r.style.code_block || r.style.front_matter) {
            if let Some(h) = quire_app::markdown::callout::parse_header(&text) {
                let kind = quire_app::markdown::callout::KINDS.iter().position(|k| k.id == h.kind.id).unwrap_or(0);
                let color = callout_color(h.kind);
                split_sections(&mut job, &[h.marker.end, h.title_range.end]);
                let mut first = true;
                for sec in &mut job.sections {
                    let (a, b) = (sec.byte_range.start.0, sec.byte_range.end.0);
                    if b <= h.marker.end {
                        sec.format.color = Color32::TRANSPARENT;
                        sec.format.background = Color32::TRANSPARENT;
                        sec.format.font_id.size = 0.5;
                        sec.format.line_height = None;
                    } else if a >= h.title_range.start && b <= h.title_range.end && a < b {
                        sec.format.color = color;
                        if cx.fonts.bold {
                            sec.format.font_id.family = egui::FontFamily::Name(crate::theme::BOLD.into());
                        }
                        if first {
                            sec.leading_space = callout_icon_width(cx.size);
                            first = false;
                        }
                    }
                }
                let col = text[..h.title_range.start].chars().count();
                decos.push(Deco::Callout { kind, col, label: h.title.is_empty() });
            }
            if local.iter().any(|r| r.style.quote) && matches!(Self::block_of(view, doc, line), Block::Callout(_)) {
                for sec in &mut job.sections {
                    if sec.format.color == cx.pal.muted {
                        sec.format.color = cx.pal.text;
                    }
                }
            }
            if let Some((r, _)) = quire_app::markdown::callout::block_id(&text) {
                split_sections(&mut job, &[r.start, r.end]);
                for sec in &mut job.sections {
                    if sec.byte_range.start.0 >= r.start && sec.byte_range.end.0 <= r.end {
                        sec.format.color = cx.pal.faint;
                        sec.format.font_id.size = (cx.size * 0.78).round();
                        sec.format.valign = Align::Center;
                    }
                }
            }
        }
        self.decos.insert(line, decos);
        if let Some(r) = pre_range {
            for sec in &mut job.sections {
                if sec.byte_range.start.0 >= r.start && sec.byte_range.end.0 <= r.end {
                    sec.format.underline = Stroke::new(stroke::REGULAR, cx.pal.accent);
                }
            }
        }
        job.wrap.max_width = cx.wrap;
        let g = ui.fonts_mut(|f| f.layout_job(job));
        self.galleys.insert(line, Arc::clone(&g));
        g
    }

    pub(super) fn hit(&mut self, ui: &Ui, view: &mut DocView, doc: &Document, cx: &Cx<'_>, at: &Placement, pos: Pos2) -> usize {
        let buf = doc.buffer();
        let y = pos.y - at.origin.y - TOP_MARGIN;
        if y < 0.0 {
            return 0;
        }
        let line = view.heights.line_at(y).min(buf.len_lines().saturating_sub(1));
        let g = self.galley(ui, view, doc, line, cx);
        let local = Vec2::new(pos.x - at.text_left, (y - view.heights.top(line)).min(g.size().y - 1.0).max(0.0));
        let c = g.cursor_from_pos(local);
        let lr = buf.line_range(line);
        lr.start + c.index.0.min(lr.len())
    }

    pub(super) fn caret_rect(&mut self, ui: &Ui, view: &mut DocView, doc: &Document, cx: &Cx<'_>, at: &Placement, pos: usize) -> Rect {
        let buf = doc.buffer();
        let line = buf.char_to_line(pos);
        let g = self.galley(ui, view, doc, line, cx);
        let col = pos - buf.line_to_char(line);
        let r = g.pos_from_cursor(CCursor::new(col));
        r.translate(Vec2::new(at.text_left, at.line_top(view, line)))
    }

    pub(super) fn vertical(
        &mut self,
        ui: &Ui,
        view: &mut DocView,
        doc: &Document,
        cx: &Cx<'_>,
        pos: usize,
        dir: i32,
        x: Option<f32>,
    ) -> (usize, f32) {
        let buf = doc.buffer();
        let line = buf.char_to_line(pos);
        let ls = buf.line_to_char(line);
        let g = self.galley(ui, view, doc, line, cx);
        let (row, rs) = row_of(&g, pos - ls);
        let x = x.unwrap_or_else(|| g.rows.get(row).map_or(0.0, |r| r.x_offset(CharIndex(pos - ls - rs))));
        let (tline, trow) = if dir < 0 {
            if row > 0 {
                (line, row - 1)
            } else if let Some(prev) = Self::visible_neighbor(view, doc, line, -1) {
                let g2 = self.galley(ui, view, doc, prev, cx);
                (prev, g2.rows.len().saturating_sub(1))
            } else {
                return (0, x);
            }
        } else if row + 1 < g.rows.len() {
            (line, row + 1)
        } else if let Some(next) = Self::visible_neighbor(view, doc, line, 1) {
            (next, 0)
        } else {
            return (buf.len_chars(), x);
        };
        let g2 = self.galley(ui, view, doc, tline, cx);
        let Some(r) = g2.rows.get(trow) else { return (buf.line_to_char(tline), x) };
        let col = row_start(&g2, trow) + r.char_at(x).0;
        let lr = buf.line_range(tline);
        (lr.start + col.min(lr.len()), x)
    }
}
