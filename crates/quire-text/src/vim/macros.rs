// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::{Ex, Host, Key, Mode, Outcome, Register, Scratch, VimState, diff_span, undo_cursor};
use crate::{Buffer, Selection, multi};

const MAX_NESTING: usize = 20;
const MAX_KEYS_IN_A_RUN: usize = 200_000;

const KEYS_WITHOUT_A_CHARACTER: [Key; 8] = [Key::Delete, Key::Left, Key::Right, Key::Up, Key::Down, Key::Home, Key::End, Key::PageUp];
const FIRST_PRIVATE_USE_CHAR: u32 = 0xE000;

fn key_char(k: Key) -> char {
    match k {
        Key::Char(c) => c,
        Key::Esc | Key::Ctrl(_) if !matches!(k, Key::Ctrl(c) if c.is_ascii_lowercase()) => '\u{1b}',
        Key::Enter => '\r',
        Key::Backspace => '\u{8}',
        Key::Tab => '\t',
        Key::Ctrl(c) => char::from(c as u8 - b'a' + 1),
        Key::PageDown => char::from_u32(FIRST_PRIVATE_USE_CHAR + KEYS_WITHOUT_A_CHARACTER.len() as u32).unwrap_or('\u{fffd}'),
        k => KEYS_WITHOUT_A_CHARACTER
            .iter()
            .position(|s| *s == k)
            .and_then(|i| char::from_u32(FIRST_PRIVATE_USE_CHAR + i as u32))
            .unwrap_or('\u{fffd}'),
    }
}

fn char_key(c: char) -> Key {
    match c {
        '\u{1b}' => Key::Esc,
        '\r' => Key::Enter,
        '\u{8}' => Key::Backspace,
        '\t' => Key::Tab,
        '\n' => Key::Ctrl('j'),
        '\u{1}'..='\u{1a}' => Key::Ctrl(char::from(c as u8 - 1 + b'a')),
        _ => match (c as u32).checked_sub(FIRST_PRIVATE_USE_CHAR).map(|i| i as usize) {
            Some(i) if i < KEYS_WITHOUT_A_CHARACTER.len() => KEYS_WITHOUT_A_CHARACTER[i],
            Some(i) if i == KEYS_WITHOUT_A_CHARACTER.len() => Key::PageDown,
            _ => Key::Char(c),
        },
    }
}

pub(super) fn to_text(keys: &[Key]) -> String {
    keys.iter().map(|k| key_char(*k)).collect()
}

pub(super) fn to_keys(text: &str) -> Vec<Key> {
    text.chars().map(char_key).collect()
}

pub(super) fn type_key(k: Key, buf: &mut Buffer, sel: &mut Selection, extra: &mut Vec<Selection>) {
    let mut all = extra.clone();
    all.push(*sel);
    all = multi::normalize(all);
    let main = all.iter().position(|s| s.head == sel.head).unwrap_or(0);
    let done = match k {
        Key::Char(c) => Some(multi::insert(&all, &c.to_string())),
        Key::Enter => Some(multi::insert(&all, "\n")),
        Key::Tab => Some(multi::insert(&all, "\t")),
        Key::Backspace => multi::delete_backward(buf, &all, false),
        Key::Delete => multi::delete_forward(buf, &all, false),
        Key::Left | Key::Right => {
            let h = if k == Key::Left { sel.head.saturating_sub(1) } else { (sel.head + 1).min(buf.len_chars()) };
            *sel = Selection::cursor(h);
            extra.clear();
            None
        }
        _ => None,
    };
    if let Some((tx, sels)) = done
        && tx.apply(buf).is_ok()
    {
        *sel = sels.get(main).copied().unwrap_or(*sel);
        *extra = sels.into_iter().enumerate().filter(|(i, _)| *i != main).map(|(_, s)| s).collect();
    }
}

impl VimState {
    pub(super) fn store_macro(&mut self, reg: char, keys: &[Key]) {
        let text = to_text(keys);
        if reg.is_ascii_uppercase() {
            let lower = reg.to_ascii_lowercase();
            let mut r = self.registers.get(&lower).cloned().unwrap_or_default();
            r.text.push_str(&text);
            self.registers.insert(lower, r);
        } else {
            self.registers.insert(if reg == '"' { '"' } else { reg }, Register { text, linewise: false, block: false });
        }
    }

