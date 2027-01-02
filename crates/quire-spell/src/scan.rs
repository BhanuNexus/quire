// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LineContext {
    block: Block,
    past_first_line: bool,
    paragraph: bool,
    indented_code: bool,
    in_list: bool,
    dashes_open_front_matter: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Block {
    Normal,
    FrontMatter,
    Fence { marker: u8, len: u8 },
    Math,
    Comment,
}

const TAB_STOP: usize = 4;
const CODE_INDENT: usize = 4;

impl Default for LineContext {
    fn default() -> Self {
        Self::new()
    }
}

impl LineContext {
    pub const fn new() -> Self {
        Self {
            block: Block::Normal,
            past_first_line: false,
            paragraph: false,
            indented_code: false,
            in_list: false,
            dashes_open_front_matter: true,
        }
    }

    pub fn for_document(text: &str) -> Self {
        Self { dashes_open_front_matter: quire_markdown::frontmatter::fences(text).is_some(), ..Self::new() }
    }

    pub fn in_block(self) -> bool {
        !matches!(self.block, Block::Normal)
    }

    pub fn advance(&mut self, line: &str) -> bool {
        let first = !self.past_first_line;
        self.past_first_line = true;
        let mut line = line.strip_suffix('\n').unwrap_or(line);
        line = line.strip_suffix('\r').unwrap_or(line);
        let opens_front_matter = first && self.dashes_open_front_matter && quire_markdown::frontmatter::is_opening_line(line);
        if first {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }

        match self.block {
            Block::Normal => {}
            Block::FrontMatter => {
                if quire_markdown::frontmatter::is_closing_line(line) {
                    self.end_block();
                }
                return false;
            }
            Block::Fence { marker, len } => {
                if is_fence_close(strip_quotes(line.trim_start()), marker, len) {
                    self.end_block();
                }
                return false;
            }
            Block::Math => {
                if line.contains("$$") {
                    self.end_block();
                }
                return false;
            }
            Block::Comment => {
                if line.contains("-->") {
                    self.end_block();
                }
                return false;
            }
        }

        if opens_front_matter {
            self.block = Block::FrontMatter;
            return false;
        }
        if line.trim().is_empty() {
            self.paragraph = false;
            return false;
        }

        let indent = indent_width(line);
        if indent >= CODE_INDENT && (self.indented_code || (!self.paragraph && !self.in_list)) {
            self.indented_code = true;
            return false;
        }
        self.indented_code = false;

        let content = strip_quotes(line.trim_start());
        if let Some((marker, len)) = fence_open(content) {
            self.block = Block::Fence { marker, len };
            self.paragraph = false;
            return false;
        }
        if let Some(rest) = content.strip_prefix("$$") {
            if !rest.contains("$$") {
                self.block = Block::Math;
            }
            self.paragraph = false;
            return false;
        }
        if let Some(rest) = content.strip_prefix("<!--")
            && !rest.contains("-->")
        {
            self.block = Block::Comment;
            self.paragraph = false;
            return false;
        }

        if is_list_item(content) {
            self.in_list = true;
        } else if indent < 2 && !self.paragraph && !line.trim_start().starts_with('>') {
            self.in_list = false;
        }
        self.paragraph = !is_heading(content);
        true
    }

    fn end_block(&mut self) {
        self.block = Block::Normal;
        self.paragraph = false;
    }
}

fn indent_width(line: &str) -> usize {
    let mut width = 0;
    for b in line.bytes() {
        match b {
            b' ' => width += 1,
            b'\t' => width += TAB_STOP - width % TAB_STOP,
            _ => break,
        }
    }
    width
}

fn strip_quotes(mut s: &str) -> &str {
    while let Some(rest) = s.strip_prefix('>') {
        s = rest.trim_start();
    }
    s
}

fn fence_open(s: &str) -> Option<(u8, u8)> {
    let marker = *s.as_bytes().first()?;
    if marker != b'`' && marker != b'~' {
        return None;
    }
    let len = s.bytes().take_while(|&b| b == marker).count();
    if len < 3 {
        return None;
    }
    let is_inline_code = marker == b'`' && s[len..].contains('`');
    if is_inline_code {
        return None;
    }
    Some((marker, u8::try_from(len).unwrap_or(u8::MAX)))
}

