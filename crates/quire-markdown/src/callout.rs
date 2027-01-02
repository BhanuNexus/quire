// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalloutKind {
    pub id: &'static str,
    pub label: &'static str,
    pub color: [u8; 3],
    pub glyph: char,
    pub aliases: &'static [&'static str],
}

pub const KINDS: &[CalloutKind] = &[
    CalloutKind { id: "note", label: "Note", color: [0x44, 0x8a, 0xff], glyph: 'i', aliases: &[] },
    CalloutKind { id: "abstract", label: "Abstract", color: [0x00, 0xb0, 0xc8], glyph: '¶', aliases: &["summary", "tldr"] },
    CalloutKind { id: "info", label: "Info", color: [0x44, 0x8a, 0xff], glyph: 'i', aliases: &[] },
    CalloutKind { id: "todo", label: "Todo", color: [0x44, 0x8a, 0xff], glyph: '○', aliases: &[] },
    CalloutKind { id: "tip", label: "Tip", color: [0x00, 0xa8, 0x96], glyph: '★', aliases: &["hint", "important"] },
    CalloutKind { id: "success", label: "Success", color: [0x2e, 0xa0, 0x43], glyph: '✓', aliases: &["check", "done"] },
    CalloutKind { id: "question", label: "Question", color: [0xe0, 0x8e, 0x0b], glyph: '?', aliases: &["help", "faq"] },
    CalloutKind { id: "warning", label: "Warning", color: [0xe8, 0x7a, 0x00], glyph: '!', aliases: &["caution", "attention"] },
    CalloutKind { id: "failure", label: "Failure", color: [0xe5, 0x48, 0x4d], glyph: '✗', aliases: &["fail", "missing"] },
    CalloutKind { id: "danger", label: "Danger", color: [0xe5, 0x48, 0x4d], glyph: '!', aliases: &["error"] },
    CalloutKind { id: "bug", label: "Bug", color: [0xe5, 0x48, 0x4d], glyph: '●', aliases: &[] },
    CalloutKind { id: "example", label: "Example", color: [0x8b, 0x5c, 0xf6], glyph: '◆', aliases: &[] },
    CalloutKind { id: "quote", label: "Quote", color: [0x8a, 0x8f, 0x98], glyph: '“', aliases: &["cite"] },
    CalloutKind { id: "ai", label: "AI", color: [0x7c, 0x5c, 0xd6], glyph: '✦', aliases: &[] },
];

pub fn kind(name: &str) -> &'static CalloutKind {
    let n = name.to_ascii_lowercase();
    KINDS.iter().find(|k| k.id == n || k.aliases.contains(&n.as_str())).unwrap_or(&KINDS[0])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalloutHeader<'a> {
    pub kind: &'static CalloutKind,
    pub type_name: &'a str,
    pub title: &'a str,
    pub fold: Option<bool>,
    pub marker: Range<usize>,
    pub title_range: Range<usize>,
}

impl CalloutHeader<'_> {
    pub fn display_title(&self) -> String {
        if !self.title.is_empty() {
            return self.title.to_string();
        }
        let known = KINDS
            .iter()
            .any(|k| k.id.eq_ignore_ascii_case(self.type_name) || k.aliases.iter().any(|a| a.eq_ignore_ascii_case(self.type_name)));
        if known {
            return self.kind.label.to_string();
        }
        let mut c = self.type_name.chars();
        c.next().map_or_else(String::new, |f| {
            f.to_uppercase().chain(c.flat_map(char::to_lowercase)).collect::<String>().replace(['-', '_'], " ")
        })
    }
}

const MAX_QUOTE_INDENT: usize = 3;

pub fn parse_header(line: &str) -> Option<CalloutHeader<'_>> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && i < MAX_QUOTE_INDENT && bytes[i] == b' ' {
        i += 1;
    }
    let mut quoted = false;
    while i < bytes.len() && bytes[i] == b'>' {
        quoted = true;
        i += 1;
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
    }
    if !quoted || !line[i..].starts_with("[!") {
        return None;
    }
    let close = line[i..].find(']')? + i;
    let type_name = &line[i + 2..close];
    if type_name.is_empty() || !type_name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    let mut j = close + 1;
    let fold = match bytes.get(j) {
        Some(b'+') => {
            j += 1;
            Some(true)
        }
        Some(b'-') => {
            j += 1;
            Some(false)
        }
        _ => None,
    };
    let title_runs_into_the_bracket = j < bytes.len() && !bytes[j].is_ascii_whitespace();
    if title_runs_into_the_bracket {
        return None;
    }
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    let end = line.trim_end().len().max(j);
    Some(CalloutHeader { kind: kind(type_name), type_name, title: &line[j..end], fold, marker: 0..j, title_range: j..end })
}

