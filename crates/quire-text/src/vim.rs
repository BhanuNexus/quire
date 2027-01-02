// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod block;
mod ex;
mod macros;
mod marks;
mod motions;
mod parse;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::ops::Range;

pub use ex::{Ex, Substitute, vim_to_regex};
pub use marks::Marks;
pub use motions::FindKind;

use crate::{Buffer, Selection, Transaction};
use motions as m;
use parse::{Act, Cmd, Motion, ObjKind, Op, Parsed, Simple, Target, TextObj};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    Esc,
    Enter,
    Backspace,
    Delete,
    Tab,
    Ctrl(char),
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
}

impl Key {
    pub fn parse_seq(s: &str) -> Vec<Self> {
        let mut out = Vec::new();
        let mut rest = s;
        while let Some(c) = rest.chars().next() {
            if c == '<'
                && let Some(end) = rest.find('>')
                && end > 1
            {
                let name = &rest[1..end];
                let key = match name {
                    "Esc" => Some(Self::Esc),
                    "CR" | "Enter" => Some(Self::Enter),
                    "BS" => Some(Self::Backspace),
                    "Del" => Some(Self::Delete),
                    "Tab" => Some(Self::Tab),
                    "Left" => Some(Self::Left),
                    "Right" => Some(Self::Right),
                    "Up" => Some(Self::Up),
                    "Down" => Some(Self::Down),
                    "Home" => Some(Self::Home),
                    "End" => Some(Self::End),
                    "PageUp" => Some(Self::PageUp),
                    "PageDown" => Some(Self::PageDown),
                    "lt" => Some(Self::Char('<')),
                    n if n.len() == 3 && n.starts_with("C-") => n[2..].chars().next().map(|c| Self::Ctrl(c.to_ascii_lowercase())),
                    _ => None,
                };
                if let Some(k) = key {
                    out.push(k);
                    rest = &rest[end + 1..];
                    continue;
                }
            }
            out.push(Self::Char(c));
            rest = &rest[c.len_utf8()..];
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Normal,
    Insert,
    Replace,
    Visual,
    VisualLine,
    VisualBlock,
}

impl Mode {
    const fn visual(self) -> bool {
        matches!(self, Self::Visual | Self::VisualLine | Self::VisualBlock)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Group {
    #[default]
    None,
    Begin,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paste {
    pub before: bool,
    pub count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    pub consumed: bool,
    pub edit: Option<Transaction>,
    pub before: Option<Selection>,
    pub selection: Option<Selection>,
    pub undo: usize,
    pub redo: usize,
    pub group: Group,
    pub ex: Option<Ex>,
    pub clipboard: Option<String>,
    pub paste_clipboard: Option<Paste>,
    pub extra: Option<Vec<Selection>>,
}

pub trait Host {
    fn display_row(&mut self, buf: &Buffer, pos: usize, down: bool) -> Option<usize> {
        let _ = (buf, pos, down);
        None
    }

    fn search(&mut self, buf: &Buffer, pattern: &str, from: usize, backward: bool) -> Option<usize> {
        if pattern.is_empty() {
            return None;
        }
        let text = buf.to_string();
        let from_b = buf.char_to_byte(from);
        let hit = if backward {
            let mut end = (from_b + pattern.len()).saturating_sub(1).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text[..end].rfind(pattern).or_else(|| text[from_b..].rfind(pattern).map(|i| i + from_b))
        } else {
            let after = (from_b + text[from_b..].chars().next().map_or(0, char::len_utf8)).min(text.len());
            text[after..].find(pattern).map(|i| i + after).or_else(|| text[..after].find(pattern))
        }?;
        Some(buf.byte_to_char(hit))
    }

    fn page_lines(&self) -> usize {
        20
    }

    fn substitute(&mut self, buf: &Buffer, s: &Substitute) -> Option<String> {
        let mut hit = false;
        let lines: Vec<String> = buf
            .to_string()
            .split('\n')
            .enumerate()
            .map(|(i, line)| {
                if !s.lines.contains(&i) || s.pattern.is_empty() || !line.contains(&s.pattern) {
                    return line.to_string();
                }
                hit = true;
                if s.global { line.replace(&s.pattern, &s.replacement) } else { line.replacen(&s.pattern, &s.replacement, 1) }
            })
            .collect();
        hit.then(|| lines.join("\n"))
    }
}

pub struct PlainHost;

impl Host for PlainHost {}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Register {
    text: String,
    linewise: bool,
    block: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Chars { lines_below: usize, last_col: usize },
    Lines { lines_below: usize },
    Block { lines_below: usize, cols_right: Option<usize> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Recorded {
    cmd: Cmd,
    insert: Option<String>,
    visual: Option<Shape>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InsertKind {
    Plain,
    Open { below: bool },
    Replace,
    Block { top: usize, cursor_after: Option<usize> },
}

#[derive(Debug, Clone)]
struct InsertSession {
    base: Buffer,
    start: usize,
    count: usize,
    kind: InsertKind,
    rec: Option<Recorded>,
}

struct Scratch {
    orig: Buffer,
    work: Buffer,
    changed: Option<(usize, usize, usize)>,
    marks_already_follow: bool,
}

impl Scratch {
    fn new(buf: &Buffer) -> Self {
        Self { orig: buf.clone(), work: buf.clone(), changed: None, marks_already_follow: false }
    }

    fn replace(&mut self, r: Range<usize>, text: &str) {
        let (a, b) = (r.start.min(self.work.len_chars()), r.end.min(self.work.len_chars()));
        if self.work.slice(a..b) == text {
            return;
        }
        let tx = Transaction::replace(a, b, text);
        let _ = tx.apply(&mut self.work);
        let delta = text.chars().count() as isize - (b - a) as isize;
        self.changed = Some(match self.changed {
            None => (a, b, (b as isize + delta) as usize),
            Some((s, oe, ce)) => {
                let end_before = ce.max(b);
                (s.min(a), oe + (end_before - ce), (end_before as isize + delta) as usize)
            }
        });
    }

    fn finish(self) -> Option<Transaction> {
        let (s, oe, ce) = self.changed?;
        let new = self.work.slice(s..ce);
        (self.orig.slice(s..oe) != new).then(|| Transaction::replace(s, oe, new))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Span {
    Chars(Range<usize>),
    Lines(usize, usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Exclusive,
    Inclusive,
    Linewise,
}

pub fn undo_cursor(before: &Buffer, after: &Buffer, uh: (usize, usize)) -> usize {
    let (p, end_before, end_after) = diff_span(before, after);
    let mut l = if p == end_before && p == end_after {
        0
    } else {
        let l = after.char_to_line(p);
        let ends_here = |b: &Buffer| l < b.len_lines() && b.line_range(l).end == p;
        if ends_here(before) && ends_here(after) { l + 1 } else { l }
    }
    .min(m::last_line(after));
    if uh.0 + 1 == l && l > 0 {
        l -= 1;
    }
    if uh.0 == l { m::at_col(after, l, uh.1) } else { m::first_non_blank(after, l) }
}

const AT_LINE_END: usize = usize::MAX;

#[derive(Debug, Clone, Default)]
pub struct VimState {
    mode: Mode,
    keys: Vec<Key>,
    registers: HashMap<char, Register>,
    last_change: Option<Recorded>,
    last_find: Option<(FindKind, char)>,
    last_search: Option<(String, bool)>,
    want_col: Option<usize>,
    anchor: usize,
    cursor: usize,
    last_visual: Option<(Mode, usize, usize)>,
    insert: Option<InsertSession>,
    replaced: Vec<Option<char>>,
    replace_typed: String,
    cmdline: Option<(char, String)>,
    replay: Option<String>,
    message: Option<String>,
    pub indent: String,
    pub tabstop: usize,
    pub marks: Marks,
    marks_placed_in: Option<Buffer>,
    recording: Option<(char, Vec<Key>)>,
    last_macro: Option<char>,
    macro_depth: usize,
    failed: bool,
    to_line_ends: bool,
    block_col: usize,
    editor_has_extra: bool,
    changed_at: Option<marks::Pos>,
}

fn is_jump(mo: &Motion) -> bool {
    matches!(
        mo,
        Motion::GotoFirst
            | Motion::GotoLast
            | Motion::SearchNext { .. }
            | Motion::ParaFwd
            | Motion::ParaBack
            | Motion::MatchPair
            | Motion::Mark { .. }
    )
}

fn line_range(buf: &Buffer, l0: usize, l1: usize) -> Range<usize> {
    m::line_start(buf, l0)..m::next_line_start(buf, l1)
}

fn toggle_case(s: &str, op: Op) -> String {
    match op {
        Op::Lower => s.to_lowercase(),
        Op::Upper => s.to_uppercase(),
        _ => s
            .chars()
            .flat_map(|c| -> Vec<char> {
                if c.is_lowercase() {
                    c.to_uppercase().collect()
                } else if c.is_uppercase() {
                    c.to_lowercase().collect()
                } else {
                    vec![c]
                }
            })
            .collect(),
    }
}

fn leading_ws(buf: &Buffer, line: usize) -> String {
    buf.slice(m::line_start(buf, line)..m::first_non_blank(buf, line))
}

fn typed_text(base: &Buffer, cur: &Buffer) -> String {
    let (p, _, end) = diff_span(base, cur);
    cur.slice(p..end)
}

fn common_bytes<'a>(mut x: impl Iterator<Item = &'a str>, mut y: impl Iterator<Item = &'a str>, rev: bool) -> usize {
    let (mut xa, mut ya): (&[u8], &[u8]) = (b"", b"");
    let mut n = 0;
    loop {
        if xa.is_empty() {
            match x.next() {
                Some(c) => xa = c.as_bytes(),
                None => return n,
            }
            continue;
        }
        if ya.is_empty() {
            match y.next() {
                Some(c) => ya = c.as_bytes(),
                None => return n,
            }
            continue;
        }
        let k = xa.len().min(ya.len());
        let (xs, ys) = if rev { (&xa[xa.len() - k..], &ya[ya.len() - k..]) } else { (&xa[..k], &ya[..k]) };
        if xs != ys {
            let same = if rev {
                xs.iter().rev().zip(ys.iter().rev()).take_while(|(a, b)| a == b).count()
            } else {
                xs.iter().zip(ys).take_while(|(a, b)| a == b).count()
            };
            return n + same;
        }
        n += k;
        if rev {
            xa = &xa[..xa.len() - k];
            ya = &ya[..ya.len() - k];
        } else {
            xa = &xa[k..];
            ya = &ya[k..];
        }
    }
}

pub fn diff_span(a: &Buffer, b: &Buffer) -> (usize, usize, usize) {
    let (ra, rb) = (a.rope(), b.rope());
    let pb = common_bytes(ra.chunks(), rb.chunks(), false);
    let p = a.byte_to_char(pb.min(a.len_bytes()));
    let p_byte = a.char_to_byte(p);
    let room = a.len_bytes().min(b.len_bytes()) - p_byte;
    let sb = common_bytes(ra.chunks_at_byte(ra.len_bytes()).0.reversed(), rb.chunks_at_byte(rb.len_bytes()).0.reversed(), true).min(room);
    let boundary = |buf: &Buffer, at: usize| {
        let c = buf.byte_to_char(at);
        if buf.char_to_byte(c) < at { c + 1 } else { c }
    };
    (p, boundary(a, a.len_bytes() - sb), boundary(b, b.len_bytes() - sb))
}

impl VimState {
    pub fn new() -> Self {
        Self { indent: "  ".into(), tabstop: 8, ..Self::default() }
    }

    pub const fn mode(&self) -> Mode {
        self.mode
    }

    pub fn cmdline(&self) -> Option<String> {
        self.cmdline.as_ref().map(|(c, s)| format!("{c}{s}"))
    }

    pub fn pending(&self) -> String {
        self.keys
            .iter()
            .map(|k| match k {
                Key::Char(c) => c.to_string(),
                Key::Ctrl(c) => format!("^{}", c.to_ascii_uppercase()),
                _ => String::new(),
            })
            .collect()
    }

    pub fn status(&self) -> String {
        if let Some(c) = self.cmdline() {
            return c;
        }
        let mode = match self.mode {
            Mode::Normal => "",
            Mode::Insert => "-- INSERT --",
            Mode::Replace => "-- REPLACE --",
            Mode::Visual => "-- VISUAL --",
            Mode::VisualLine => "-- VISUAL LINE --",
            Mode::VisualBlock => "-- VISUAL BLOCK --",
        };
        let pending = self.pending();
        let mut out = match (mode.is_empty(), pending.is_empty()) {
            (true, _) => pending,
            (false, true) => mode.to_string(),
            (false, false) => format!("{mode}  {pending}"),
        };
        if let Some((r, _)) = &self.recording {
            out = if out.is_empty() { format!("recording @{r}") } else { format!("{out}  recording @{r}") };
        }
        out
    }

    pub fn recording(&self) -> Option<char> {
        self.recording.as_ref().map(|(r, _)| *r)
    }

    pub fn typed(&mut self, text: &str) {
        if self.macro_depth == 0
            && let Some((_, keys)) = self.recording.as_mut()
        {
            keys.extend(text.chars().map(|c| if c == '\n' { Key::Enter } else { Key::Char(c) }));
        }
    }

    pub fn swap_marks(&mut self, next: Marks) -> Marks {
        self.marks_placed_in = None;
        std::mem::replace(&mut self.marks, next)
    }

    fn track(&mut self, buf: &Buffer) {
        match &self.marks_placed_in {
            Some(old) if old.rope() == buf.rope() => {}
            Some(old) => {
                let old = old.clone();
                self.marks.edited(&old, buf);
                self.marks_placed_in = Some(buf.clone());
            }
            None => self.marks_placed_in = Some(buf.clone()),
        }
    }

    pub fn take_message(&mut self) -> Option<String> {
        self.message.take()
    }

    pub const fn typing(&self) -> bool {
        matches!(self.mode, Mode::Insert)
    }

    pub fn reset(&mut self) {
        if self.mode.visual() {
            self.last_visual = Some((self.mode, self.anchor, self.cursor));
        }
        self.to_line_ends = false;
        self.mode = Mode::Normal;
        self.keys.clear();
        self.insert = None;
        self.cmdline = None;
        self.replaced.clear();
    }

    pub fn cursor_pos(&self, buf: &Buffer, sel: Selection) -> usize {
        match self.mode {
            Mode::VisualBlock => self.cursor.min(buf.len_chars()),
            Mode::Visual | Mode::VisualLine if self.visual_selection(buf) == sel => self.cursor.min(buf.len_chars()),
            Mode::Visual | Mode::VisualLine if sel.head > sel.anchor => sel.head - 1,
            _ => sel.head.min(buf.len_chars()),
        }
    }

    pub fn observe(&mut self, buf: &Buffer, sel: Selection) -> Option<Selection> {
        self.sync(buf, sel);
        let want = match self.mode {
            Mode::Normal if self.cmdline.is_none() => Selection::cursor(Self::clamp(buf, sel.head)),
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock => self.visual_selection(buf),
            _ => return None,
        };
        (want != sel).then_some(want)
    }

    fn clamp(buf: &Buffer, pos: usize) -> usize {
        let pos = pos.min(buf.len_chars());
        pos.min(m::line_last(buf, m::line_of(buf, pos)))
    }

    fn visual_selection(&self, buf: &Buffer) -> Selection {
        let len = buf.len_chars();
        let (a, c) = (self.anchor.min(len), self.cursor.min(len));
        if self.mode == Mode::VisualBlock {
            return self.block_rows(buf).0;
        }
        if self.mode == Mode::VisualLine {
            let (la, lc) = (m::line_of(buf, a), m::line_of(buf, c));
            let r = line_range(buf, la.min(lc), la.max(lc));
            return if c >= a { Selection::new(r.start, r.end) } else { Selection::new(r.end, r.start) };
        }
        if c >= a { Selection::new(a, (c + 1).min(len)) } else { Selection::new((a + 1).min(len), c) }
    }

    fn sync(&mut self, buf: &Buffer, sel: Selection) {
        let len = buf.len_chars();
        match self.mode {
            Mode::Normal if !sel.is_empty() && self.cmdline.is_none() => {
                self.mode = Mode::Visual;
                self.adopt(sel);
            }
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock if self.visual_selection(buf) != sel => {
                if sel.is_empty() {
                    self.mode = Mode::Normal;
                } else {
                    self.mode = Mode::Visual;
                    self.adopt(sel);
                }
            }
            _ => {}
        }
        self.anchor = self.anchor.min(len);
        self.cursor = self.cursor.min(len);
    }

    fn adopt(&mut self, sel: Selection) {
        if sel.head > sel.anchor {
            self.anchor = sel.anchor;
            self.cursor = sel.head - 1;
        } else {
            self.anchor = sel.anchor.saturating_sub(1);
            self.cursor = sel.head;
        }
    }

    pub fn handle(&mut self, key: Key, buf: &Buffer, sel: Selection, host: &mut dyn Host) -> Outcome {
        self.track(buf);
        self.sync(buf, sel);
        if self.macro_depth == 0
            && let Some((reg, keys)) = self.recording.as_mut()
        {
            if key == Key::Char('q') && self.keys.is_empty() && self.cmdline.is_none() && !matches!(self.mode, Mode::Insert | Mode::Replace)
            {
                let (reg, keys) = (*reg, std::mem::take(keys));
                self.recording = None;
                self.store_macro(reg, &keys);
                return Outcome { consumed: true, ..Outcome::default() };
            }
            keys.push(key);
        }
        if self.cmdline.is_some() {
            return self.cmdline_key(key, buf, sel, host);
        }
        match self.mode {
            Mode::Insert => match key {
                Key::Esc | Key::Ctrl('[' | 'c') => self.end_insert(buf, sel),
                _ => Outcome::default(),
            },
            Mode::Replace => self.replace_key(key, buf, sel),
            Mode::Normal | Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                self.keys.push(key);
                let visual = self.mode != Mode::Normal;
                let parsed =
                    if visual { parse::parse_visual(&self.keys, self.mode == Mode::VisualBlock) } else { parse::parse_normal(&self.keys) };
                match parsed {
                    Parsed::Incomplete => Outcome { consumed: true, ..Outcome::default() },
                    Parsed::Invalid => {
                        self.keys.clear();
                        Outcome { consumed: true, ..Outcome::default() }
                    }
                    Parsed::Done(cmd) => {
                        self.keys.clear();
                        self.run(&cmd, buf, sel, host)
                    }
                }
            }
        }
    }

    pub fn put_clipboard(&mut self, text: &str, paste: Paste, buf: &Buffer, sel: Selection) -> Outcome {
        self.sync(buf, sel);
        let mut out = Outcome { consumed: true, ..Outcome::default() };
        if text.is_empty() {
            return out;
        }
        let mut sx = Scratch::new(buf);
        let pos = Self::clamp(buf, sel.head);
        let linewise = text.ends_with('\n');
        let pos = Self::put_text(&mut sx, pos, text, linewise, paste.before, paste.count);
        self.finish(sx, pos, &mut out);
        out
    }

    fn run(&mut self, cmd: &Cmd, buf: &Buffer, sel: Selection, host: &mut dyn Host) -> Outcome {
        let mut out = Outcome { consumed: true, ..Outcome::default() };
        let mut sx = Scratch::new(buf);
        let pos = match self.mode {
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock => self.cursor,
            _ => Self::clamp(buf, sel.head),
        };
        let pos = if self.mode == Mode::Normal {
            self.normal(cmd, &mut sx, pos, host, &mut out)
        } else {
            self.visual(cmd, &mut sx, pos, host, &mut out)
        };
        self.finish(sx, pos, &mut out);
        out
    }

    fn finish(&mut self, sx: Scratch, pos: usize, out: &mut Outcome) {
        let buf = sx.work.clone();
        let sel = match self.mode {
            Mode::Normal => Selection::cursor(Self::clamp(&buf, pos)),
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                self.cursor = pos.min(buf.len_chars());
                self.visual_selection(&buf)
            }
            Mode::Insert | Mode::Replace => Selection::cursor(pos.min(buf.len_chars())),
        };
        if self.mode == Mode::VisualBlock {
            out.extra = Some(self.block_rows(&buf).1);
            self.editor_has_extra = true;
        } else if out.extra.as_ref().is_some_and(|e| !e.is_empty()) {
            self.editor_has_extra = true;
        } else if self.editor_has_extra && out.extra.is_none() {
            out.extra = Some(Vec::new());
            self.editor_has_extra = false;
        }
        let span = sx.changed.filter(|_| !sx.marks_already_follow);
        let orig = sx.orig.clone();
        match sx.finish() {
            Some(tx) => {
                if let Some((s, oe, ce)) = span {
                    self.marks.edited_at(&orig, &buf, (s, oe, ce));
                    let at = self.changed_at.take().unwrap_or_else(|| buf.line_col(s.min(buf.len_chars())));
                    self.marks.set('.', at);
                }
                self.marks_placed_in = Some(buf);
                out.edit = Some(tx.with_selection(sel));
            }
            None => out.selection = Some(sel),
        }
        self.changed_at = None;
    }

    fn store(&mut self, reg: Option<char>, text: String, linewise: bool, yank: bool, out: &mut Outcome) {
        self.store_reg(reg, Register { text, linewise, block: false }, yank, out);
    }

    fn store_reg(&mut self, reg: Option<char>, r: Register, yank: bool, out: &mut Outcome) {
        match reg {
            Some('_') => return,
            Some('+' | '*') => out.clipboard = Some(r.text.clone()),
            Some(c @ 'A'..='Z') => {
                let lower = c.to_ascii_lowercase();
                let merged = match self.registers.get(&lower) {
                    Some(old) => {
                        let mut t = old.text.clone();
                        if old.linewise && !t.ends_with('\n') {
                            t.push('\n');
                        }
                        if !old.linewise && r.linewise {
                            t.push('\n');
                        }
                        t.push_str(&r.text);
                        Register { text: t, linewise: old.linewise || r.linewise, block: old.block && r.block }
                    }
                    None => r,
                };
                self.registers.insert(lower, merged.clone());
                self.registers.insert('"', merged);
                return;
            }
            Some(c) if c != '"' => {
                self.registers.insert(c, r.clone());
            }
            _ if yank => {
                self.registers.insert('0', r.clone());
            }
            _ if r.linewise || r.text.contains('\n') => {
                for i in (1..9).rev() {
                    let from = char::from(b'0' + i);
                    if let Some(v) = self.registers.get(&from).cloned() {
                        self.registers.insert(char::from(b'0' + i + 1), v);
                    }
                }
                self.registers.insert('1', r.clone());
            }
            _ => {
                self.registers.insert('-', r.clone());
            }
        }
        self.registers.insert('"', r);
    }

    fn motion(
        &mut self,
        buf: &Buffer,
        pos: usize,
        mo: &Motion,
        count: Option<usize>,
        op: bool,
        host: &mut dyn Host,
    ) -> Option<(usize, Kind)> {
        let n = count.unwrap_or(1);
        let line = m::line_of(buf, pos);
        let last = m::last_line(buf);
        let keeps_col = matches!(
            mo,
            Motion::Up
                | Motion::Down
                | Motion::PageUp
                | Motion::PageDown
                | Motion::HalfPageUp
                | Motion::HalfPageDown
                | Motion::DisplayUp
                | Motion::DisplayDown
        );
        if !keeps_col {
            self.want_col = None;
        }
        let vertical = |s: &mut Self, target: usize| -> usize {
            let col = s.want_col.unwrap_or_else(|| m::col_of(buf, pos));
            s.want_col = Some(col);
            if col == AT_LINE_END { m::line_last(buf, target) } else { m::at_col(buf, target, col) }
        };
        Some(match mo {
            Motion::Left => {
                let ls = m::line_start(buf, line);
                if pos <= ls {
                    return None;
                }
                (pos - n.min(pos - ls), Kind::Exclusive)
            }
            Motion::Right => {
                let limit = if op { m::line_end(buf, line) } else { m::line_last(buf, line) };
                if pos >= limit {
                    return None;
                }
                ((pos + n).min(limit), Kind::Exclusive)
            }
            Motion::Down | Motion::PageDown | Motion::HalfPageDown => {
                let n = match mo {
                    Motion::PageDown => n * host.page_lines(),
                    Motion::HalfPageDown => count.unwrap_or_else(|| (host.page_lines() / 2).max(1)),
                    _ => n,
                };
                if line >= last {
                    return None;
                }
                (vertical(self, (line + n).min(last)), Kind::Linewise)
            }
            Motion::Up | Motion::PageUp | Motion::HalfPageUp => {
                let n = match mo {
                    Motion::PageUp => n * host.page_lines(),
                    Motion::HalfPageUp => count.unwrap_or_else(|| (host.page_lines() / 2).max(1)),
                    _ => n,
                };
                if line == 0 {
                    return None;
                }
                (vertical(self, line.saturating_sub(n)), Kind::Linewise)
            }
            Motion::DisplayDown | Motion::DisplayUp => {
                let down = *mo == Motion::DisplayDown;
                let mut p = pos;
                for _ in 0..n {
                    if let Some(q) = host.display_row(buf, p, down) {
                        p = q;
                    } else {
                        let l = m::line_of(buf, p);
                        let t = if down { (l < last).then_some(l + 1) } else { l.checked_sub(1) };
                        let Some(t) = t else { break };
                        let col = self.want_col.unwrap_or_else(|| m::col_of(buf, pos));
                        self.want_col = Some(col);
                        p = m::at_col(buf, t, col);
                    }
                }
                if p == pos {
                    return None;
                }
                (p, Kind::Exclusive)
            }
            Motion::WordFwd { big } => {
                let t = m::word_fwd(buf, pos, n, *big, op);
                if t == pos {
                    return None;
                }
                (t, Kind::Exclusive)
            }
            Motion::WordBack { big } => {
                let t = m::word_back(buf, pos, n, *big);
                if t == pos {
                    return None;
                }
                (t, Kind::Exclusive)
            }
            Motion::WordEnd { big } => (m::word_end(buf, pos, n, *big, false), Kind::Inclusive),
            Motion::WordEndBack { big } => (m::word_end_back(buf, pos, n, *big), Kind::Inclusive),
            Motion::LineStart => (m::line_start(buf, line), Kind::Exclusive),
            Motion::FirstNonBlank => (m::first_non_blank(buf, line), Kind::Exclusive),
            Motion::LineEnd => {
                let l = (line + n - 1).min(last);
                self.want_col = Some(AT_LINE_END);
                if m::line_is_empty(buf, l) {
                    (m::line_start(buf, l), if l == line { Kind::Exclusive } else { Kind::Inclusive })
                } else {
                    (m::line_end(buf, l) - 1, Kind::Inclusive)
                }
            }
            Motion::NextLineFirst => {
                if line + n > last {
                    return None;
                }
                (m::first_non_blank(buf, line + n), Kind::Linewise)
            }
            Motion::PrevLineFirst => {
                if n > line {
                    return None;
                }
                (m::first_non_blank(buf, line - n), Kind::Linewise)
            }
            Motion::LineFirst => (m::first_non_blank(buf, (line + n - 1).min(last)), Kind::Linewise),
            Motion::GotoFirst => (m::first_non_blank(buf, count.map_or(0, |c| c - 1).min(last)), Kind::Linewise),
            Motion::GotoLast => (m::first_non_blank(buf, count.map_or(last, |c| c - 1).min(last)), Kind::Linewise),
            Motion::ParaFwd | Motion::ParaBack => m::paragraph(buf, pos, n, *mo == Motion::ParaFwd)?,
            Motion::MatchPair => match count {
                Some(c) if c <= 100 => {
                    let l = ((c * (last + 1)).div_ceil(100)).saturating_sub(1);
                    (m::first_non_blank(buf, l), Kind::Linewise)
                }
                Some(_) => return None,
                None => (m::match_pair(buf, pos)?, Kind::Inclusive),
            },
            Motion::Find(k, c) => {
                self.last_find = Some((*k, *c));
                let t = m::find_char(buf, pos, n, *k, *c, false)?;
                (t, if k.forward() { Kind::Inclusive } else { Kind::Exclusive })
            }
            Motion::RepeatFind { reversed: rev } => {
                let (k, c) = self.last_find?;
                let k = if *rev { k.reversed() } else { k };
                let t = m::find_char(buf, pos, n, k, c, true)?;
                (t, if k.forward() { Kind::Inclusive } else { Kind::Exclusive })
            }
            Motion::Mark { name: c, exact } => {
                let at = match c {
                    '<' | '>' => self.last_visual.map(|(_, a, b)| {
                        let (a, b) = (a.min(buf.len_chars()), b.min(buf.len_chars()));
                        buf.line_col(if *c == '<' { a.min(b) } else { a.max(b) })
                    }),
                    _ => self.marks.get(*c),
                };
                let Some((l, col)) = at else {
                    self.message = Some("E20: Mark not set".into());
                    return None;
                };
                let l = if *c == '.' { l.min(last) } else { l };
                if l > last {
                    self.message = Some("E20: Mark not set".into());
                    return None;
                }
                if *exact { (m::at_col(buf, l, col), Kind::Exclusive) } else { (m::first_non_blank(buf, l), Kind::Linewise) }
            }
            Motion::SearchNext { reversed: rev } => {
                let Some((pat, back)) = self.last_search.clone() else {
                    self.message = Some("No previous search".into());
                    return None;
                };
                let backward = back != *rev;
                let mut p = pos;
                for _ in 0..n {
                    let Some(q) = host.search(buf, &pat, p, backward) else {
                        self.message = Some(format!("Pattern not found: {pat}"));
                        return None;
                    };
                    p = q;
                }
                (p, Kind::Exclusive)
            }
        })
    }

    fn motion_span(buf: &Buffer, pos: usize, to: usize, kind: Kind) -> Span {
        let (a, b) = (pos.min(to), pos.max(to));
        match kind {
            Kind::Linewise => Span::Lines(m::line_of(buf, a), m::line_of(buf, b)),
            Kind::Inclusive => Span::Chars(a..(b + 1).min(buf.len_chars())),
            Kind::Exclusive => {
                let (la, lb) = (m::line_of(buf, a), m::line_of(buf, b));
                let ends_in_column_0_of_a_later_line = lb > la && b == m::line_start(buf, lb);
                let starts_in_the_indent = a <= m::first_non_blank(buf, la);
                if ends_in_column_0_of_a_later_line {
                    if starts_in_the_indent {
                        return Span::Lines(la, lb - 1);
                    }
                    return Span::Chars(a..m::line_end(buf, lb - 1));
                }
                Span::Chars(a..b)
            }
        }
    }

    fn object_span(obj: m::Object) -> Span {
        match obj.lines {
            Some((a, b)) => Span::Lines(a, b),
            None => Span::Chars(obj.range),
        }
    }

    fn object(buf: &Buffer, pos: usize, o: TextObj, count: usize) -> Option<m::Object> {
        match o.kind {
            ObjKind::Word(big) => m::word_object(buf, pos, count, big, o.around),
            ObjKind::Quote(q) => m::quote_object(buf, pos, q, o.around),
            ObjKind::Bracket(a, b) => m::bracket_object(buf, pos, a, b, count, o.around),
            ObjKind::Paragraph => Some(m::paragraph_object(buf, pos, count, o.around)),
            ObjKind::Tag => m::tag_object(buf, pos, count, o.around),
        }
    }

    fn apply_op(&mut self, op: Op, span: Span, times: usize, cmd: &Cmd, sx: &mut Scratch, pos: usize, out: &mut Outcome) -> usize {
        let buf = sx.work.clone();
        let (r, linewise, l0, l1) = match span {
            Span::Chars(r) => {
                let (a, b) = (m::line_of(&buf, r.start), m::line_of(&buf, r.end.saturating_sub(1).max(r.start)));
                (r, false, a, b)
            }
            Span::Lines(a, b) => (line_range(&buf, a, b), true, a, b),
        };
        let reg_text = || {
            if linewise {
                let mut t = buf.slice(m::line_start(&buf, l0)..m::line_end(&buf, l1));
                t.push('\n');
                t
            } else {
                buf.slice(r.clone())
            }
        };
        match op {
            Op::Delete => {
                self.store(cmd.reg, reg_text(), linewise, false, out);
                if linewise {
                    out.before = Some(Selection::cursor(m::line_start(&buf, m::line_of(&buf, pos))));
                    let mut range = line_range(&buf, l0, l1);
                    let only_the_break_before_is_left = l1 == m::last_line(&buf) && l0 > 0;
                    if only_the_break_before_is_left {
                        range.start -= 1;
                    }
                    sx.replace(range, "");
                    self.changed_at = Some((l0, 0));
                    let l = l0.min(m::last_line(&sx.work));
                    m::first_non_blank(&sx.work, l)
                } else {
                    sx.replace(r.clone(), "");
                    r.start
                }
            }
            Op::Change => {
                self.store(cmd.reg, reg_text(), linewise, false, out);
                let at = if linewise {
                    let indent = leading_ws(&buf, l0);
                    let s = m::line_start(&buf, l0);
                    sx.replace(s..m::line_end(&buf, l1), &indent);
                    s + indent.chars().count()
                } else {
                    sx.replace(r.clone(), "");
                    r.start
                };
                self.begin_insert(sx, at, 1, InsertKind::Plain, Some(cmd.clone()), out)
            }
            Op::Yank => {
                self.store(cmd.reg, reg_text(), linewise, true, out);
                if linewise { if m::line_of(&buf, pos) == l0 { pos } else { m::at_col(&buf, l0, m::col_of(&buf, pos)) } } else { r.start }
            }
            Op::Indent | Op::Outdent => {
                let unit = if self.indent.is_empty() { "\t".to_string() } else { self.indent.clone() };
                let width = unit.chars().count();
                for l in l0..=l1 {
                    let s = m::line_start(&sx.work, l);
                    if op == Op::Indent {
                        if !m::line_is_empty(&sx.work, l) {
                            sx.replace(s..s, &unit.repeat(times));
                        }
                    } else {
                        let mut e = s;
                        let mut cols = 0;
                        while cols < width * times {
                            match sx.work.char_at(e) {
                                Some(' ') => cols += 1,
                                Some('\t') => cols += width,
                                _ => break,
                            }
                            e += 1;
                        }
                        sx.replace(s..e, "");
                    }
                }
                m::first_non_blank(&sx.work, l0)
            }
            Op::Lower | Op::Upper | Op::ToggleCase => {
                let t = toggle_case(&buf.slice(r.clone()), op);
                sx.replace(r.clone(), &t);
                r.start
            }
        }
    }

    fn begin_insert(&mut self, sx: &mut Scratch, at: usize, count: usize, kind: InsertKind, cmd: Option<Cmd>, out: &mut Outcome) -> usize {
        let rec = cmd.map(|cmd| Recorded { cmd, insert: None, visual: None });
        if let Some(text) = self.replay.clone() {
            let end = Self::insert_text(sx, at, &text, count, kind);
            let ls = m::line_start(&sx.work, m::line_of(&sx.work, end));
            return if end > ls { end - 1 } else { end };
        }
        self.mode = if kind == InsertKind::Replace { Mode::Replace } else { Mode::Insert };
        self.insert = Some(InsertSession { base: sx.work.clone(), start: at, count, kind, rec });
        out.group = Group::Begin;
        at
    }

    fn insert_text(sx: &mut Scratch, at: usize, text: &str, count: usize, kind: InsertKind) -> usize {
        if kind == InsertKind::Replace {
            let line_end = m::line_end(&sx.work, m::line_of(&sx.work, at));
            let n = text.chars().count();
            let end = (at + n).min(line_end);
            let t: String = text.repeat(count);
            sx.replace(at..end.max(at), &t);
            return at + t.chars().count();
        }
        let mut pos = at;
        for i in 0..count {
            if i > 0
                && let InsertKind::Open { .. } = kind
            {
                let l = m::line_of(&sx.work, pos);
                let indent = leading_ws(&sx.work, l);
                let e = m::line_end(&sx.work, l);
                sx.replace(e..e, &format!("\n{indent}"));
                pos = e + 1 + indent.chars().count();
            }
            sx.replace(pos..pos, text);
            pos += text.chars().count();
        }
        pos
    }

    fn end_insert(&mut self, buf: &Buffer, sel: Selection) -> Outcome {
        let mut out = Outcome { consumed: true, group: Group::End, ..Outcome::default() };
        let kind = self.mode;
        self.mode = Mode::Normal;
        let Some(s) = self.insert.take() else {
            out.selection = Some(Selection::cursor(Self::clamp(buf, sel.head)));
            return out;
        };
        let block = match s.kind {
            InsertKind::Block { top, cursor_after } => Some((top, cursor_after)),
            _ => None,
        };
        let typed = match (kind, block) {
            (Mode::Replace, _) => std::mem::take(&mut self.replace_typed),
            (_, Some((top, _))) => {
                let head = sel.head.min(buf.len_chars());
                if head >= top && m::line_of(buf, head) == m::line_of(buf, top) { buf.slice(top..head) } else { String::new() }
            }
            _ => typed_text(&s.base, buf),
        };
        self.replaced.clear();
        let mut sx = Scratch::new(buf);
        let mut pos = sel.head.min(buf.len_chars());
        if let Some((_, Some(ret))) = block {
            self.finish(sx, ret, &mut out);
            if let Some(mut rec) = s.rec {
                rec.insert = Some(typed);
                self.last_change = Some(rec);
            }
            return out;
        }
        if block.is_none() && s.count > 1 && !typed.is_empty() {
            pos = match s.kind {
                InsertKind::Open { .. } => {
                    let e = m::line_end(buf, m::line_of(buf, pos));
                    let indent = leading_ws(&s.base, m::line_of(&s.base, s.start.min(s.base.len_chars())));
                    let t = format!("\n{indent}{typed}").repeat(s.count - 1);
                    sx.replace(e..e, &t);
                    e + t.chars().count()
                }
                _ => Self::insert_text(&mut sx, pos, &typed, s.count - 1, InsertKind::Plain),
            };
        }
        let ls = m::line_start(&sx.work, m::line_of(&sx.work, pos));
        if pos > ls {
            pos -= 1;
        }
        let rests_after_escape = (!typed.is_empty()).then(|| sx.work.line_col(pos));
        if let Some(mut rec) = s.rec {
            rec.insert = Some(typed);
            self.last_change = Some(rec);
        }
        self.finish(sx, pos, &mut out);
        if let Some(at) = rests_after_escape {
            self.marks.set('.', at);
        }
        out
    }

    fn replace_key(&mut self, key: Key, buf: &Buffer, sel: Selection) -> Outcome {
        let mut out = Outcome { consumed: true, ..Outcome::default() };
        let pos = sel.head.min(buf.len_chars());
        let mut sx = Scratch::new(buf);
        let new_pos = match key {
            Key::Esc | Key::Ctrl('[' | 'c') => return self.end_insert(buf, sel),
            Key::Char(c) => {
                let le = m::line_end(buf, m::line_of(buf, pos));
                if pos < le {
                    self.replaced.push(buf.char_at(pos));
                    sx.replace(pos..pos + 1, &c.to_string());
                } else {
                    self.replaced.push(None);
                    sx.replace(pos..pos, &c.to_string());
                }
                self.replace_typed.push(c);
                pos + 1
            }
            Key::Enter => {
                self.replaced.push(None);
                sx.replace(pos..pos, "\n");
                self.replace_typed.push('\n');
                pos + 1
            }
            Key::Backspace => match self.replaced.pop() {
                Some(Some(orig)) => {
                    sx.replace(pos - 1..pos, &orig.to_string());
                    self.replace_typed.pop();
                    pos - 1
                }
                Some(None) => {
                    sx.replace(pos - 1..pos, "");
                    self.replace_typed.pop();
                    pos - 1
                }
                None => {
                    let ls = m::line_start(buf, m::line_of(buf, pos));
                    if pos > ls { pos - 1 } else { pos }
                }
            },
            _ => return Outcome::default(),
        };
        self.finish(sx, new_pos, &mut out);
        out
    }

    fn cmdline_key(&mut self, key: Key, buf: &Buffer, sel: Selection, host: &mut dyn Host) -> Outcome {
        let mut out = Outcome { consumed: true, ..Outcome::default() };
        let Some((prompt, mut text)) = self.cmdline.take() else { return out };
        match key {
            Key::Char(c) => text.push(c),
            Key::Tab => text.push('\t'),
            Key::Backspace if text.is_empty() => return out,
            Key::Backspace => {
                text.pop();
            }
            Key::Esc | Key::Ctrl('[' | 'c') => return out,
            Key::Enter => {
                let pos = Self::clamp(buf, sel.head);
                let mut sx = Scratch::new(buf);
                let pos =
                    if prompt == ':' { self.ex(&text, &mut sx, pos, &mut out) } else { self.search(&text, prompt == '?', buf, pos, host) };
                self.finish(sx, pos, &mut out);
                return out;
            }
            _ => {}
        }
        self.cmdline = Some((prompt, text));
        out
    }

    fn search(&mut self, pattern: &str, backward: bool, buf: &Buffer, pos: usize, host: &mut dyn Host) -> usize {
        let to = self.search_to(pattern, backward, buf, pos, host);
        if to == pos {
            self.failed = true;
        } else {
            self.marks.set('\'', buf.line_col(pos));
        }
        to
    }

    fn search_to(&mut self, pattern: &str, backward: bool, buf: &Buffer, pos: usize, host: &mut dyn Host) -> usize {
        let pat = if pattern.is_empty() {
            let Some((p, _)) = &self.last_search else {
                self.message = Some("No previous search".into());
                return pos;
            };
            p.clone()
        } else {
            pattern.to_string()
        };
        self.last_search = Some((pat, backward));
        self.motion(buf, pos, &Motion::SearchNext { reversed: false }, None, false, host).map_or(pos, |(p, _)| p)
    }

    fn ex(&mut self, text: &str, sx: &mut Scratch, pos: usize, out: &mut Outcome) -> usize {
        let buf = sx.work.clone();
        let visual = self.last_visual.map(|(_, a, c)| {
            let (la, lc) = (m::line_of(&buf, a.min(buf.len_chars())), m::line_of(&buf, c.min(buf.len_chars())));
            (la.min(lc), la.max(lc))
        });
        let marks = ('a'..='z')
            .chain(['.', '\''])
            .filter_map(|c| self.marks.get(c).map(|(l, _)| (c, l)))
            .filter(|(_, l)| *l <= m::last_line(&buf))
            .collect();
        let at = ex::Lines { cur: m::line_of(&buf, pos), last: m::last_line(&buf), visual, marks };
        let cmd = Cmd { reg: None, count: None, act: Act::Do(Simple::Escape) };
        match ex::parse(text, &at) {
            ex::Parsed::Nothing => pos,
            ex::Parsed::Goto(l) => {
                self.marks.set('\'', buf.line_col(pos));
                m::first_non_blank(&buf, l)
            }
            ex::Parsed::DeleteLines(r) => self.apply_op(Op::Delete, Span::Lines(r.start, r.end - 1), 1, &cmd, sx, pos, out),
            ex::Parsed::YankLines(r) => {
                self.apply_op(Op::Yank, Span::Lines(r.start, r.end - 1), 1, &cmd, sx, pos, out);
                pos
            }
            ex::Parsed::Ex(e) => {
                out.ex = Some(e);
                pos
            }
            ex::Parsed::Error(e) => {
                self.message = Some(e);
                pos
            }
        }
    }

    fn normal(&mut self, cmd: &Cmd, sx: &mut Scratch, pos: usize, host: &mut dyn Host, out: &mut Outcome) -> usize {
        let n = cmd.n();
        let buf = sx.work.clone();
        let line = m::line_of(&buf, pos);
        let last = m::last_line(&buf);
        let record = |s: &mut Self| {
            if s.replay.is_none() {
                s.last_change = Some(Recorded { cmd: cmd.clone(), insert: None, visual: None });
            }
        };
        match &cmd.act {
            Act::Move(mo) => match self.motion(&buf, pos, mo, cmd.count, false, host) {
                Some((p, _)) if matches!(mo, Motion::WordFwd { .. } | Motion::WordEnd { .. }) && Self::clamp(&buf, p) == pos => {
                    self.failed = true;
                    pos
                }
                Some((p, _)) => {
                    if is_jump(mo) {
                        self.marks.set('\'', buf.line_col(pos));
                    }
                    p
                }
                None => {
                    self.failed = true;
                    pos
                }
            },
            Act::Select(_) => pos,
            Act::Op(op, target) => {
                let span = match target {
                    Target::Lines => {
                        let vim_does_nothing = n > 1 && line == last;
                        if vim_does_nothing {
                            return pos;
                        }
                        Span::Lines(line, (line + n - 1).min(last))
                    }
                    Target::Object(o) => match Self::object(&buf, pos, *o, n) {
                        Some(obj) => Self::object_span(obj),
                        None => return pos,
                    },
                    Target::Motion(Motion::WordFwd { big }) if *op == Op::Change && m::cls(&buf, pos, *big) != m::Class::Blank => {
                        let e = m::word_end(&buf, pos, n, *big, true);
                        Self::motion_span(&buf, pos, e, Kind::Inclusive)
                    }
                    Target::Motion(mo) => {
                        let Some((to, kind)) = self.motion(&buf, pos, mo, cmd.count, true, host) else {
                            self.failed = true;
                            return pos;
                        };
                        Self::motion_span(&buf, pos, to, kind)
                    }
                };
                if *op != Op::Yank && *op != Op::Change {
                    record(self);
                }
                self.apply_op(*op, span, 1, cmd, sx, pos, out)
            }
            Act::Do(s) => self.simple(*s, cmd, sx, pos, host, out),
        }
    }

    fn simple(&mut self, s: Simple, cmd: &Cmd, sx: &mut Scratch, pos: usize, host: &mut dyn Host, out: &mut Outcome) -> usize {
        let n = cmd.n();
        let buf = sx.work.clone();
        let line = m::line_of(&buf, pos);
        let (ls, le) = (m::line_start(&buf, line), m::line_end(&buf, line));
        let last = m::last_line(&buf);
        let rec = |st: &mut Self| {
            if st.replay.is_none() {
                st.last_change = Some(Recorded { cmd: cmd.clone(), insert: None, visual: None });
            }
        };
        let as_op = |st: &mut Self, sx: &mut Scratch, op: Op, span: Span, out: &mut Outcome| st.apply_op(op, span, 1, cmd, sx, pos, out);
        match s {
            Simple::DelChar => {
                if ls == le {
                    return pos;
                }
                rec(self);
                as_op(self, sx, Op::Delete, Span::Chars(pos..(pos + n).min(le)), out)
            }
            Simple::DelCharBack => {
                if pos == ls {
                    return pos;
                }
                rec(self);
                as_op(self, sx, Op::Delete, Span::Chars(pos - n.min(pos - ls)..pos), out)
            }
            Simple::SubstChar => {
                let end = if ls == le { pos } else { (pos + n).min(le) };
                as_op(self, sx, Op::Change, Span::Chars(pos..end), out)
            }
            Simple::SubstLine => as_op(self, sx, Op::Change, Span::Lines(line, (line + n - 1).min(last)), out),
            Simple::ChangeEnd | Simple::DelEnd => {
                let end = m::line_end(&buf, (line + n - 1).min(last));
                if s == Simple::DelEnd {
                    if end == pos {
                        return pos;
                    }
                    rec(self);
                    as_op(self, sx, Op::Delete, Span::Chars(pos..end), out)
                } else {
                    as_op(self, sx, Op::Change, Span::Chars(pos..end), out)
                }
            }
            Simple::YankLine => as_op(self, sx, Op::Yank, Span::Lines(line, (line + n - 1).min(last)), out),
            Simple::ReplaceChar(c) => {
                if pos + n > le || ls == le {
                    return pos;
                }
                rec(self);
                if c == '\n' {
                    sx.replace(pos..pos + n, "\n");
                    return pos + 1;
                }
                sx.replace(pos..pos + n, &c.to_string().repeat(n));
                pos + n - 1
            }
            Simple::ReplaceMode => {
                self.replace_typed.clear();
                self.replaced.clear();
                if let Some(text) = self.replay.clone() {
                    let end = Self::insert_text(sx, pos, &text, n, InsertKind::Replace);
                    return end.saturating_sub(1).max(ls);
                }
                self.begin_insert(sx, pos, n, InsertKind::Replace, Some(cmd.clone()), out)
            }
            Simple::OpenBelow | Simple::OpenAbove => {
                let indent = leading_ws(&buf, line);
                let at = if s == Simple::OpenBelow {
                    sx.replace(le..le, &format!("\n{indent}"));
                    le + 1 + indent.chars().count()
                } else {
                    sx.replace(ls..ls, &format!("{indent}\n"));
                    ls + indent.chars().count()
                };
                self.begin_insert(sx, at, n, InsertKind::Open { below: s == Simple::OpenBelow }, Some(cmd.clone()), out)
            }
            Simple::Append => {
                let at = if ls == le { pos } else { (pos + 1).min(le) };
                self.begin_insert(sx, at, n, InsertKind::Plain, Some(cmd.clone()), out)
            }
            Simple::AppendEnd => self.begin_insert(sx, le, n, InsertKind::Plain, Some(cmd.clone()), out),
            Simple::Insert => self.begin_insert(sx, pos, n, InsertKind::Plain, Some(cmd.clone()), out),
            Simple::InsertStart => {
                let at = m::first_non_blank(&buf, line);
                self.begin_insert(sx, at, n, InsertKind::Plain, Some(cmd.clone()), out)
            }
            Simple::Put { before } => {
                let reg = cmd.reg.unwrap_or('"');
                if matches!(reg, '+' | '*') {
                    out.paste_clipboard = Some(Paste { before, count: n });
                    return pos;
                }
                let Some(r) = self.registers.get(&reg).cloned() else {
                    self.message = Some(format!("Nothing in register {reg}"));
                    self.failed = true;
                    return pos;
                };
                rec(self);
                if r.block {
                    return self.put_block(sx, pos, &r.text, before, n);
                }
                if r.linewise {
                    self.changed_at = Some((line + usize::from(!before), 0));
                }
                Self::put_text(sx, pos, &r.text, r.linewise, before, n)
            }
            Simple::Join { spaces } => {
                if line >= last {
                    return pos;
                }
                rec(self);
                Self::join(sx, line, n.max(2) - 1, spaces)
            }
            Simple::Undo => {
                out.undo = n;
                pos
            }
            Simple::Redo => {
                out.redo = n;
                pos
            }
            Simple::Repeat => self.repeat(cmd.count, sx, pos, host, out),
            Simple::Visual | Simple::VisualLine | Simple::VisualBlock => {
                self.mode = match s {
                    Simple::Visual => Mode::Visual,
                    Simple::VisualLine => Mode::VisualLine,
                    _ => Mode::VisualBlock,
                };
                self.anchor = pos;
                self.to_line_ends = false;
                self.block_col = block::vcols(&buf, pos, self.tabstop).0;
                pos
            }
            Simple::Reselect => match self.last_visual {
                Some((mode, a, c)) => {
                    self.mode = mode;
                    self.anchor = a.min(buf.len_chars());
                    let c = c.min(buf.len_chars());
                    self.to_line_ends = false;
                    self.block_col = block::vcols(&buf, c, self.tabstop).0;
                    c
                }
                None => pos,
            },
            Simple::Record(r) => {
                if self.macro_depth == 0 {
                    self.recording = Some((r, Vec::new()));
                }
                pos
            }
            Simple::Execute(r) => self.run_macro(r, n, sx, pos, host, out),
            Simple::SetMark(c) => {
                self.marks.set(c, buf.line_col(pos));
                pos
            }
            Simple::ToggleCaseChar => {
                if ls == le {
                    return pos;
                }
                rec(self);
                let end = (pos + n).min(le);
                let t = toggle_case(&buf.slice(pos..end), Op::ToggleCase);
                sx.replace(pos..end, &t);
                end.min(m::line_last(&sx.work, line))
            }
            Simple::Cmdline(c) => {
                self.cmdline = Some((c, String::new()));
                pos
            }
            Simple::Escape
            | Simple::Swap
            | Simple::VisualOp { .. }
            | Simple::BlockInsert { .. }
            | Simple::BlockToLineEnds(_)
            | Simple::SwapToOtherSideOfRow => pos,
            Simple::WriteQuit => {
                out.ex = Some(Ex::WriteQuit);
                pos
            }
            Simple::QuitNow => {
                out.ex = Some(Ex::Quit);
                pos
            }
        }
    }

    fn join(sx: &mut Scratch, line: usize, joins: usize, spaces: bool) -> usize {
        let mut at = m::line_end(&sx.work, line);
        for _ in 0..joins {
            let l = m::line_of(&sx.work, at);
            if l >= m::last_line(&sx.work) {
                break;
            }
            let e = m::line_end(&sx.work, l);
            let next = l + 1;
            let cut_end = if spaces { m::first_non_blank(&sx.work, next) } else { m::line_start(&sx.work, next) };
            let next_empty = cut_end == m::line_end(&sx.work, next);
            let ends_blank = e > m::line_start(&sx.work, l) && sx.work.char_at(e - 1).is_some_and(|c| c == ' ' || c == '\t');
            let sep = if !spaces || next_empty || ends_blank || sx.work.char_at(cut_end) == Some(')') || e == m::line_start(&sx.work, l) {
                ""
            } else {
                " "
            };
            sx.replace(e..cut_end, sep);
            let where_the_lines_met = e;
            at = where_the_lines_met;
        }
        at
    }

    fn put_text(sx: &mut Scratch, pos: usize, text: &str, linewise: bool, before: bool, n: usize) -> usize {
        let buf = sx.work.clone();
        let line = m::line_of(&buf, pos.min(buf.len_chars()));
        if linewise {
            let mut t = text.to_string();
            if !t.ends_with('\n') {
                t.push('\n');
            }
            let rep = t.repeat(n);
            if before {
                let at = m::line_start(&buf, line);
                sx.replace(at..at, &rep);
                return m::first_non_blank(&sx.work, line);
            }
            if line == m::last_line(&buf) {
                let at = buf.len_chars();
                let body = rep.trim_end_matches('\n');
                sx.replace(at..at, &format!("\n{body}"));
            } else {
                let at = m::next_line_start(&buf, line);
                sx.replace(at..at, &rep);
            }
            return m::first_non_blank(&sx.work, line + 1);
        }
        let rep = text.repeat(n);
        let (ls, le) = (m::line_start(&buf, line), m::line_end(&buf, line));
        let at = if before || ls == le { pos } else { (pos + 1).min(le) };
        sx.replace(at..at, &rep);
        if rep.contains('\n') { at } else { (at + rep.chars().count()).saturating_sub(1).max(at) }
    }

    fn repeat(&mut self, count: Option<usize>, sx: &mut Scratch, pos: usize, host: &mut dyn Host, out: &mut Outcome) -> usize {
        let Some(mut rec) = self.last_change.clone() else { return pos };
        if count.is_some() {
            rec.cmd.count = count;
            if let Some(last) = self.last_change.as_mut() {
                last.cmd.count = count;
            }
        }
        self.replay = Some(rec.insert.clone().unwrap_or_default());
        let p = if let Some(shape) = rec.visual {
            let buf = sx.work.clone();
            let line = m::line_of(&buf, pos);
            self.anchor = pos;
            let last = m::last_line(&buf);
            (self.mode, self.cursor) = match shape {
                Shape::Lines { lines_below: lines } => (Mode::VisualLine, m::line_start(&buf, (line + lines).min(last))),
                Shape::Chars { lines_below: 0, last_col: chars } => (Mode::Visual, (pos + chars).min(m::line_last(&buf, line))),
                Shape::Chars { lines_below: lines, last_col: chars } => (Mode::Visual, m::at_col(&buf, (line + lines).min(last), chars)),
                Shape::Block { lines_below: lines, cols_right: cols } => {
                    let col = block::vcols(&buf, pos, self.tabstop).0;
                    self.to_line_ends = cols.is_none();
                    self.block_col = col;
                    let l = (line + lines).min(last);
                    (Mode::VisualBlock, block::at_vcol(&buf, l, col + cols.unwrap_or(0), self.tabstop))
                }
            };
            let c = self.cursor;
            self.visual(&rec.cmd, sx, c, host, out)
        } else {
            self.normal(&rec.cmd, sx, pos, host, out)
        };
        self.replay = None;
        if matches!(self.mode, Mode::Insert | Mode::Replace) {
            self.mode = Mode::Normal;
            self.insert = None;
        }
        out.group = Group::None;
        p
    }

    fn visual(&mut self, cmd: &Cmd, sx: &mut Scratch, pos: usize, host: &mut dyn Host, out: &mut Outcome) -> usize {
        if self.mode == Mode::VisualBlock {
            return self.visual_block(cmd, sx, pos, host, out);
        }
        let buf = sx.work.clone();
        let len = buf.len_chars();
        let n = cmd.n();
        let lines = self.mode == Mode::VisualLine;
        let (a, c) = (self.anchor.min(len), pos.min(len));
        let (lo, hi) = (a.min(c), a.max(c));
        let (l0, l1) = (m::line_of(&buf, lo), m::line_of(&buf, hi));
        let char_range = lo..(hi + 1).min(len);
        let leave = |s: &mut Self| {
            s.last_visual = Some((s.mode, s.anchor, s.cursor));
            s.mode = Mode::Normal;
        };
        let shape = if lines {
            Shape::Lines { lines_below: l1 - l0 }
        } else {
            Shape::Chars { lines_below: l1 - l0, last_col: if l1 == l0 { hi - lo } else { m::col_of(&buf, hi) } }
        };
        let record = |s: &mut Self| {
            if s.replay.is_none() {
                s.last_change = Some(Recorded { cmd: cmd.clone(), insert: None, visual: Some(shape) });
            }
        };
        match &cmd.act {
            Act::Move(mo) => {
                let (p, _) = self.motion(&buf, c, mo, cmd.count, false, host).unwrap_or_else(|| {
                    self.failed = true;
                    (c, Kind::Exclusive)
                });
                if is_jump(mo) && p != c {
                    self.marks.set('\'', buf.line_col(c));
                }
                if *mo == Motion::LineEnd && !lines {
                    return m::line_end(&buf, m::line_of(&buf, p)).min(len.saturating_sub(1)).max(p);
                }
                p
            }
            Act::Select(o) => {
                let Some(obj) = Self::object(&buf, c, *o, n) else { return c };
                if obj.range.is_empty() {
                    return c;
                }
                if let Some((a, b)) = obj.lines {
                    self.mode = Mode::VisualLine;
                    self.anchor = m::at_col(&buf, a, m::col_of(&buf, self.anchor.min(len)));
                    return m::line_start(&buf, b);
                }
                self.anchor = obj.range.start;
                obj.range.end - 1
            }
            Act::Op(..) => c,
            Act::Do(s) => match *s {
                Simple::VisualOp { op, whole_lines } => {
                    let lw = lines || whole_lines;
                    let span = if lw { Span::Lines(l0, l1) } else { Span::Chars(char_range) };
                    if op != Op::Yank {
                        record(self);
                    }
                    let times = if matches!(op, Op::Indent | Op::Outdent) { n } else { 1 };
                    let start = if lw { m::line_start(&buf, l0) } else { lo };
                    leave(self);
                    let p = self.apply_op(op, span, times, cmd, sx, start, out);
                    if op == Op::Yank { if lw { m::line_start(&buf, l0) } else { lo } } else { p }
                }
                Simple::ReplaceChar(ch) => {
                    record(self);
                    let range = if lines { line_range(&buf, l0, l1) } else { char_range };
                    let t: String = buf.slice(range.clone()).chars().map(|x| if x == '\n' { x } else { ch }).collect();
                    sx.replace(range.clone(), &t);
                    leave(self);
                    range.start
                }
                Simple::Join { spaces } => {
                    record(self);
                    leave(self);
                    Self::join(sx, l0, (l1 - l0).max(1), spaces)
                }
                Simple::Put { .. } => {
                    let reg = cmd.reg.unwrap_or('"');
                    let span = if lines { Span::Lines(l0, l1) } else { Span::Chars(char_range) };
                    leave(self);
                    if matches!(reg, '+' | '*') {
                        let p = self.apply_op(Op::Delete, span, 1, &Cmd { reg: Some('_'), ..cmd.clone() }, sx, lo, out);
                        out.paste_clipboard = Some(Paste { before: true, count: n });
                        return p;
                    }
                    let Some(r) = self.registers.get(&reg).cloned() else {
                        self.message = Some(format!("Nothing in register {reg}"));
                        self.failed = true;
                        return lo;
                    };
                    record(self);
                    let to_the_unnamed_register = Cmd { reg: None, ..cmd.clone() };
                    let p = self.apply_op(Op::Delete, span, 1, &to_the_unnamed_register, sx, lo, out);
                    if !lines {
                        if r.linewise {
                            let body = r.text.trim_end_matches('\n');
                            sx.replace(p..p, &format!("\n{body}\n"));
                            return m::first_non_blank(&sx.work, m::line_of(&sx.work, p) + 1);
                        }
                        sx.replace(p..p, &r.text);
                        return (p + r.text.chars().count()).saturating_sub(1).max(p);
                    }
                    let body = r.text.trim_end_matches('\n');
                    if sx.work.is_empty() {
                        sx.replace(0..0, body);
                        0
                    } else if l1 == m::last_line(&buf) && l0 > 0 {
                        let e = sx.work.len_chars();
                        sx.replace(e..e, &format!("\n{body}"));
                        m::first_non_blank(&sx.work, l0)
                    } else {
                        let at = m::line_start(&sx.work, l0);
                        sx.replace(at..at, &format!("{body}\n"));
                        m::first_non_blank(&sx.work, l0)
                    }
                }
                Simple::Swap => {
                    let old = self.anchor;
                    self.anchor = c;
                    old
                }
                Simple::Visual | Simple::VisualLine => {
                    let want = if *s == Simple::Visual { Mode::Visual } else { Mode::VisualLine };
                    if self.mode == want {
                        leave(self);
                    } else {
                        self.mode = want;
                    }
                    c
                }
                Simple::VisualBlock => {
                    self.mode = Mode::VisualBlock;
                    self.to_line_ends = false;
                    self.block_col = block::vcols(&buf, c, self.tabstop).0;
                    c
                }
                Simple::SetMark(ch) => {
                    self.marks.set(ch, buf.line_col(c));
                    c
                }
                Simple::Escape => {
                    leave(self);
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
                        self.anchor = la.min(len);
                        lc.min(len)
                    }
                    None => c,
                },
                _ => c,
            },
        }
    }
}