fn is_fence_close(s: &str, marker: u8, open_len: u8) -> bool {
    let len = s.bytes().take_while(|&b| b == marker).count();
    len >= 3 && len >= usize::from(open_len) && s[len..].trim().is_empty()
}

fn is_list_item(s: &str) -> bool {
    let b = s.as_bytes();
    match b.first() {
        Some(b'-' | b'*' | b'+') => matches!(b.get(1), None | Some(b' ' | b'\t')),
        Some(c) if c.is_ascii_digit() => {
            let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
            digits <= 9 && matches!(b.get(digits), Some(b'.' | b')')) && matches!(b.get(digits + 1), None | Some(b' ' | b'\t'))
        }
        _ => false,
    }
}

fn is_heading(s: &str) -> bool {
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes) && matches!(s.as_bytes().get(hashes), None | Some(b' ' | b'\t'))
}

fn is_chunk_delim(c: char) -> bool {
    c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '"' | '`' | '|' | '*' | '“' | '”' | '«' | '»')
}

pub(crate) fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F | 0x200C | 0x200D)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || is_mark(c)
}

fn is_apostrophe(c: char) -> bool {
    c == '\'' || c == '\u{2019}'
}

fn char_at(s: &str, i: usize, end: usize) -> Option<char> {
    if i >= end { None } else { s[i..end].chars().next() }
}

pub(crate) fn for_each_word(line: &str, f: &mut impl FnMut(Range<usize>)) {
    scan_range(line, 0, line.len(), f);
}

struct NoCloserFrom {
    math: usize,
    wikilink: usize,
    tag: usize,
}

fn scan_range(s: &str, start: usize, end: usize, f: &mut impl FnMut(Range<usize>)) {
    let b = s.as_bytes();
    let mut no_closer_from = NoCloserFrom { math: end, wikilink: end, tag: end };
    let mut i = start;
    let mut prev: Option<char> = None;
    while let Some(c) = char_at(s, i, end) {
        let at_chunk_start = prev.is_none_or(is_chunk_delim) && !is_chunk_delim(c);
        if at_chunk_start {
            let chunk_end = s[i..end].find(is_chunk_delim).map_or(end, |n| i + n);
            if skip_chunk(&s[i..chunk_end]) {
                prev = s[..chunk_end].chars().next_back();
                i = chunk_end;
                continue;
            }
        }

        let next = match c {
            '\\' => skip_escape(s, i, end),
            '`' => skip_code_span(s, i, end),
            '$' => skip_math(s, i, end, &mut no_closer_from.math),
            '<' => skip_html(s, i, end, &mut no_closer_from.tag),
            '&' => skip_entity(s, i, end),
            '[' if b.get(i + 1) == Some(&b'[') => skip_wikilink(s, i, end, &mut no_closer_from.wikilink, f),
            '[' if matches!(b.get(i + 1), Some(b'^' | b'!')) => skip_label(s, i, end),
            ']' if b.get(i + 1) == Some(&b'(') => skip_link_destination(s, i + 1, end),
            ']' if b.get(i + 1) == Some(&b'[') => s[i + 1..end].find(']').map_or(i + 1, |n| i + 1 + n + 1),
            c if is_word_char(c) => {
                let word_end = word_end(s, i, end);
                if worth_checking(&s[i..word_end]) {
                    f(i..word_end);
                }
                word_end
            }
            c => i + c.len_utf8(),
        };
        debug_assert!(next > i && s.is_char_boundary(next), "scanner must advance on char boundaries");
        prev = s[..next].chars().next_back();
        i = next;
    }
}

fn word_end(s: &str, mut i: usize, end: usize) -> usize {
    while let Some(c) = char_at(s, i, end) {
        let joins = is_word_char(c) || (is_apostrophe(c) && char_at(s, i + c.len_utf8(), end).is_some_and(char::is_alphabetic));
        if !joins {
            break;
        }
        i += c.len_utf8();
    }
    i
}

const CHECKED_WORD_LENGTHS: std::ops::RangeInclusive<usize> = 2..=48;

