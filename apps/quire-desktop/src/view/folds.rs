// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;
use std::rc::Rc;

use quire_app::document::Document;
use quire_app::text::Buffer;

use super::{DocView, FastEditor};

pub(super) type HiddenLines = (u64, Vec<usize>, Rc<Vec<Range<usize>>>);

pub(super) type HeadingLines = Rc<Vec<(usize, u8)>>;

pub(super) fn heading_lines(doc: &Document) -> Vec<(usize, u8)> {
    let buf = doc.buffer();
    doc.extracted().headings.iter().map(|h| (buf.char_to_line(doc.byte_to_char(h.offset)), h.level)).collect()
}

pub(super) fn fold_range(headings: &[(usize, u8)], line: usize, len_lines: usize, blank: impl Fn(usize) -> bool) -> Option<Range<usize>> {
    let i = headings.iter().position(|(l, _)| *l == line)?;
    let level = headings[i].1;
    let mut end = headings[i + 1..].iter().find(|(_, lv)| *lv <= level).map_or(len_lines, |(l, _)| *l);
    while end > line + 1 && blank(end - 1) {
        end -= 1;
    }
    (line + 1 < end).then(|| line + 1..end)
}

pub(super) fn blank_line(buf: &Buffer, line: usize) -> bool {
    buf.line(line).trim().is_empty()
}

impl FastEditor {
    pub(super) fn headings_of(view: &mut DocView, doc: &Document) -> HeadingLines {
        if let Some((rev, h)) = &view.headings
            && *rev == doc.revision()
        {
            return Rc::clone(h);
        }
        let h = Rc::new(heading_lines(doc));
        view.headings = Some((doc.revision(), Rc::clone(&h)));
        h
    }

    pub(super) fn hidden(view: &mut DocView, doc: &Document) -> Rc<Vec<Range<usize>>> {
        if view.folded.is_empty() {
            return Rc::default();
        }
        if let Some((rev, folded, h)) = &view.hidden
            && *rev == doc.revision()
            && *folded == view.folded
        {
            return Rc::clone(h);
        }
        let headings = heading_lines(doc);
        view.folded.retain(|l| headings.iter().any(|(h, _)| h == l));
        let n = doc.buffer().len_lines();
        let mut ranges: Vec<Range<usize>> =
            view.folded.iter().filter_map(|&l| fold_range(&headings, l, n, |x| blank_line(doc.buffer(), x))).collect();
        ranges.sort_by_key(|r| r.start);
        let mut merged: Vec<Range<usize>> = Vec::new();
        for r in ranges {
            match merged.last_mut() {
                Some(m) if r.start <= m.end => m.end = m.end.max(r.end),
                _ => merged.push(r),
            }
        }
        let h = Rc::new(merged);
        view.hidden = Some((doc.revision(), view.folded.clone(), Rc::clone(&h)));
        h
    }

    pub(super) fn is_hidden(view: &mut DocView, doc: &Document, line: usize) -> bool {
        Self::hidden(view, doc).iter().any(|r| r.contains(&line))
    }

    pub(super) fn toggle_fold(view: &mut DocView, doc: &Document, line: usize, cx_row_h: f32) {
        if let Some(i) = view.folded.iter().position(|l| *l == line) {
            let range = fold_range(&heading_lines(doc), line, doc.buffer().len_lines(), |x| blank_line(doc.buffer(), x));
            view.folded.remove(i);
            for l in range.into_iter().flatten() {
                view.heights.set(l, cx_row_h);
            }
        } else {
            view.folded.push(line);
            view.folded.sort_unstable();
        }
        view.hidden = None;
    }

    pub(super) fn reveal_line(view: &mut DocView, doc: &Document, line: usize, row_h: f32) {
        while Self::is_hidden(view, doc, line) {
            let headings = heading_lines(doc);
            let n = doc.buffer().len_lines();
            let Some(&h) = view
                .folded
                .iter()
                .find(|&&h| fold_range(&headings, h, n, |x| blank_line(doc.buffer(), x)).is_some_and(|r| r.contains(&line)))
            else {
                break;
            };
            Self::toggle_fold(view, doc, h, row_h);
        }
    }

    pub(super) fn visible_neighbor(view: &mut DocView, doc: &Document, line: usize, dir: i32) -> Option<usize> {
        let hidden = Self::hidden(view, doc);
        let n = doc.buffer().len_lines();
        let mut l = line;
        loop {
            l = if dir < 0 { l.checked_sub(1)? } else { l + 1 };
            if l >= n {
                return None;
            }
            match hidden.iter().find(|r| r.contains(&l)) {
                Some(r) if dir < 0 => l = r.start,
                Some(r) => l = r.end - 1,
                None => return Some(l),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fold_hides_its_section_up_to_the_next_heading_of_its_level() {
        let h = [(0, 1), (2, 2), (5, 2), (6, 2), (8, 1), (9, 2)];
        assert_eq!(fold_range(&h, 0, 12, |_| false), Some(1..8), "an H1 hides its H2s too");
        assert_eq!(fold_range(&h, 2, 12, |_| false), Some(3..5));
        assert_eq!(fold_range(&h, 5, 12, |_| false), None, "nothing between it and the next H2");
        assert_eq!(fold_range(&h, 8, 12, |_| false), Some(9..12), "the last section runs to the end");
        assert_eq!(fold_range(&h, 4, 12, |_| false), None, "not a heading");
        assert_eq!(fold_range(&h, 2, 12, |l| l == 4), Some(3..4));
    }
}