pub fn block_id(line: &str) -> Option<(Range<usize>, &str)> {
    let t = line.trim_end();
    let caret = t.rfind('^')?;
    let id = &t[caret + 1..];
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    let before = &t[..caret];
    let stands_alone = before.is_empty() || before.ends_with([' ', '\t']);
    if !stands_alone {
        return None;
    }
    let start = before.trim_end().len();
    Some((start..t.len(), id))
}

pub fn non_prose(src: &str) -> Vec<Range<usize>> {
    use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
    let mut out = crate::blocks::verbatim_blocks(src);
    if src.contains("$$") || src.contains("\n    ") || src.contains("\n\t") {
        let mut indented: Option<usize> = None;
        for (e, r) in Parser::new_ext(src, crate::options()).into_offset_iter() {
            match e {
                Event::DisplayMath(_) => out.push(r),
                Event::Start(Tag::CodeBlock(CodeBlockKind::Indented)) => indented = Some(r.start),
                Event::End(TagEnd::CodeBlock) => {
                    if let Some(s) = indented.take() {
                        out.push(s..r.end);
                    }
                }
                _ => {}
            }
        }
    }
    crate::scan::merge(out)
}

pub fn find_block(src: &str, id: &str) -> Option<Range<usize>> {
    let verbatim = non_prose(src);
    let mut overlap = crate::scan::Overlap::new(&verbatim);
    let mut at = 0;
    let mut para_start = 0;
    for line in src.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let text = line.trim_end_matches(['\n', '\r']);
        if text.trim().is_empty() {
            para_start = at;
            continue;
        }
        if overlap.hits(start, start + text.len()) {
            para_start = at;
            continue;
        }
        let item = {
            let t = text.trim_start();
            t.starts_with("- ")
                || t.starts_with("* ")
                || t.starts_with("+ ")
                || t.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        };
        if item {
            para_start = start;
        }
        if let Some((_, found)) = block_id(text)
            && found == id
        {
            let names_the_block_above = text.trim().starts_with('^') && start > 0;
            let from = if names_the_block_above { prev_block_start(src, start) } else { para_start };
            return Some(from..start + text.len());
        }
    }
    None
}

fn prev_block_start(src: &str, line_start: usize) -> usize {
    let mut starts: Vec<usize> = Vec::new();
    let mut at = 0;
    for l in src[..line_start].split_inclusive('\n') {
        starts.push(at);
        at += l.len();
    }
    let blank = |i: usize| {
        let end = starts.get(i + 1).copied().unwrap_or(line_start);
        src[starts[i]..end].trim().is_empty()
    };
    let mut i = starts.len();
    while i > 0 && blank(i - 1) {
        i -= 1;
    }
    while i > 0 && !blank(i - 1) {
        i -= 1;
    }
    starts.get(i).copied().unwrap_or(0)
}

const NEW_BLOCK_ID_LEN: usize = 6;

pub fn new_block_id(src: &str, seed: u64) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut x = seed | 1;
    loop {
        let mut id = String::with_capacity(NEW_BLOCK_ID_LEN);
        for _ in 0..NEW_BLOCK_ID_LEN {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            id.push(char::from(ALPHABET[(x % ALPHABET.len() as u64) as usize]));
        }
        if !src.contains(&format!("^{id}")) {
            return id;
        }
    }
}

#[cfg(test)]
pub(crate) mod oracle {
    use super::*;