    pub(super) fn run_macro(
        &mut self,
        reg: char,
        count: usize,
        sx: &mut Scratch,
        pos: usize,
        host: &mut dyn Host,
        out: &mut Outcome,
    ) -> usize {
        let reg = if reg == '@' {
            let Some(r) = self.last_macro else {
                self.message = Some("E748: No previously used register".into());
                self.failed = true;
                return pos;
            };
            r
        } else {
            reg.to_ascii_lowercase()
        };
        let Some(text) = self.registers.get(&reg).map(|r| r.text.clone()).filter(|t| !t.is_empty()) else {
            self.message = Some(format!("Nothing in register {reg}"));
            self.failed = true;
            return pos;
        };
        self.last_macro = Some(reg);
        if self.macro_depth >= MAX_NESTING {
            self.message = Some("Macros nested too deep".into());
            self.failed = true;
            return pos;
        }
        let keys = to_keys(&text);
        let start = sx.work.clone();
        let mut buf = start.clone();
        let mut sel = Selection::cursor(pos);
        let mut extra: Vec<Selection> = Vec::new();
        let mut undo: Vec<(Buffer, (usize, usize))> = Vec::new();
        let mut redo: Vec<(Buffer, (usize, usize))> = Vec::new();
        let mut budget = MAX_KEYS_IN_A_RUN;
        self.macro_depth += 1;
        'run: for _ in 0..count.max(1) {
            for k in &keys {
                if budget == 0 {
                    self.message = Some("The macro was stopped: too many keys".into());
                    break 'run;
                }
                budget -= 1;
                self.failed = false;
                let o = self.handle(*k, &buf, sel, host);
                if !o.consumed {
                    type_key(*k, &mut buf, &mut sel, &mut extra);
                    continue;
                }
                if let Some(b) = o.before {
                    sel = b;
                }
                if let Some(tx) = &o.edit {
                    undo.push((buf.clone(), buf.line_col(sel.head)));
                    redo.clear();
                    if tx.apply(&mut buf).is_ok() {
                        sel = tx.selection().unwrap_or(sel).clamp(buf.len_chars());
                    }
                } else if let Some(s) = o.selection {
                    sel = s;
                }
                if let Some(e) = o.extra {
                    extra = e;
                }
                for _ in 0..o.undo {
                    if let Some((text, uh)) = undo.pop() {
                        redo.push((buf.clone(), uh));
                        sel = Selection::cursor(undo_cursor(&buf, &text, uh));
                        buf = text;
                    }
                }
                for _ in 0..o.redo {
                    if let Some((text, _)) = redo.pop() {
                        let uh = buf.line_col(sel.head);
                        undo.push((buf.clone(), uh));
                        sel = Selection::cursor(undo_cursor(&buf, &text, uh));
                        buf = text;
                    }
                }
                if o.undo + o.redo > 0
                    && let Some(s) = self.observe(&buf, sel)
                {
                    sel = s;
                }
                if let Some(c) = o.clipboard {
                    out.clipboard = Some(c);
                }
                if o.paste_clipboard.is_some() {
                    self.message = Some("A macro can't put from the clipboard".into());
                    self.failed = true;
                }
                match o.ex {
                    Some(Ex::Substitute(s)) => {
                        if let Some(t) = host.substitute(&buf, &s) {
                            undo.push((buf.clone(), buf.line_col(sel.head)));
                            let line = s.lines.end.saturating_sub(1);
                            buf = Buffer::from(t.as_str());
                            sel = Selection::cursor(super::motions::first_non_blank(&buf, line.min(super::motions::last_line(&buf))));
                        } else {
                            self.message = Some(format!("Pattern not found: {}", s.pattern));
                            self.failed = true;
                        }
                    }
                    Some(e) => out.ex = Some(e),
                    None => {}
                }
                if self.failed {
                    break 'run;
                }
            }
        }
        self.macro_depth -= 1;
        self.marks_placed_in = Some(buf.clone());
        let (s, oe, ne) = diff_span(&start, &buf);
        if (s, oe, ne) != (s, s, s) {
            sx.replace(s..oe, &buf.slice(s..ne));
            sx.marks_already_follow = true;
        }
        if matches!(self.mode, Mode::Insert | Mode::Replace) {
            out.group = super::Group::Begin;
        }
        if !extra.is_empty() || self.mode == Mode::VisualBlock {
            out.extra = Some(extra);
        }
        if self.mode.visual() {
            self.cursor = sel.head.min(buf.len_chars());
            return self.cursor;
        }
        sel.head
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip_through_register_text() {
        let keys = Key::parse_seq("ihi<CR><Esc><C-r><Left><PageDown><Del>x<Tab><BS>");
        let text = to_text(&keys);
        assert_eq!(&text[..4], "ihi\r");
        assert_eq!(to_keys(&text), keys);
        assert_eq!(to_keys("dd\n"), vec![Key::Char('d'), Key::Char('d'), Key::Ctrl('j')], "a yanked line's break runs as Ctrl-J, down");
    }
}