fn worth_checking(word: &str) -> bool {
    let mut chars = 0usize;
    let mut upper = 0usize;
    let mut lower = 0usize;
    for (n, c) in word.chars().enumerate() {
        chars += 1;
        if c.is_numeric() || c == '_' {
            return false;
        }
        if c.is_uppercase() {
            if n > 0 {
                return false;
            }
            upper += 1;
        } else if c.is_lowercase() {
            lower += 1;
        }
    }
    let is_all_caps = upper > 0 && lower == 0;
    CHECKED_WORD_LENGTHS.contains(&chars) && !is_all_caps
}

fn skip_chunk(chunk: &str) -> bool {
    if is_tag_mention_or_block_id(chunk) {
        return true;
    }
    let t = chunk.trim_matches(|c: char| matches!(c, '\'' | '\u{2019}' | '.' | ',' | ';' | ':' | '!' | '?' | '_' | '~' | '='));
    is_url_or_path(t) || is_email_address(t) || is_domain_or_file_name(t)
}

fn is_tag_mention_or_block_id(chunk: &str) -> bool {
    let mut chars = chunk.chars();
    matches!(chars.next(), Some('#' | '@' | '^')) && chars.next().is_some_and(|c| c.is_alphanumeric() || c == '_')
}

fn is_url_or_path(t: &str) -> bool {
    let starts_with_any_case = |p: &str| t.len() >= p.len() && t.is_char_boundary(p.len()) && t[..p.len()].eq_ignore_ascii_case(p);
    t.contains("://")
        || t.contains(":\\")
        || starts_with_any_case("www.")
        || starts_with_any_case("mailto:")
        || t.starts_with('/')
        || t.starts_with("./")
        || t.starts_with("../")
}

fn is_email_address(t: &str) -> bool {
    t.find('@').is_some_and(|at| at > 0 && t[at + 1..].contains('.'))
}

fn is_domain_or_file_name(t: &str) -> bool {
    let mut prev: Option<char> = None;
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '.' && prev.is_some_and(char::is_alphanumeric) && chars.peek().is_some_and(|n| n.is_alphanumeric()) {
            return true;
        }
        prev = Some(c);
    }
    false
}

fn skip_escape(s: &str, i: usize, end: usize) -> usize {
    match char_at(s, i + 1, end) {
        Some(c) if c.is_alphabetic() => {
            let mut j = i + 1;
            while let Some(c) = char_at(s, j, end).filter(|c| c.is_alphabetic()) {
                j += c.len_utf8();
            }
            j
        }
        Some(c) => i + 1 + c.len_utf8(),
        None => i + 1,
    }
}

fn skip_code_span(s: &str, i: usize, end: usize) -> usize {
    let b = s.as_bytes();
    let n = b[i..end].iter().take_while(|&&c| c == b'`').count();
    let mut j = i + n;
    while j < end {
        if b[j] == b'`' {
            let run = b[j..end].iter().take_while(|&&c| c == b'`').count();
            if run == n {
                return j + run;
            }
            j += run;
        } else {
            j += 1;
        }
    }
    i + n
}

fn skip_math(s: &str, i: usize, end: usize, no_closer_from: &mut usize) -> usize {
    let b = s.as_bytes();
    if b.get(i + 1) == Some(&b'$') {
        return s[i + 2..end].find("$$").map_or(i + 2, |n| i + 2 + n + 2);
    }
    if i >= *no_closer_from || char_at(s, i + 1, end).is_none_or(char::is_whitespace) {
        return i + 1;
    }
    let mut j = i + 1;
    while let Some(c) = char_at(s, j, end) {
        if c == '\\' {
            j = skip_escape(s, j, end);
            continue;
        }
        if c == '$' {
            let follows_a_space = b[j - 1].is_ascii_whitespace();
            let starts_a_price = b.get(j + 1).is_some_and(u8::is_ascii_digit);
            if !follows_a_space && !starts_a_price {
                return j + 1;
            }
        }
        j += c.len_utf8();
    }
    *no_closer_from = i;
    i + 1
}

fn skip_html(s: &str, i: usize, end: usize, no_closer_from: &mut usize) -> usize {
    let rest = &s[i..end];
    if let Some(comment) = rest.strip_prefix("<!--") {
        return comment.find("-->").map_or(end, |n| i + 4 + n + 3);
    }
    let opens_tag = rest[1..].chars().next().is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'));
    if opens_tag && i < *no_closer_from {
        match rest.find('>') {
            Some(n) => return i + n + 1,
            None => *no_closer_from = i,
        }
    }
    i + 1
}

