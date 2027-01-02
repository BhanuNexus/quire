// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use unicode_width::UnicodeWidthChar;

use super::motions as m;
use super::parse::{Act, Cmd, Motion, Op, Simple};
use super::{Group, Host, InsertKind, InsertSession, Mode, Outcome, Recorded, Register, Scratch, Shape, VimState, toggle_case};
use crate::{Buffer, Selection};

pub(super) fn width(c: char, col: usize, tabstop: usize) -> usize {
    if c == '\t' {
        let ts = tabstop.max(1);
        ts - col % ts
    } else {
        c.width().unwrap_or(1)
    }
}

pub(super) struct Cell {
    at: usize,
    col: usize,
    width: usize,
}

impl Cell {
    const fn end_col(&self) -> usize {
        self.col + self.width
    }

    fn covers_or_is_right_of(&self, col: usize) -> bool {
        col < self.col + self.width.max(1)
    }
}

pub(super) fn cells(buf: &Buffer, line: usize, tabstop: usize) -> Vec<Cell> {
    let (s, e) = (m::line_start(buf, line), m::line_end(buf, line));
    let mut col = 0;
    let mut out = Vec::with_capacity(e - s);
    for (i, c) in buf.rope().slice(s..e).chars().enumerate() {
        let w = width(c, col, tabstop);
        out.push(Cell { at: s + i, col, width: w });
        col += w;
    }
    out
}

pub(super) fn vcols(buf: &Buffer, pos: usize, tabstop: usize) -> (usize, usize) {
    let line = m::line_of(buf, pos);
    let cs = cells(buf, line, tabstop);
    if let Some(c) = cs.iter().find(|c| c.at == pos) {
        return (c.col, c.col + c.width.max(1) - 1);
    }
    let past_the_last_char = cs.last().map_or(0, Cell::end_col);
    (past_the_last_char, past_the_last_char)
}

