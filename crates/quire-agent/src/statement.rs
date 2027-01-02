// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use quire_vault::ContentHash;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

const KNOWN_IN_EVERY_NOTE: &str = "s1_";
const KNOWN_IN_ITS_NOTE: &str = "s1n_";
pub(crate) const BULK_PREFIX_BYTES: usize = 9;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StatementId(String);

impl StatementId {
    fn new(text: &str, is_front_matter: bool) -> Self {
        let says_enough = !is_front_matter && words(text).len() >= DISTINCTIVE_WORDS;
        let prefix = if says_enough { KNOWN_IN_EVERY_NOTE } else { KNOWN_IN_ITS_NOTE };
        Self(format!("{prefix}{}", ContentHash::of(text).hex()))
    }

    pub(crate) fn is_known_in_every_note(&self) -> bool {
        self.0.starts_with(KNOWN_IN_EVERY_NOTE)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn bulk_prefix(&self) -> Option<[u8; BULK_PREFIX_BYTES]> {
        let hex = [KNOWN_IN_EVERY_NOTE, KNOWN_IN_ITS_NOTE].iter().find_map(|p| self.0.strip_prefix(p))?.as_bytes();
        let mut out = [0; BULK_PREFIX_BYTES];
        for (byte, pair) in out.iter_mut().zip(hex.as_chunks::<2>().0) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
        }
        (hex.len() >= 2 * BULK_PREFIX_BYTES).then_some(out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    pub id: StatementId,
    pub range: Range<usize>,
    pub text: String,
}

const DISTINCTIVE_WORDS: usize = 5;
const LONGEST_FOOTNOTE_MARK: usize = 100;

impl Statement {
    fn new(range: Range<usize>, raw: &str) -> Option<Self> {
        Self::named(range, raw, false)
    }

    fn named(range: Range<usize>, raw: &str, is_front_matter: bool) -> Option<Self> {
        let text = normalize(raw);
        text.chars().any(char::is_alphanumeric).then(|| Self { id: StatementId::new(&text, is_front_matter), range, text })
    }
}

pub fn statements(note: &str) -> Vec<Statement> {
    let mut out = Vec::new();
    let body_start = match quire_markdown::frontmatter::fences(note) {
        Some(f) => {
            split_front_matter(note, f.open.end..f.close.start, &mut out);
            f.close.end
        }
        None => 0,
    };
    BodySplitter { note, lines: lines_from(note, body_start), block: Block::default(), unclosed: HashMap::new(), out: &mut out }.run();
    out
}

pub(crate) fn can_be_replaced_by_a_sentence(note: &str, statement: &Range<usize>) -> bool {
    let text = &note[statement.clone()];
    let in_front_matter = quire_markdown::frontmatter::fences(note).is_some_and(|f| statement.start < f.close.end);
    let is_table_or_block = ["|", "```", "~~~", "$$"].iter().any(|mark| text.starts_with(mark));
    !in_front_matter && !is_table_or_block && !is_callout_title(text)
}

pub(crate) fn only_marks_before(note: &str, line_start: usize, at: usize) -> bool {
    let after_marks = strip_markers(note, Line { start: line_start, end: at }).start;
    note[after_marks..at].chars().all(|c| c == '#' || is_space(c))
}

const fn is_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{D}' | ' ' | '\u{85}' | '\u{A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

const fn is_lowercase_letter(c: char) -> bool {
    matches!(c, 'a'..='z' | 'ß'..='ö' | 'ø'..='ÿ' | 'α'..='ω' | 'а'..='џ')
}

const fn ends_sentence_before_space(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | '…' | '।') || ends_sentence_anywhere(c)
}

const fn ends_sentence_anywhere(c: char) -> bool {
    matches!(c, '。' | '！' | '？')
}

const fn closes_sentence(c: char) -> bool {
    matches!(c, '"' | '\'' | '”' | '’' | '»' | ')' | ']' | '}' | '*' | '_' | '~' | '」' | '』' | '）' | '】')
}

fn trim(s: &str) -> &str {
    s.trim_matches(is_space)
}

fn normalize(raw: &str) -> String {
    let mut spaced = String::with_capacity(raw.len());
    for word in raw.split(is_space).filter(|w| !w.is_empty()) {
        if !spaced.is_empty() {
            spaced.push(' ');
        }
        spaced.push_str(word);
    }
    spaced.nfc().collect()
}

#[derive(Debug, Clone, Copy)]
struct Line {
    start: usize,
    end: usize,
}

fn lines_from(note: &str, from: usize) -> Vec<Line> {
    let mut start = from;
    note[from..]
        .split_inclusive('\n')
        .map(|l| {
            let line = Line { start, end: start + l.trim_end_matches(['\n', '\r']).len() };
            start += l.len();
            line
        })
        .collect()
}

fn split_front_matter(note: &str, range: Range<usize>, out: &mut Vec<Statement>) {
    let mut field: Option<Range<usize>> = None;
    let mut close = |field: &mut Option<Range<usize>>| {
        if let Some(r) = field.take() {
            out.extend(Statement::named(r.clone(), &note[r], true));
        }
    };
    for line in lines_from(&note[..range.end], range.start) {
        let text = &note[line.start..line.end];
        let starts_field = text.contains(':') && !text.starts_with(|c: char| is_space(c) || matches!(c, '#' | '-' | ']' | '}'));
        let before_any_field = field.is_none() && !trim(text).is_empty();
        if starts_field || before_any_field {
            close(&mut field);
            field = Some(line.start..line.end);
        } else if let Some(f) = &mut field
            && !trim(text).is_empty()
        {
            f.end = line.end;
        }
    }
    close(&mut field);
}

#[derive(Debug, Default)]
struct Block {
    lines: Vec<Range<usize>>,
    quote_depth: usize,
}

struct LineContent {
    start: usize,
    quote_depth: usize,
    starts_item: bool,
}

struct BodySplitter<'a> {
    note: &'a str,
    lines: Vec<Line>,
    block: Block,
    unclosed: HashMap<char, usize>,
    out: &'a mut Vec<Statement>,
}

impl BodySplitter<'_> {
    fn run(mut self) {
        let mut i = 0;
        while i < self.lines.len() {
            i += self.take_line(i);
        }
        self.close_block();
    }