fn skip_entity(s: &str, i: usize, end: usize) -> usize {
    let b = s.as_bytes();
    let mut j = i + 1;
    if b.get(j) == Some(&b'#') {
        j += 1;
    }
    let name_start = j;
    while j < end && b[j].is_ascii_alphanumeric() {
        j += 1;
    }
    if j > name_start && j < end && b[j] == b';' { j + 1 } else { i + 1 }
}

fn skip_wikilink(s: &str, i: usize, end: usize, no_closer_from: &mut usize, f: &mut impl FnMut(Range<usize>)) -> usize {
    let inner_start = i + 2;
    if i >= *no_closer_from {
        return inner_start;
    }
    let Some(n) = s[inner_start..end].find("]]") else {
        *no_closer_from = i;
        return inner_start;
    };
    let inner_end = inner_start + n;
    if let Some(p) = s[inner_start..inner_end].find('|') {
        scan_range(s, inner_start + p + 1, inner_end, f);
    }
    inner_end + 2
}

fn skip_label(s: &str, i: usize, end: usize) -> usize {
    let label_start = i + 2;
    match s[label_start..end].find(|c: char| c == ']' || c.is_whitespace()) {
        Some(n) if n > 0 && s.as_bytes()[label_start + n] == b']' => label_start + n + 1,
        _ => i + 1,
    }
}

fn skip_link_destination(s: &str, open: usize, end: usize) -> usize {
    let b = s.as_bytes();
    let mut depth = 0usize;
    let mut j = open;
    while j < end {
        match b[j] {
            b'\\' => j += 1,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return j + 1;
                }
            }
            _ => {}
        }
        j += 1;
    }
    let next_space = s[open..end].find(char::is_whitespace).map_or(end, |n| open + n);
    if next_space > open { next_space } else { open + 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<&str> {
        let mut out = Vec::new();
        for_each_word(line, &mut |r| out.push(&line[r]));
        out
    }

    #[test]
    fn plain_words() {
        assert_eq!(words("Hello, world! Don't panic."), ["Hello", "world", "Don't", "panic"]);
    }

    #[test]
    fn link_text_checked_url_skipped() {
        assert_eq!(words("see [the docs](https://example.org/pathh_(b)) now"), ["see", "the", "docs", "now"]);
    }

    #[test]
    fn wikilink_alias() {
        assert_eq!(words("[[Some Notte|shown txt]] and [[Hidden Wrd]]"), ["shown", "txt", "and"]);
    }

    #[test]
    fn context_tracks_fences() {
        let mut ctx = LineContext::new();
        let lines = ["text", "```rust", "let x = 1;", "```", "after", "~~~~", "~~~", "still code", "~~~~", "out"];
        let prose: Vec<bool> = lines.iter().map(|l| ctx.advance(l)).collect();
        assert_eq!(prose, [true, false, false, false, true, false, false, false, false, true]);
    }

    #[test]
    fn unbalanced_and_escaped_link_destinations_neither_panic_nor_loop() {
        for s in ["](", "](\\", "](()", "]( x", "](a\\)b)"] {
            let mut n = 0;
            for_each_word(s, &mut |_| n += 1);
        }
    }

    include!("../../quire-markdown/tests/fences/cases.rs");

    fn body_start(src: &str) -> Option<usize> {
        let mut ctx = LineContext::for_document(src);
        let (mut pos, mut opened) = (0, false);
        for line in src.split_inclusive('\n') {
            ctx.advance(line);
            pos += line.len();
            if ctx.block == Block::FrontMatter {
                opened = true;
            } else {
                return opened.then_some(pos);
            }
        }
        opened.then_some(pos)
    }

    #[test]
    fn front_matter_ends_where_the_reader_says() {
        for (name, src) in FENCE_CASES {
            let expected = quire_markdown::frontmatter::fences(src).map(|f| f.body_start());
            assert_eq!(body_start(src), expected, "{name}: {src:?}");
        }
    }
}