    pub(crate) fn non_prose(src: &str) -> Vec<Range<usize>> {
        use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
        let mut out = crate::blocks::verbatim_blocks(src);
        if src.contains("$$") || src.contains("\n    ") || src.contains("\n\t") {
            let mut indented: Option<usize> = None;
            for (e, r) in Parser::new_ext(src, crate::options()).into_offset_iter() {
                match e {
                    Event::DisplayMath(_) => out.push(r),
                    Event::Start(Tag::CodeBlock(CodeBlockKind::Indented)) => indented = Some(r.start),
                    Event::End(TagEnd::CodeBlock) => {
                        if let Some(s) = indented.take() {
                            out.push(s..r.end);
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    pub(crate) fn find_block(src: &str, id: &str) -> Option<Range<usize>> {
        let verbatim = non_prose(src);
        let mut at = 0;
        let mut para_start = 0;
        for line in src.split_inclusive('\n') {
            let start = at;
            at += line.len();
            let text = line.trim_end_matches(['\n', '\r']);
            if text.trim().is_empty() {
                para_start = at;
                continue;
            }
            if verbatim.iter().any(|r| r.start < start + text.len() && start < r.end) {
                para_start = at;
                continue;
            }
            let item = {
                let t = text.trim_start();
                t.starts_with("- ")
                    || t.starts_with("* ")
                    || t.starts_with("+ ")
                    || t.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            };
            if item {
                para_start = start;
            }
            if let Some((_, found)) = block_id(text)
                && found == id
            {
                let from = if text.trim().starts_with('^') && start > 0 { prev_block_start(src, start) } else { para_start };
                return Some(from..start + text.len());
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_callout_kind() {
        let h = parse_header("> [!ai] Written by Claude from 3 notes").unwrap();
        assert_eq!(h.kind.id, "ai");
        assert_eq!(h.kind.label, "AI");
    }

    #[test]
    fn parses_callout_headers() {
        let h = parse_header("> [!warning] Mind the gap").unwrap();
        assert_eq!((h.kind.id, h.type_name, h.title, h.fold), ("warning", "warning", "Mind the gap", None));
        assert_eq!(&"> [!warning] Mind the gap"[h.marker], "> [!warning] ");
        let h = parse_header(">[!TLDR]-").unwrap();
        assert_eq!((h.kind.id, h.title, h.fold), ("abstract", "", Some(false)));
        assert_eq!(h.display_title(), "Abstract");
        let h = parse_header("> > [!my-thing]+ ").unwrap();
        assert_eq!((h.kind.id, h.fold, h.display_title().as_str()), ("note", Some(true), "My thing"));
        assert!(parse_header("[!note] not quoted").is_none());
        assert!(parse_header("> [!note]x").is_none());
        assert!(parse_header("> [!] empty").is_none());
        assert!(parse_header("> [!no te] space").is_none());
        assert!(parse_header("> plain quote").is_none());
        assert_eq!(kind("Error").id, "danger");
    }

    #[test]
    fn finds_paragraph_ids() {
        assert_eq!(block_id("Some text ^abc-1"), Some((9..16, "abc-1")));
        assert_eq!(block_id("^solo"), Some((0..5, "solo")));
        assert!(block_id("x^2").is_none());
        assert!(block_id("trailing ^").is_none());
        assert!(block_id("odd ^id!").is_none());
        let src = "# T\n\nFirst line\nsecond line ^p1\n\n- item one ^li\n- item two\n\nPara\n\n^after\n\n```\ncode ^nope\n```\n";
        assert_eq!(&src[find_block(src, "p1").unwrap()], "First line\nsecond line ^p1");
        assert_eq!(&src[find_block(src, "li").unwrap()], "- item one ^li");
        assert_eq!(&src[find_block(src, "after").unwrap()], "Para\n\n^after");
        assert!(find_block(src, "nope").is_none());
        let crlf_and_a_blank_line_with_spaces = "# T\r\n\r\nPara one\r\n  \r\nPara two\r\n^after";
        assert_eq!(
            &crlf_and_a_blank_line_with_spaces[find_block(crlf_and_a_blank_line_with_spaces, "after").unwrap()],
            "Para two\r\n^after"
        );
        assert!(find_block("$$\nx = y ^2\n$$\n", "2").is_none(), "display math is no paragraph");
        assert!(find_block(src, "missing").is_none());
        let id = new_block_id(src, 42);
        assert_eq!(id.len(), 6);
        assert!(!src.contains(&format!("^{id}")));
    }

    #[test]
    fn block_ranges_are_the_old_ones_on_fixture_and_generated_notes() {
        use proptest::prelude::*;
        let check = |src: &str| {
            let new = non_prose(src);
            let covered = |v: &[Range<usize>], at: usize| v.iter().any(|r| r.contains(&at));
            let old = oracle::non_prose(src);
            assert!(new.windows(2).all(|w| w[0].end < w[1].start), "sorted and merged: {src:?}");
            for at in 0..=src.len() {
                assert_eq!(covered(&new, at), covered(&old, at), "{src:?} at {at}");
            }
            for id in ["id1", "id2", "id-3", "id4", "id5", "id6", "id7", "nope"] {
                assert_eq!(find_block(src, id), oracle::find_block(src, id), "{id} in {src:?}");
            }
        };
        for note in crate::test_notes::fixture_notes() {
            check(&note);
        }
        let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig::with_cases(crate::test_notes::cases(1000)));
        runner
            .run(&crate::test_notes::note_lines(), |t| {
                check(&t);
                Ok(())
            })
            .unwrap();
    }
}