    fn take_line(&mut self, i: usize) -> usize {
        let line = self.lines[i];
        let content = strip_markers(self.note, line);
        let text = &self.note[content.start..line.end];
        if trim(text).is_empty() || says_nothing(text) {
            self.close_block();
            return 1;
        }
        if let Some(last) = self.verbatim_end(i, text) {
            self.close_block();
            self.push(content.start..self.lines[last].end);
            return last - i + 1;
        }
        if is_heading(text) || text.starts_with('|') {
            self.close_block();
            let start = content.start + text.find(|c: char| c != '#' && !is_space(c)).filter(|_| is_heading(text)).unwrap_or(0);
            self.push(start..line.end);
            return 1;
        }
        if content.starts_item || content.quote_depth > self.block.quote_depth {
            self.close_block();
        }
        if self.block.lines.is_empty() {
            self.block.quote_depth = content.quote_depth;
        }
        if is_callout_title(text) {
            self.close_block();
            self.push(content.start..line.end);
            self.block.quote_depth = content.quote_depth;
            return 1;
        }
        self.block.lines.push(content.start..line.end);
        1
    }

    fn push(&mut self, range: Range<usize>) {
        self.out.extend(Statement::new(range.clone(), &self.note[range]));
    }

    fn close_block(&mut self) {
        let block = std::mem::take(&mut self.block);
        split_sentences(self.note, &block.lines, self.out);
    }

    fn verbatim_end(&mut self, i: usize, text: &str) -> Option<usize> {
        let later = |closes: &dyn Fn(&str) -> bool| {
            (i + 1..self.lines.len()).find(|&j| {
                let l = self.lines[j];
                closes(trim(self.note[l.start..l.end].trim_start_matches(|c| is_space(c) || c == '>')))
            })
        };
        if let Some(rest) = text.strip_prefix("$$") {
            if rest.contains("$$") {
                return Some(i);
            }
            let end = if self.unclosed.contains_key(&'$') { None } else { later(&|l| l.ends_with("$$")) };
            if end.is_none() {
                self.unclosed.insert('$', 2);
            }
            return end;
        }
        let mark = text.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let run = text.chars().take_while(|c| *c == mark).count();
        let opens = run >= 3 && !(mark == '`' && text[run..].contains('`'));
        if !opens || self.unclosed.get(&mark).is_some_and(|shortest| run >= *shortest) {
            return None;
        }
        let end = later(&|l| l.len() >= run && l.chars().all(|c| c == mark));
        if end.is_none() {
            self.unclosed.insert(mark, run);
        }
        end
    }
}

