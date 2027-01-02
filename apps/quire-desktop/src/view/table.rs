// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;
use std::rc::Rc;

use egui::text::CCursor;
use egui::{Color32, Ui};
use quire_app::document::Document;
use quire_app::text::Buffer;

use super::line_layout::Cx;
use super::theme_colors::recolor;
use super::{DocView, FastEditor};
use crate::highlight::build_job;

#[derive(Debug, Clone)]
pub(super) struct TableLayout {
    pub(super) first: usize,
    pub(super) last: usize,
    pub(super) separator: usize,
    pub(super) cols: Vec<f32>,
    pub(super) widths: Vec<Vec<f32>>,
}

impl TableLayout {
    fn gap(size: f32) -> f32 {
        size * 1.6
    }

    pub(super) fn width(&self, size: f32) -> f32 {
        self.cols.iter().sum::<f32>() + Self::gap(size) * self.cols.len().saturating_sub(1) as f32
    }
}

pub(super) fn table_range(buf: &Buffer, line: usize) -> Option<(usize, usize, usize)> {
    let is_row = |l: usize| buf.line(l).trim_start().starts_with('|');
    if !is_row(line) {
        return None;
    }
    let (mut a, mut b) = (line, line);
    while a > 0 && is_row(a - 1) {
        a -= 1;
    }
    while b + 1 < buf.len_lines() && is_row(b + 1) {
        b += 1;
    }
    let sep = buf.line(a + 1);
    let t = sep.trim();
    let is_sep = a < b && t.contains("--") && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'));
    is_sep.then_some((a, b, a + 1))
}

fn table_cells(text: &str) -> Vec<Range<usize>> {
    let mut cells = Vec::new();
    let mut start = None;
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'|' && (i == 0 || bytes[i - 1] != b'\\') {
            if let Some(s) = start {
                cells.push(s..i);
            }
            start = Some(i + 1);
        }
    }
    if let Some(s) = start
        && !text[s..].trim().is_empty()
    {
        cells.push(s..text.len());
    }
    cells
        .into_iter()
        .map(|r| {
            let inner = &text[r.clone()];
            let lead = inner.len() - inner.trim_start().len();
            let t = inner.trim();
            r.start + lead..r.start + lead + t.len()
        })
        .collect()
}

pub(super) fn split_sections(job: &mut egui::text::LayoutJob, cuts: &[usize]) {
    let mut out = Vec::with_capacity(job.sections.len() + cuts.len());
    for sec in job.sections.drain(..) {
        let (start, b) = (sec.byte_range.start.0, sec.byte_range.end.0);
        let mut a = start;
        for &c in cuts.iter().filter(|&&c| c > start && c < b) {
            out.push(egui::text::LayoutSection { byte_range: egui::text::ByteIndex(a)..egui::text::ByteIndex(c), ..sec.clone() });
            a = c;
        }
        out.push(egui::text::LayoutSection { byte_range: egui::text::ByteIndex(a)..egui::text::ByteIndex(b), ..sec });
    }
    job.sections = out;
}

pub(super) fn table_row_job(
    mut job: egui::text::LayoutJob,
    text: &str,
    header: bool,
    cx: &Cx<'_>,
    place: Option<(&[f32], &[f32])>,
) -> egui::text::LayoutJob {
    let cells = table_cells(text);
    let cuts: Vec<usize> = cells.iter().flat_map(|r| [r.start, r.end]).collect();
    split_sections(&mut job, &cuts);
    let mut x_end = 0.0;
    let gap = TableLayout::gap(cx.size);
    for sec in &mut job.sections {
        let (a, b) = (sec.byte_range.start.0, sec.byte_range.end.0);
        match cells.iter().position(|c| c.start <= a && b <= c.end && a < b) {
            None => {
                sec.format.font_id.size = 0.5;
                sec.format.color = Color32::TRANSPARENT;
                sec.format.background = Color32::TRANSPARENT;
                sec.format.line_height = None;
            }
            Some(i) => {
                if header {
                    if cx.fonts.bold {
                        sec.format.font_id.family = egui::FontFamily::Name(crate::theme::BOLD.into());
                    }
                    sec.format.color = cx.pal.strong;
                }
                if let Some((cols, own)) = place
                    && a == cells[i].start
                {
                    let target: f32 = cols.iter().take(i).map(|w| w + gap).sum();
                    sec.leading_space = (target - x_end).max(0.0);
                    x_end = target + own.get(i).copied().unwrap_or(0.0);
                }
            }
        }
    }
    job
}

impl FastEditor {
    pub(super) fn table_layout(
        &mut self,
        ui: &Ui,
        view: &mut DocView,
        doc: &Document,
        (first, last, separator): (usize, usize, usize),
        cx: &Cx<'_>,
    ) -> Rc<TableLayout> {
        if let Some(t) = self.tables.get(&first) {
            return Rc::clone(t);
        }
        let mut widths = Vec::new();
        let mut cols: Vec<f32> = Vec::new();
        for line in first..=last {
            if line == separator {
                widths.push(Vec::new());
                continue;
            }
            let (text, local) = Self::line_runs(view, doc, line);
            let mut job = build_job(&text, &local, cx.pal, cx.size, cx.fonts);
            recolor(&mut job, &text, &local, cx);
            let mut job = table_row_job(job, &text, line == first, cx, None);
            job.wrap.max_width = f32::INFINITY;
            let g = ui.fonts_mut(|f| f.layout_job(job));
            let x = |byte: usize| g.pos_from_cursor(CCursor::new(text[..byte].chars().count())).left();
            let row: Vec<f32> = table_cells(&text).iter().map(|c| (x(c.end) - x(c.start)).max(0.0)).collect();
            if cols.len() < row.len() {
                cols.resize(row.len(), 0.0);
            }
            for (c, w) in cols.iter_mut().zip(&row) {
                *c = c.max(*w);
            }
            widths.push(row);
        }
        let t = Rc::new(TableLayout { first, last, separator, cols, widths });
        self.tables.insert(first, Rc::clone(&t));
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_found_and_split_into_cells() {
        let text = "intro\n| Key | Action |\n| --- | :-: |\n| Ctrl+E | Preview |\n|a\\|b| c\nafter";
        let buf = Buffer::from(text);
        assert_eq!(table_range(&buf, 0), None);
        assert_eq!(table_range(&buf, 3), Some((1, 4, 2)));
        let row = "| Ctrl+E |  Preview |";
        let cells: Vec<&str> = table_cells(row).into_iter().map(|r| &row[r]).collect();
        assert_eq!(cells, ["Ctrl+E", "Preview"]);
        let escaped = "|a\\|b| c";
        let cells: Vec<&str> = table_cells(escaped).into_iter().map(|r| &escaped[r]).collect();
        assert_eq!(cells, ["a\\|b", "c"]);
        assert_eq!(table_range(&Buffer::from("| a |\n| b |"), 0), None);
    }
}