pub(super) fn at_vcol(buf: &Buffer, line: usize, col: usize, tabstop: usize) -> usize {
    let cs = cells(buf, line, tabstop);
    cs.iter().find(|c| c.covers_or_is_right_of(col)).or_else(|| cs.last()).map_or_else(|| m::line_start(buf, line), |c| c.at)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Cut {
    pub start: usize,
    pub end: usize,
    pub cols_cut_left: usize,
    pub cols_cut_right: usize,
    pub ends_before_block: bool,
    pub text: String,
    pub line_width: usize,
}

pub(super) fn cut(buf: &Buffer, line: usize, left: usize, right: Option<usize>, tabstop: usize) -> Cut {
    let cs = cells(buf, line, tabstop);
    let line_width = cs.last().map_or(0, Cell::end_col);
    let le = m::line_end(buf, line);
    let Some(first) = cs.iter().position(|c| c.end_col() > left || (c.width == 0 && c.col >= left)) else {
        return Cut { start: le, end: le, cols_cut_left: 0, cols_cut_right: 0, ends_before_block: true, text: String::new(), line_width };
    };
    let last = right.map_or(cs.len(), |r| cs.iter().position(|c| c.col > r).unwrap_or(cs.len()));
    let start = cs[first].at;
    let end = if last < cs.len() { cs[last].at } else { le };
    let pre = left.saturating_sub(cs[first].col);
    let post = match (right, last.checked_sub(1).and_then(|i| cs.get(i))) {
        (Some(r), Some(c)) if last > first && c.end_col() > r + 1 => c.end_col() - r - 1,
        _ => 0,
    };
    let mut text = String::new();
    for (k, c) in cs[first..last.max(first)].iter().enumerate() {
        let lo = c.col.max(left);
        let end = c.end_col();
        let hi = right.map_or(end, |r| end.min(r + 1));
        let split = (k == 0 && pre > 0) || (k + first + 1 == last && post > 0);
        if split {
            text.push_str(&" ".repeat(hi.saturating_sub(lo)));
        } else if let Some(ch) = buf.char_at(c.at) {
            text.push(ch);
        }
    }
    Cut { start, end, cols_cut_left: pre, cols_cut_right: post, ends_before_block: false, text, line_width }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Geom {
    pub l0: usize,
    pub l1: usize,
    pub left: usize,
    pub right: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Insert {
    Before,
    After,
    Change,
}

fn spaces(n: usize) -> String {
    " ".repeat(n)
}

fn text_width(s: &str, tabstop: usize) -> usize {
    s.chars().fold(0, |col, c| col + width(c, col, tabstop))
}

impl VimState {
    pub(super) fn block_geom(&self, buf: &Buffer) -> Geom {
        let len = buf.len_chars();
        let (a, c) = (self.anchor.min(len), self.cursor.min(len));
        let (la, lc) = (m::line_of(buf, a), m::line_of(buf, c));
        let ((a0, a1), (c0, c1)) = (vcols(buf, a, self.tabstop), vcols(buf, c, self.tabstop));
        Geom { l0: la.min(lc), l1: la.max(lc), left: a0.min(c0), right: (!self.to_line_ends).then(|| a1.max(c1)) }
    }

    pub(super) fn block_rows(&self, buf: &Buffer) -> (Selection, Vec<Selection>) {
        let g = self.block_geom(buf);
        let cur_line = m::line_of(buf, self.cursor.min(buf.len_chars()));
        let mut main = Selection::cursor(self.cursor.min(buf.len_chars()));
        let mut rest = Vec::new();
        for l in g.l0..=g.l1 {
            let c = cut(buf, l, g.left, g.right, self.tabstop);
            if c.ends_before_block {
                continue;
            }
            let s = Selection::new(c.start, c.end);
            if l == cur_line {
                main = s;
            } else {
                rest.push(s);
            }
        }
        (main, rest)
    }

    fn block_cut(&mut self, sx: &mut Scratch, g: Geom, reg: Option<char>, keep: bool, out: &mut Outcome) -> Vec<Option<usize>> {
        let rows: Vec<String> = (g.l0..=g.l1).map(|l| cut(&sx.work, l, g.left, g.right, self.tabstop).text).collect();
        self.store_reg(reg, Register { text: rows.join("\n"), linewise: false, block: true }, keep, out);
        let mut at = Vec::new();
        for l in g.l0..=g.l1 {
            let c = cut(&sx.work, l, g.left, g.right, self.tabstop);
            if c.ends_before_block {
                at.push(None);
                continue;
            }
            if !keep {
                sx.replace(c.start..c.end, &spaces(c.cols_cut_left + c.cols_cut_right));
            }
            at.push(Some(c.start + c.cols_cut_left));
        }
        at
    }

    fn block_corner(&self, buf: &Buffer, g: Geom) -> usize {
        at_vcol(buf, g.l0, g.left, self.tabstop)
    }

    fn split_into_spaces_at(&self, sx: &mut Scratch, pos: usize, cols: usize) -> usize {
        if cols == 0 {
            return pos;
        }
        let (c0, c1) = vcols(&sx.work, pos, self.tabstop);
        sx.replace(pos..pos + 1, &spaces(c1 + 1 - c0));
        pos + cols
    }

    fn block_insert(&mut self, sx: &mut Scratch, g: Geom, how: Insert, cmd: &Cmd, shape: Shape, out: &mut Outcome) -> usize {
        let mut cursors = Vec::new();
        let corner = self.block_corner(&sx.work, g);
        if how == Insert::Change {
            cursors = self.block_cut(sx, g, cmd.reg, false, out).into_iter().flatten().collect();
        } else {
            for l in g.l0..=g.l1 {
                let at = match (how, g.right) {
                    (Insert::After, None) => Some(m::line_end(&sx.work, l)),
                    (Insert::After, Some(r)) => {
                        let c = cut(&sx.work, l, r + 1, None, self.tabstop);
                        if c.ends_before_block {
                            let e = m::line_end(&sx.work, l);
                            let pad = (r + 1).saturating_sub(c.line_width);
                            sx.replace(e..e, &spaces(pad));
                            Some(e + pad)
                        } else {
                            Some(self.split_into_spaces_at(sx, c.start, c.cols_cut_left))
                        }
                    }
                    _ => {
                        let c = cut(&sx.work, l, g.left, None, self.tabstop);
                        if c.ends_before_block {
                            let ends_right_where_the_block_starts = c.line_width == g.left;
                            ends_right_where_the_block_starts.then(|| m::line_end(&sx.work, l))
                        } else {
                            Some(self.split_into_spaces_at(sx, c.start, c.cols_cut_left))
                        }
                    }
                };
                cursors.extend(at);
            }
        }
        self.last_visual = Some((Mode::VisualBlock, self.anchor, self.cursor));
        self.mode = Mode::Normal;
        let Some(&top) = cursors.first() else { return corner };
        let ret = match how {
            Insert::Before => Some(top),
            Insert::After => Some(corner),
            Insert::Change => None,
        };
        let rec = Recorded { cmd: cmd.clone(), insert: None, visual: Some(shape) };
        if let Some(text) = self.replay.clone() {
            let n = text.chars().count();
            let bottom_row_first = cursors.iter().rev();
            for at in bottom_row_first {
                sx.replace(*at..*at, &text);
            }
            return ret.unwrap_or_else(|| (top + n).saturating_sub(1).max(top));
        }
        if self.replay.is_none() {
            self.last_change = Some(rec.clone());
        }
        self.mode = Mode::Insert;
        self.insert = Some(InsertSession {
            base: sx.work.clone(),
            start: top,
            count: 1,
            kind: InsertKind::Block { top, cursor_after: ret },
            rec: Some(rec),
        });
        out.group = Group::Begin;
        out.extra = Some(cursors[1..].iter().map(|p| Selection::cursor(*p)).collect());
        top
    }

    pub(super) fn put_block(&self, sx: &mut Scratch, pos: usize, text: &str, before: bool, n: usize) -> usize {
        let line = m::line_of(&sx.work, pos);
        let col = if before || m::line_is_empty(&sx.work, line) {
            vcols(&sx.work, pos, self.tabstop).0
        } else {
            vcols(&sx.work, pos, self.tabstop).1 + 1
        };
        let rows: Vec<String> = text.split('\n').map(|r| r.repeat(n.max(1))).collect();
        let wide = rows.iter().map(|r| text_width(r, self.tabstop)).max().unwrap_or(0);
        let mut first = None;
        for (i, row) in rows.iter().enumerate() {
            let l = line + i;
            if l > m::last_line(&sx.work) {
                let e = sx.work.len_chars();
                sx.replace(e..e, "\n");
            }
            let c = cut(&sx.work, l, col, None, self.tabstop);
            let at = if c.ends_before_block {
                let e = m::line_end(&sx.work, l);
                let pad = col.saturating_sub(c.line_width);
                sx.replace(e..e, &spaces(pad));
                sx.replace(e + pad..e + pad, row);
                e + pad
            } else {
                let at = self.split_into_spaces_at(sx, c.start, c.cols_cut_left);
                let w = text_width(row, self.tabstop);
                sx.replace(at..at, &format!("{row}{}", spaces(wide.saturating_sub(w))));
                at
            };
            first.get_or_insert(at);
        }
        first.unwrap_or(pos)
    }

    pub(super) fn visual_block(&mut self, cmd: &Cmd, sx: &mut Scratch, c: usize, host: &mut dyn Host, out: &mut Outcome) -> usize {
        let buf = sx.work.clone();
        let ts = self.tabstop;
        let g = self.block_geom(&buf);
        let shape = Shape::Block { lines_below: g.l1 - g.l0, cols_right: g.right.map(|r| r.saturating_sub(g.left)) };
        let leave = |s: &mut Self| {
            s.last_visual = Some((Mode::VisualBlock, s.anchor, s.cursor));
            s.mode = Mode::Normal;
            s.to_line_ends = false;
        };
        let record = |s: &mut Self| {
            if s.replay.is_none() {
                s.last_change = Some(Recorded { cmd: cmd.clone(), insert: None, visual: Some(shape) });
            }
        };
        match &cmd.act {
            Act::Move(mo) => {
                let Some((p, _)) = self.motion(&buf, c, mo, cmd.count, false, host) else {
                    self.failed = true;
                    return c;
                };
                if super::is_jump(mo) && p != c {
                    self.marks.set('\'', buf.line_col(c));
                }
                match mo {
                    Motion::LineEnd => {
                        self.to_line_ends = true;
                        p
                    }
                    Motion::Up
                    | Motion::Down
                    | Motion::PageUp
                    | Motion::PageDown
                    | Motion::HalfPageUp
                    | Motion::HalfPageDown
                    | Motion::DisplayUp
                    | Motion::DisplayDown => {
                        let l = m::line_of(&buf, p);
                        if self.to_line_ends { m::line_last(&buf, l) } else { at_vcol(&buf, l, self.block_col, ts) }
                    }
                    _ => {
                        self.to_line_ends = false;
                        self.block_col = vcols(&buf, p, ts).0;
                        p
                    }
                }
            }
            Act::Select(_) | Act::Op(..) => c,
            Act::Do(s) => match *s {
                Simple::Escape | Simple::VisualBlock => {
                    leave(self);
                    c
                }
                Simple::Visual | Simple::VisualLine => {
                    self.mode = if *s == Simple::Visual { Mode::Visual } else { Mode::VisualLine };
                    self.to_line_ends = false;
                    c
                }
                Simple::Swap => {
                    let old = self.anchor;
                    self.anchor = c;
                    self.block_col = vcols(&buf, old, ts).0;
                    old
                }
                Simple::SwapToOtherSideOfRow => {
                    let a = self.anchor.min(buf.len_chars());
                    let (ac, cc) = (vcols(&buf, a, ts).0, vcols(&buf, c, ts).0);
                    self.anchor = at_vcol(&buf, m::line_of(&buf, a), cc, ts);
                    let to = at_vcol(&buf, m::line_of(&buf, c), ac, ts);
                    self.block_col = vcols(&buf, to, ts).0;
                    to
                }
                Simple::SetMark(ch) => {
                    self.marks.set(ch, buf.line_col(c));
                    c
                }
                Simple::Cmdline(_) => {
                    leave(self);
                    self.cmdline = Some((':', "'<,'>".into()));
                    c
                }
                Simple::Reselect => match self.last_visual {
                    Some((mode, la, lc)) => {
                        self.last_visual = Some((self.mode, self.anchor, c));
                        self.mode = mode;
                        self.anchor = la.min(buf.len_chars());
                        lc.min(buf.len_chars())
                    }
                    None => c,
                },
                Simple::VisualOp { op: Op::Indent, .. } => {
                    record(self);
                    let unit = if self.indent.is_empty() { "\t".to_string() } else { self.indent.clone() };
                    for l in g.l0..=g.l1 {
                        let k = cut(&sx.work, l, g.left, None, ts);
                        if !k.ends_before_block {
                            let at = self.split_into_spaces_at(sx, k.start, k.cols_cut_left);
                            sx.replace(at..at, &unit.repeat(cmd.n()));
                        }
                    }
                    leave(self);
                    self.block_corner(&sx.work, g)
                }
                Simple::VisualOp { whole_lines: true, .. } => {
                    self.mode = Mode::VisualLine;
                    self.to_line_ends = false;
                    self.visual(cmd, sx, c, host, out)
                }
                Simple::BlockToLineEnds(op) => {
                    self.to_line_ends = true;
                    let g = self.block_geom(&buf);
                    self.block_op(op, g, cmd, Shape::Block { lines_below: g.l1 - g.l0, cols_right: None }, sx, out)
                }
                Simple::VisualOp { op, whole_lines: false } => self.block_op(op, g, cmd, shape, sx, out),
                Simple::BlockInsert { append } => {
                    let how = if append { Insert::After } else { Insert::Before };
                    self.block_insert(sx, g, how, cmd, shape, out)
                }
                Simple::ReplaceChar(ch) => {
                    record(self);
                    for l in g.l0..=g.l1 {
                        let k = cut(&sx.work, l, g.left, g.right, ts);
                        if k.ends_before_block {
                            continue;
                        }
                        let cols = text_width(&k.text, ts);
                        let inner = if ch == '\t' || ch == '\n' { k.text.clone() } else { ch.to_string().repeat(cols) };
                        sx.replace(k.start..k.end, &format!("{}{inner}{}", spaces(k.cols_cut_left), spaces(k.cols_cut_right)));
                    }
                    leave(self);
                    self.block_corner(&sx.work, g)
                }
                Simple::Join { spaces } => {
                    record(self);
                    leave(self);
                    Self::join(sx, g.l0, (g.l1 - g.l0).max(1), spaces)
                }
                Simple::Put { .. } => {
                    let reg = cmd.reg.unwrap_or('"');
                    let r = self.registers.get(&reg).cloned();
                    leave(self);
                    if matches!(reg, '+' | '*') {
                        self.block_cut(sx, g, Some('_'), false, out);
                        out.paste_clipboard = Some(super::Paste { before: true, count: cmd.n() });
                        return self.block_corner(&sx.work, g);
                    }
                    let Some(r) = r else {
                        self.message = Some(format!("Nothing in register {reg}"));
                        self.failed = true;
                        return self.block_corner(&buf, g);
                    };
                    record(self);
                    let at = self.block_cut(sx, g, None, false, out);
                    let corner = self.block_corner(&sx.work, g);
                    if r.block {
                        return self.put_block(sx, corner, &r.text, true, 1);
                    }
                    if !r.linewise && !r.text.contains('\n') {
                        let mut shift = 0;
                        for p in at.into_iter().flatten() {
                            sx.replace(p + shift..p + shift, &r.text);
                            shift += r.text.chars().count();
                        }
                        return corner;
                    }
                    Self::put_text(sx, corner, &r.text, r.linewise, true, 1)
                }
                _ => c,
            },
        }
    }

    fn block_op(&mut self, op: Op, g: Geom, cmd: &Cmd, shape: Shape, sx: &mut Scratch, out: &mut Outcome) -> usize {
        let ts = self.tabstop;
        if op != Op::Yank && self.replay.is_none() && op != Op::Change {
            self.last_change = Some(Recorded { cmd: cmd.clone(), insert: None, visual: Some(shape) });
        }
        let leave = |s: &mut Self| {
            s.last_visual = Some((Mode::VisualBlock, s.anchor, s.cursor));
            s.mode = Mode::Normal;
            s.to_line_ends = false;
        };
        match op {
            Op::Delete | Op::Yank => {
                self.block_cut(sx, g, cmd.reg, op == Op::Yank, out);
                leave(self);
                self.block_corner(&sx.work, g)
            }
            Op::Change => self.block_insert(sx, g, Insert::Change, cmd, shape, out),
            Op::Lower | Op::Upper | Op::ToggleCase => {
                for l in g.l0..=g.l1 {
                    let k = cut(&sx.work, l, g.left, g.right, ts);
                    let (s, e) = (k.start + usize::from(k.cols_cut_left > 0), k.end.saturating_sub(usize::from(k.cols_cut_right > 0)));
                    if !k.ends_before_block && s < e {
                        let t = toggle_case(&sx.work.slice(s..e), op);
                        sx.replace(s..e, &t);
                    }
                }
                leave(self);
                self.block_corner(&sx.work, g)
            }
            Op::Indent | Op::Outdent => {
                leave(self);
                self.block_corner(&sx.work, g)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_count_tabs_and_wide_chars() {
        let b = Buffer::from("ab\tc\n日本語x");
        assert_eq!(vcols(&b, 2, 8), (2, 7), "a tab reaches the next stop");
        assert_eq!(vcols(&b, 3, 8), (8, 8));
        assert_eq!(vcols(&b, 6, 8), (2, 3), "wide chars take two columns");
        assert_eq!(at_vcol(&b, 1, 3, 8), 6);
        assert_eq!(at_vcol(&b, 1, 40, 8), 8, "past the end: the last char");
        let c = cut(&b, 0, 1, Some(3), 8);
        assert_eq!((c.start, c.end, c.cols_cut_left, c.cols_cut_right, c.text.as_str()), (1, 3, 0, 4, "b  "));
        let c = cut(&b, 1, 1, Some(2), 8);
        assert_eq!((c.start, c.end, c.cols_cut_left, c.cols_cut_right, c.text.as_str()), (5, 7, 1, 1, "  "));
        assert!(cut(&b, 0, 9, None, 8).ends_before_block);
        assert_eq!(cut(&b, 1, 2, None, 8).text, "本語x");
    }
}