fn strip_markers(note: &str, line: Line) -> LineContent {
    let mut content = LineContent { start: line.start, quote_depth: 0, starts_item: false };
    loop {
        let rest = note[content.start..line.end].trim_start_matches(is_space);
        content.start = line.end - rest.len();
        if is_rule(rest) {
            return content;
        }
        let marker = if rest.starts_with('>') {
            content.quote_depth += 1;
            1
        } else if let Some(len) = list_marker_len(rest) {
            content.starts_item = true;
            len
        } else {
            return content;
        };
        content.start += marker;
    }
}

fn list_marker_len(rest: &str) -> Option<usize> {
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let bullet = match rest.as_bytes().get(digits)? {
        b'-' | b'*' | b'+' if digits == 0 => 1,
        b'.' | b')' if (1..=9).contains(&digits) => digits + 1,
        _ => return None,
    };
    let after = &rest[bullet..];
    if !after.is_empty() && !after.starts_with(is_space) {
        return None;
    }
    let item = after.trim_start_matches(is_space);
    let mut task = item.chars();
    let is_task = task.next() == Some('[')
        && task.next().is_some_and(|c| !matches!(c, '[' | ']'))
        && task.next() == Some(']')
        && task.next().is_none_or(is_space);
    let task_len = item.find(']').filter(|_| is_task).map_or(0, |end| after.len() - item.len() + end + 1);
    Some(bullet + task_len)
}

fn is_rule(text: &str) -> bool {
    let marks: Vec<char> = text.chars().filter(|c| !is_space(*c)).collect();
    marks.len() >= 3 && matches!(marks[0], '-' | '*' | '_') && marks.iter().all(|c| *c == marks[0])
}

fn says_nothing(text: &str) -> bool {
    let t = trim(text);
    let heading_underline = t.chars().all(|c| c == '=');
    let table_separator = t.contains('-') && t.contains('|') && t.chars().all(|c| matches!(c, '|' | '-' | ':') || is_space(c));
    is_rule(t) || heading_underline || table_separator
}

fn is_heading(text: &str) -> bool {
    let level = text.bytes().take_while(|b| *b == b'#').count();
    (1..=6).contains(&level) && text[level..].starts_with(is_space)
}

fn is_callout_title(text: &str) -> bool {
    let kind = text.strip_prefix("[!").and_then(|rest| rest.split_once(']')).map(|(kind, _)| kind);
    kind.is_some_and(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

fn split_sentences(note: &str, lines: &[Range<usize>], out: &mut Vec<Statement>) {
    let mut chars: Vec<(usize, char)> = Vec::new();
    for l in lines {
        if let Some((at, last)) = chars.last().copied() {
            chars.push((at + last.len_utf8(), ' '));
        }
        chars.extend(note[l.clone()].char_indices().map(|(at, c)| (l.start + at, c)));
    }
    let mut unclosed = HashSet::new();
    let mut from = 0;
    let mut i = 0;
    while i < chars.len() {
        if let Some(end) = unsplittable_end(&chars, i, &mut unclosed) {
            i = end;
            continue;
        }
        if !ends_sentence_before_space(chars[i].1) {
            i += 1;
            continue;
        }
        let anywhere = ends_sentence_anywhere(chars[i].1);
        let end = end_with_closers_and_footnotes(&chars, i);
        let next = end + chars[end..].iter().take_while(|(_, c)| is_space(*c)).count();
        let spaced = next > end && chars.get(next).is_some_and(|(_, c)| !is_lowercase_letter(*c));
        if spaced || anywhere {
            push_sentence(&chars[from..end], out);
            from = next;
        }
        i = next.max(i + 1);
    }
    push_sentence(&chars[from.min(chars.len())..], out);
}

fn end_with_closers_and_footnotes(chars: &[(usize, char)], mut at: usize) -> usize {
    loop {
        at += chars[at..].iter().take_while(|(_, c)| ends_sentence_before_space(*c) || closes_sentence(*c)).count();
        let footnote = chars[at..].iter().take(LONGEST_FOOTNOTE_MARK).map_while(|(_, c)| (!is_space(*c)).then_some(*c)).collect::<String>();
        match footnote.find(']').filter(|_| footnote.starts_with("[^")) {
            Some(bytes) => at += footnote[..=bytes].chars().count(),
            None => return at,
        }
    }
}

fn push_sentence(chars: &[(usize, char)], out: &mut Vec<Statement>) {
    let visible = |c: &&(usize, char)| !is_space(c.1);
    let (Some(first), Some(last)) = (chars.iter().find(visible), chars.iter().rev().find(visible)) else { return };
    let text: String = chars.iter().map(|(_, c)| *c).collect();
    out.extend(Statement::new(first.0..last.0 + last.1.len_utf8(), &text));
}

#[derive(PartialEq, Eq, Hash)]
enum Closer {
    Backticks(usize),
    Mark(&'static str),
}

fn unsplittable_end(chars: &[(usize, char)], i: usize, unclosed: &mut HashSet<Closer>) -> Option<usize> {
    let starts = |at: usize, mark: &str| mark.chars().enumerate().all(|(k, m)| chars.get(at + k).is_some_and(|(_, c)| *c == m));
    let mut after = |from: usize, mark: &'static str| {
        if unclosed.contains(&Closer::Mark(mark)) {
            return None;
        }
        let end = (from..chars.len()).find(|&j| starts(j, mark)).map(|j| j + mark.len());
        if end.is_none() {
            unclosed.insert(Closer::Mark(mark));
        }
        end
    };
    if chars[i].1 == '`' {
        let run = chars[i..].iter().take_while(|(_, c)| *c == '`').count();
        let mut j = if unclosed.contains(&Closer::Backticks(run)) { chars.len() } else { i + run };
        while j < chars.len() {
            let close = chars[j..].iter().take_while(|(_, c)| *c == '`').count();
            if close == run {
                return Some(j + close);
            }
            j += close.max(1);
        }
        unclosed.insert(Closer::Backticks(run));
        return Some(i + run);
    }
    if starts(i, "[[") {
        return after(i + 2, "]]");
    }
    if starts(i, "](") {
        return after(i + 2, ")");
    }
    let opens_tag = chars[i].1 == '<' && chars.get(i + 1).is_some_and(|(_, c)| c.is_ascii_alphabetic() || *c == '/');
    if opens_tag { after(i + 1, ">") } else { None }
}

pub(crate) fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        let alone = is_written_without_spaces(c);
        if (alone || !c.is_alphanumeric()) && !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        if alone {
            out.push(c.to_string());
        } else if c.is_alphanumeric() {
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

const fn is_written_without_spaces(c: char) -> bool {
    matches!(c, '\u{0E00}'..='\u{0EFF}' | '\u{1000}'..='\u{109F}' | '\u{1780}'..='\u{17FF}' | '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7AF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(note: &str) -> Vec<String> {
        statements(note).into_iter().map(|s| s.text).collect()
    }

    #[derive(Serialize, Deserialize)]
    struct Vector {
        name: String,
        note: String,
        statements: Vec<(String, StatementId)>,
    }

    #[test]
    fn stored_names_match_the_specification() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/statements-s1.json");
        let vectors: Vec<Vector> = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        assert!(vectors.len() >= 20);
        for v in vectors {
            let got: Vec<(String, StatementId)> = statements(&v.note).into_iter().map(|s| (s.text, s.id)).collect();
            assert_eq!(got, v.statements, "{}", v.name);
        }
    }

    #[test]
    fn ranges_point_at_the_sentence_in_the_note() {
        let note = "---\nprice: 4\n---\n# Ropes\n\n- [ ] Tie it.  Then\n  pull. “Done!” he said.\n\n> Quoted\n> text. End.\n";
        let shown: Vec<&str> = statements(note).iter().map(|s| &note[s.range.clone()]).collect();
        assert_eq!(shown, ["price: 4", "Ropes", "Tie it.", "Then\n  pull.", "“Done!” he said.", "Quoted\n> text.", "End."]);
    }

    #[test]
    fn a_name_survives_moving_restyling_the_block_and_line_endings() {
        let names = |n: &str| statements(n).into_iter().map(|s| s.id).collect::<Vec<_>>();
        let plain = names("Refunds take 30 days.\n");
        for same in
            ["- Refunds take 30 days.", "1. Refunds take\n   30 days.", "> - [x] Refunds  take 30 days.\r\n", "## Refunds take 30 days."]
        {
            assert_eq!(names(same), plain, "{same:?}");
        }
        assert_ne!(names("Refunds take **30** days.\n"), plain);
        assert_eq!(names("A b.\r\n\r\nC d.\r\n"), names("A b.\n\nC d.\n"));
    }

    #[test]
    fn an_unclosed_mark_does_not_swallow_the_rest() {
        for open in ["```rust", "$$", "`code", "[[Link", "<b", "<!-- note"] {
            let got = texts(&format!("{open}\n\nOne thing. Another thing.\n"));
            assert!(got.ends_with(&["One thing.".to_string(), "Another thing.".to_string()]), "{open}: {got:?}");
        }
    }

    #[test]
    fn any_text_splits_without_panicking_and_in_order() {
        let pieces = [
            "```\n", "$$", "> ", "- ", "[ ] ", "[[a.b]]", "](x. Y)", "<i>", "`", "。", "! ", ". A", "\r\n", "\n\n", "---\n", "|a|\n", "é",
            "—", "#", "x: 1\n",
        ];
        let mut seed = 7_u64;
        for _ in 0..4_000 {
            let note: String = (0..12)
                .map(|_| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                    pieces[usize::try_from(seed >> 33).unwrap() % pieces.len()]
                })
                .collect();
            let got = statements(&note);
            assert!(got.windows(2).all(|w| w[0].range.end <= w[1].range.start), "{note:?}: {got:?}");
            assert!(got.iter().all(|s| note.get(s.range.clone()).is_some()), "{note:?}");
        }
    }

    #[test]
    fn words_count_characters_in_scripts_without_spaces() {
        assert_eq!(words("Undo is cheap, isn't it?").len(), 6);
        assert_eq!(words("返金には三十日").len(), 7);
        assert_eq!(words("धनवापसी में तीस").len(), 3);
    }

    #[test]
    #[ignore = "writes the specification; run by hand only when adding cases, and check that no old case changed"]
    fn write_the_specification() {
        let cases = [
            ("two sentences", "Ropes are cheap. Undo is free.\n"),
            ("abbreviation before lowercase", "Use e.g. ropes here.\n"),
            ("abbreviation before uppercase", "Use e.g. Ropes here.\n"),
            ("quotes after the stop", "“It works.” She left.\n"),
            ("number with a point", "It costs 4.50 today. OK then.\n"),
            ("hard wrapped", "A long\nsentence. And\nanother.\n"),
            ("japanese", "返金は三十日です。送料は別。\n"),
            ("hindi", "रस्सी सस्ती है। वापसी आसान है।\n"),
            ("nested list", "- One thing\n  - Two things\n    wrapped\n1) Three\n"),
            ("tasks", "- [ ] Pay rent\n- [x] Pay tax\n* [-] Skip\n"),
            ("front matter", "---\ntitle: Ropes\ntags:\n  - a\n- b\n# note\nurl: http://x\n---\nBody.\n"),
            ("unclosed front matter", "---\ntitle: Ropes\n"),
            ("headings", "# Undo #\n\nSetext title\n---\nText\n===\n#hashtag only\n"),
            ("rules", "***\n- - -\n___\nText\n"),
            ("table", "| A | B |\n|---|:-:|\n| 1. X | 2 |\n"),
            ("table without outer pipes", "A | B\n--- | ---\n1 | 2\n"),
            ("quote and callout", "> [!note]- Title here. More.\n> Body one.\n> Body two.\nlazy line\n"),
            ("nested quote", "> outer\n> > inner. Two.\n> - item\n"),
            ("code", "```js\nlet a = 1. B\n```\n~~~\nx\n\ny\n~~~\n"),
            ("unclosed code", "```js\nlet a. B\n\nAfter it. End.\n"),
            ("math", "$$\na. B\n$$\n$$x. Y$$\nCosts $$ 5. Then\n"),
            ("links and code spans", "See [[a. B]] and [t](u. V). Then `a. B` ends. <a. B> Ok.\n"),
            ("comments", "<!-- c. D -->\nText <!-- in. Line --> end.\n"),
            ("bold sentence", "**It is so.** Next one. *Yes!* Done.\n"),
            ("unusual spaces", "A\u{a0}b.\u{3000}C\u{2003}d.\n"),
            ("decomposed accents", "Cafe\u{301} opens.\n"),
            ("no words", "—\n\n...\n\n!?\n"),
            ("footnote", "Text.[^1][^b] More.[^2]\n\n[^1]: The note. Two.\n"),
            ("windows line endings", "---\r\na: 1\r\n---\r\nOne.\r\nTwo.\r\n"),
        ];
        let vectors: Vec<Vector> = cases
            .iter()
            .map(|(name, note)| Vector {
                name: (*name).into(),
                note: (*note).into(),
                statements: statements(note).into_iter().map(|s| (s.text, s.id)).collect(),
            })
            .collect();
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/statements-s1.json");
        std::fs::create_dir_all(std::path::Path::new(file).parent().unwrap()).unwrap();
        quire_base::fs::write_atomic(
            std::path::Path::new(file),
            (serde_json::to_string_pretty(&vectors).unwrap() + "\n").as_bytes(),
            quire_base::fs::Options::STATE,
        )
        .unwrap();
    }
}
