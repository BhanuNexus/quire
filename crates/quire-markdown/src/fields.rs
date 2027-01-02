// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

use crate::extract::{Link, LinkKind};
use crate::scan::{Cursor, Inline, Overlap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FieldStyle {
    Line,
    Bracket,
    Paren,
    FrontMatter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineField {
    pub name: String,
    pub range: Range<usize>,
    pub key_range: Range<usize>,
    pub value_range: Range<usize>,
    pub style: FieldStyle,
}

const LONGEST_KEY: usize = 64;

pub fn normalize_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    let mut space = false;
    for c in key.trim().trim_matches(['*', '_', '~', '`']).chars() {
        if matches!(c, '*' | '~' | '`') {
            continue;
        }
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push('-');
            space = false;
        }
        out.extend(c.to_lowercase());
    }
    out
}

fn is_key(key: &str) -> bool {
    let k = key.trim().trim_matches(['*', '_', '~']);
    k.len() <= LONGEST_KEY
        && k.chars().next().is_some_and(|c| c.is_alphanumeric() || !c.is_ascii())
        && k.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/' | ' ' | '\t' | '*' | '~') || (!c.is_ascii() && !c.is_whitespace()))
}

pub fn is_field_name(name: &str) -> bool {
    is_key(name)
}

fn in_verbatim(verbatim: &[Range<usize>], pos: usize) -> bool {
    let i = verbatim.partition_point(|r| r.end <= pos);
    verbatim.get(i).is_some_and(|r| r.start <= pos)
}

fn line_body(line: &str) -> (usize, bool) {
    let b = line.as_bytes();
    let mut i = 0;
    loop {
        while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
            i += 1;
        }
        if i < b.len() && b[i] == b'>' {
            i += 1;
            continue;
        }
        break;
    }
    let mut j = i;
    if j < b.len() && matches!(b[j], b'-' | b'*' | b'+') && b.get(j + 1) == Some(&b' ') {
        j += 2;
    } else {
        let digits = b[j..].iter().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && digits <= 9 && matches!(b.get(j + digits), Some(b'.' | b')')) && b.get(j + digits + 1) == Some(&b' ') {
            j += digits + 2;
        }
    }
    if j > i {
        while j < b.len() && b[j] == b' ' {
            j += 1;
        }
        let task = b.len() >= j + 3 && b[j] == b'[' && b[j + 2] == b']' && b.get(j + 3).is_none_or(|c| *c == b' ');
        return (j, task);
    }
    (i, false)
}

fn closing(line: &str, open: usize) -> Option<usize> {
    let b = line.as_bytes();
    let (o, c) = if b[open] == b'[' { (b'[', b']') } else { (b'(', b')') };
    let mut depth = 0usize;
    for (i, &ch) in b.iter().enumerate().skip(open) {
        if ch == o {
            depth += 1;
        } else if ch == c {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn trimmed(src: &str, r: Range<usize>) -> Range<usize> {
    let s = &src[r.clone()];
    let lead = s.len() - s.trim_start().len();
    r.start + lead..r.start + lead + s.trim().len()
}

pub fn inline_fields_with(src: &str, verbatim: &[Range<usize>]) -> Vec<InlineField> {
    let mut out = Vec::new();
    if !src.contains("::") {
        return out;
    }
    let mut at = 0;
    for raw in src.split_inclusive('\n') {
        let start = at;
        at += raw.len();
        let line = raw.trim_end_matches(['\n', '\r']);
        if !line.contains("::") || in_verbatim(verbatim, start) {
            continue;
        }
        let mut bracketed: Vec<Range<usize>> = Vec::new();
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            let opens = (c == b'[' && b.get(i + 1) != Some(&b'[') && (i == 0 || b[i - 1] != b'[')) || c == b'(';
            if opens
                && let Some(sep) = line[i + 1..].find("::").map(|n| i + 1 + n)
                && is_key(&line[i + 1..sep])
                && !in_verbatim(verbatim, start + i)
                && let Some(close) = closing(line, i)
                && close > sep
            {
                let key_range = trimmed(src, start + i + 1..start + sep);
                out.push(InlineField {
                    name: normalize_key(&src[key_range.clone()]),
                    range: start + i..start + close + 1,
                    key_range,
                    value_range: trimmed(src, start + sep + 2..start + close),
                    style: if c == b'[' { FieldStyle::Bracket } else { FieldStyle::Paren },
                });
                bracketed.push(i..close + 1);
                i = close + 1;
                continue;
            }
            i += 1;
        }
        let (body, task) = line_body(line);
        if task || bracketed.iter().any(|r| r.start == body) {
            continue;
        }
        if let Some(sep) = line[body..].find("::").map(|n| body + n)
            && is_key(&line[body..sep])
            && !bracketed.iter().any(|r| r.contains(&sep))
            && !in_verbatim(verbatim, start + sep)
        {
            let key_range = trimmed(src, start + body..start + sep);
            out.push(InlineField {
                name: normalize_key(&src[key_range.clone()]),
                range: start + body..start + line.len(),
                key_range,
                value_range: trimmed(src, start + sep + 2..start + line.len()),
                style: FieldStyle::Line,
            });
        }
    }
    out.sort_by_key(|f| f.range.start);
    out
}

pub fn inline_fields(src: &str) -> Vec<InlineField> {
    inline_fields_with(src, &crate::scan::verbatim_ranges(src))
}

fn fm_key(line: &str) -> Option<(Range<usize>, usize)> {
    let lead = line.len() - line.trim_start().len();
    let t = &line[lead..];
    if t.starts_with('-') || t.starts_with('#') {
        return None;
    }
    if let Some(q) = t.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let close = t[1..].find(q)? + 1;
        let rest = &t[close + 1..];
        let after = rest.strip_prefix(':')?;
        if !(after.is_empty() || after.starts_with([' ', '\t'])) {
            return None;
        }
        return Some((lead + 1..lead + close, lead + close + 2));
    }
    let colon = t.find(": ").or_else(|| t.find(":\t")).or_else(|| t.ends_with(':').then(|| t.len() - 1))?;
    let key = &t[..colon];
    if key.trim().is_empty() || key.contains(['[', '{', '"']) {
        return None;
    }
    Some((lead..lead + key.trim_end().len(), lead + colon + 1))
}

struct ValueScan {
    quote: Option<char>,
    comment: Option<usize>,
    close: Option<usize>,
}

fn scan_value(value: &str) -> ValueScan {
    scan(value, Comments::EndTheValue)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Comments {
    EndTheValue,
    EndAtTheirLine,
}

fn scan(value: &str, comments: Comments) -> ValueScan {
    let mut reader = Reader::new(value, comments);
    reader.read_to(usize::MAX);
    reader.finish()
}

struct Reader {
    chars: Vec<(usize, char)>,
    k: usize,
    open: Option<char>,
    at_scalar_start: bool,
    depth: usize,
    prev: Option<char>,
    close: Option<usize>,
    comment: Option<usize>,
    comments: Comments,
}

impl Reader {
    fn new(value: &str, comments: Comments) -> Self {
        Self {
            chars: value.char_indices().collect(),
            k: 0,
            open: None,
            at_scalar_start: true,
            depth: 0,
            prev: None,
            close: None,
            comment: None,
            comments,
        }
    }

    fn ws_after(&self, k: usize) -> bool {
        self.chars.get(k + 1).is_none_or(|(_, c)| c.is_whitespace())
    }

    fn read_to(&mut self, end: usize) {
        while self.comment.is_none() && self.k < self.chars.len() && self.chars[self.k].0 < end {
            #[cfg(test)]
            crate::scan::work::scanned();
            let (i, c) = self.chars[self.k];
            if let Some(q) = self.open {
                if q == '\'' && c == '\'' {
                    if self.chars.get(self.k + 1).is_some_and(|(_, n)| *n == '\'') {
                        self.k += 1;
                    } else {
                        self.open = None;
                        self.at_scalar_start = false;
                    }
                } else if q == '"' && c == '\\' {
                    self.k += 1;
                } else if q == '"' && c == '"' {
                    self.open = None;
                    self.at_scalar_start = false;
                }
                self.k += 1;
                continue;
            }
            match c {
                ' ' | '\t' | '\n' | '\r' => {}
                '#' if self.prev.is_none_or(char::is_whitespace) => {
                    if self.comments == Comments::EndTheValue {
                        self.comment = Some(i);
                        return;
                    }
                    while self.chars.get(self.k + 1).is_some_and(|(_, n)| *n != '\n') {
                        self.k += 1;
                    }
                }
                '\'' | '"' if self.at_scalar_start => self.open = Some(c),
                '[' | '{' if self.at_scalar_start => {
                    self.depth += 1;
                    self.at_scalar_start = true;
                }
                ',' if self.depth > 0 => self.at_scalar_start = true,
                ']' | '}' if self.depth > 0 => {
                    self.depth -= 1;
                    self.at_scalar_start = false;
                    if self.depth == 0 && self.close.is_none() {
                        self.close = Some(i);
                    }
                }
                ':' if self.depth > 0 && self.ws_after(self.k) => self.at_scalar_start = true,
                '-' | '?' if self.at_scalar_start && self.depth == 0 && self.ws_after(self.k) => {}
                _ => self.at_scalar_start = false,
            }
            self.prev = Some(c);
            self.k += 1;
        }
    }

    const fn quote(&self) -> Option<char> {
        if self.comment.is_some() { None } else { self.open }
    }

    fn finish(self) -> ValueScan {
        ValueScan { quote: self.quote(), comment: self.comment, close: self.close }
    }
}

pub fn yaml_quote_at(value: &str) -> Option<char> {
    scan_value(value).quote
}

fn unescape_dq(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('u') => {
                let hex: String = it.by_ref().take(4).collect();
                if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    out.push(ch);
                } else {
                    out.push_str("\\u");
                    out.push_str(&hex);
                }
            }
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

enum LineKind {
    BlankOrComment,
    Key(Range<usize>, usize),
    Item(usize),
    BlockScalarText,
    LaterLineOfValue,
}

struct FmLine<'a> {
    start: usize,
    text: &'a str,
    kind: LineKind,
}

fn fm_lines(src: &str, end: usize) -> Vec<FmLine<'_>> {
    let block = &src[..end.min(src.len())];
    let mut out = Vec::new();
    let mut literal_in: Option<usize> = None;
    let mut at = 0;
    for (n, raw) in block.split_inclusive('\n').enumerate() {
        let start = at;
        at += raw.len();
        let text = raw.trim_end_matches(['\n', '\r']);
        if n == 0 || text.trim_end() == "---" || text.trim_end() == "..." {
            continue;
        }
        let lead = text.len() - text.trim_start().len();
        let t = &text[lead..];
        if let Some(k) = literal_in {
            if t.is_empty() || lead > k {
                out.push(FmLine { start, text, kind: LineKind::BlockScalarText });
                continue;
            }
            literal_in = None;
        }
        let kind = if t.is_empty() || t.starts_with('#') {
            LineKind::BlankOrComment
        } else if let Some((k, v)) = fm_key(text) {
            LineKind::Key(k, v)
        } else if t == "-" || t.starts_with("- ") {
            LineKind::Item(lead + 1 + t[1..].len() - t[1..].trim_start().len())
        } else {
            LineKind::LaterLineOfValue
        };
        let value_from = match &kind {
            LineKind::Key(_, v) | LineKind::Item(v) => Some(*v),
            _ => None,
        };
        if value_from.is_some_and(|v| text[v.min(text.len())..].trim_start().starts_with(['|', '>'])) {
            literal_in = Some(lead);
        }
        out.push(FmLine { start, text, kind });
    }
    out
}

fn code_spans(s: &str) -> Vec<Range<usize>> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'`' {
            i += 1;
            continue;
        }
        let run = b[i..].iter().take_while(|c| **c == b'`').count();
        let mut j = i + run;
        let mut found = None;
        while j < b.len() {
            if b[j] == b'`' {
                let r = b[j..].iter().take_while(|c| **c == b'`').count();
                if r == run {
                    found = Some(j + r);
                    break;
                }
                j += r;
            } else {
                j += 1;
            }
        }
        match found {
            Some(e) => {
                out.push(i..e);
                i = e;
            }
            None => i += run,
        }
    }
    out
}

pub(crate) fn front_matter_links(src: &str, end: usize) -> Vec<Link> {
    let mut out = Vec::new();
    if !src[..end.min(src.len())].contains("[[") {
        return out;
    }
    let mut key: Option<String> = None;
    for l in fm_lines(src, end) {
        let value_from = match &l.kind {
            LineKind::BlankOrComment => continue,
            LineKind::Key(k, v) => {
                key = Some(normalize_key(&l.text[k.clone()]));
                *v
            }
            LineKind::Item(v) => *v,
            LineKind::BlockScalarText | LineKind::LaterLineOfValue => 0,
        };
        let Some(name) = key.as_ref().filter(|k| !k.is_empty()) else { continue };
        let value_from = value_from.min(l.text.len());
        let limit = if matches!(l.kind, LineKind::BlockScalarText) {
            l.text.len()
        } else {
            scan_value(&l.text[value_from..]).comment.map_or(l.text.len(), |c| value_from + c)
        };
        let spans = code_spans(&l.text[..limit]);
        let mut in_span = Overlap::new(&spans);
        let mut quotes: Option<Reader> = None;
        let mut cursor = Cursor::at(&l.text[..limit], l.start);
        let mut i = value_from;
        while let Some(off) = l.text[i.min(limit)..limit].find("[[") {
            let open = i + off;
            let embed = open > 0 && l.text.as_bytes()[open - 1] == b'!';
            if in_span.contains(open) {
                i = open + 2;
                continue;
            }
            match cursor.wikilink_at(l.start + open) {
                Some((Inline::WikiLink { range, link }, end)) if end - l.start <= limit => {
                    let range = if embed { range.start - 1..range.end } else { range };
                    let reader = quotes.get_or_insert_with(|| Reader::new(&l.text[value_from..limit], Comments::EndTheValue));
                    reader.read_to(open - value_from);
                    let q = reader.quote();
                    let unq = |s: &str| match q {
                        Some('\'') => s.replace("''", "'"),
                        Some(_) => unescape_dq(s),
                        None => s.to_string(),
                    };
                    out.push(Link {
                        kind: if embed { LinkKind::Embed } else { LinkKind::Wiki },
                        display: unq(link.display()),
                        target: unq(&link.target),
                        heading: link.heading.as_deref().map(unq),
                        range,
                        field: Some(name.clone()),
                    });
                    i = end - l.start;
                }
                _ => i = open + 2,
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FmContext {
    Single,
    Double,
    Literal,
    Flow,
    Plain(Range<usize>),
    Unknown,
}

pub fn front_matter_context(src: &str, end: usize, at: usize) -> FmContext {
    for l in fm_lines(src, end) {
        if at < l.start || at > l.start + l.text.len() {
            continue;
        }
        let value_from = match l.kind {
            LineKind::BlockScalarText => return FmContext::Literal,
            LineKind::BlankOrComment => return FmContext::Unknown,
            LineKind::LaterLineOfValue => {
                return match scan_value(&l.text[..(at - l.start).min(l.text.len())]).quote {
                    Some('\'') => FmContext::Single,
                    Some(_) => FmContext::Double,
                    None => FmContext::Unknown,
                };
            }
            LineKind::Key(_, v) | LineKind::Item(v) => v.min(l.text.len()),
        };
        let rel = at - l.start;
        let value = &l.text[value_from..];
        if let Some(q) = scan_value(&l.text[value_from..rel.max(value_from)]).quote {
            return if q == '\'' { FmContext::Single } else { FmContext::Double };
        }
        let value_end = scan_value(value).comment.map_or(l.text.len(), |c| value_from + c);
        let trimmed = l.text[..value_end].trim_end();
        let first = value.trim_start();
        let begin = l.text.len() - first.len();
        if first.starts_with(['[', '{']) {
            return FmContext::Flow;
        }
        return FmContext::Plain(l.start + begin..l.start + trimmed.len().max(begin));
    }
    FmContext::Unknown
}

pub(crate) fn type_links(links: &mut [Link], fields: &[InlineField]) {
    if fields.is_empty() {
        return;
    }
    for l in links.iter_mut().filter(|l| l.field.is_none() && l.is_internal()) {
        let i = fields.partition_point(|f| f.range.start <= l.range.start);
        let innermost = fields[..i]
            .iter()
            .filter(|f| f.value_range.start <= l.range.start && l.range.end <= f.value_range.end)
            .min_by_key(|f| f.range.len());
        if let Some(f) = innermost {
            l.field = Some(f.name.clone());
        }
    }
}

pub fn preferred_style(src: &str) -> FieldStyle {
    let ex = crate::extract(src);
    let fm_end = ex.front_matter.as_ref().map_or(0, |f| f.range.end);
    let typed = ex.links.iter().filter(|l| l.field.is_some());
    let (fm, inline) = typed.fold((0, 0), |(a, b), l| if l.range.start < fm_end { (a + 1, b) } else { (a, b + 1) });
    if inline > fm || (fm == 0 && inline_fields(src).iter().any(|f| f.style == FieldStyle::Line)) {
        FieldStyle::Line
    } else {
        FieldStyle::FrontMatter
    }
}

fn dq(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn flow_item(raw: &str) -> String {
    let t = crate::frontmatter::yaml_scalar(raw);
    if !t.starts_with('"') && t.contains([',', '[', ']', '{', '}']) { dq(&t) } else { t }
}

pub fn add_link(src: &str, field: &str, target: &str, style: FieldStyle) -> Option<crate::frontmatter::Edit> {
    try_add_link(src, field, target, style).ok().flatten()
}

pub fn try_add_link(src: &str, field: &str, target: &str, style: FieldStyle) -> Result<Option<crate::frontmatter::Edit>, &'static str> {
    use crate::frontmatter::{self, Edit, Value};
    let name = normalize_key(field);
    let link = format!("[[{}]]", target.trim());
    let ex = crate::extract(src);
    let already = ex.links.iter().any(|l| l.field.as_deref() == Some(name.as_str()) && l.target.eq_ignore_ascii_case(target.trim()));
    if already {
        return Ok(None);
    }
    if !is_key(field) || target.trim().is_empty() || target.contains(['[', ']', '|']) || target.chars().any(char::is_control) {
        return Ok(None);
    }
    let nl = if src.contains("\r\n") { "\r\n" } else { "\n" };
    if style == FieldStyle::FrontMatter {
        let fm = ex.front_matter.as_ref();
        let key = fm.and_then(|f| f.fields.keys().find(|k| normalize_key(k) == name).cloned()).unwrap_or_else(|| field.trim().to_string());
        let item = dq(&link);
        let edit = match frontmatter::field_text(src, &key) {
            None => frontmatter::set_field(src, &key, &Value::Str(link)),
            Some(text) => add_to_field(src, text, &key, &item, fm.and_then(|f| f.fields.get(&key)))?,
        };
        let out = edit.apply(src);
        if frontmatter::yaml_valid(src) == Some(true) && frontmatter::yaml_valid(&out) != Some(true) {
            return Err("the result wouldn't be valid YAML");
        }
        return Ok(Some(edit));
    }
    let fields = inline_fields(src);
    let line_fields: Vec<&InlineField> = fields.iter().filter(|f| f.style == FieldStyle::Line).collect();
    if let Some(f) = line_fields.iter().find(|f| f.name == name) {
        let sep = if f.value_range.is_empty() { "" } else { ", " };
        let at = f.value_range.end.max(f.key_range.end + 2);
        let lead = if f.value_range.is_empty() && !src[..at].ends_with(' ') { " " } else { "" };
        return Ok(Some(Edit { range: at..at, text: format!("{lead}{sep}{link}") }));
    }
    let key = field.trim();
    let body = ex.front_matter.as_ref().map_or(0, |f| f.range.end);
    let at = if let Some(last) = line_fields.last() {
        src[last.range.end..].find('\n').map_or(src.len(), |i| last.range.end + i + 1)
    } else {
        let rest = &src[body..];
        let first = rest.trim_start_matches(['\n', '\r']);
        let skipped = rest.len() - first.len();
        if first.starts_with("# ") { first.find('\n').map_or(src.len(), |i| body + skipped + i + 1) } else { body }
    };
    let pre = if at > 0 && !src[..at].ends_with('\n') { nl } else { "" };
    Ok(Some(Edit { range: at..at, text: format!("{pre}{key}:: {link}{nl}") }))
}

fn without_blank_and_comment_lines_at_the_end(text: &str) -> &str {
    let mut content = text.trim_end_matches(['\n', '\r']);
    while let Some(i) = content.rfind('\n') {
        let last = content[i + 1..].trim();
        if last.is_empty() || last.starts_with('#') {
            content = content[..i].trim_end_matches('\r');
        } else {
            break;
        }
    }
    content
}

fn offset_in(whole: &str, slice: &str) -> usize {
    slice.as_ptr() as usize - whole.as_ptr() as usize
}

fn add_to_field(
    src: &str,
    text: &str,
    key: &str,
    item: &str,
    value: Option<&crate::frontmatter::Value>,
) -> Result<crate::frontmatter::Edit, &'static str> {
    use crate::frontmatter::{self, Edit, Value};
    let at = offset_in(src, text);
    let content = without_blank_and_comment_lines_at_the_end(text);
    let first_end = content.find('\n').unwrap_or(content.len());
    let first = content[..first_end].trim_end_matches('\r');
    let multiline = first_end < content.len();
    let (_, vfrom) = fm_key(first).ok_or("its line isn't `key: value`")?;
    let vfrom = vfrom.min(first.len());
    let vend = scan_value(&first[vfrom..]).comment.map_or(first.len(), |c| vfrom + c);
    let raw = &first[vfrom..vend];
    let vtext = raw.trim();
    let vstart = vfrom + raw.len() - raw.trim_start().len();
    if vtext.is_empty() {
        if !multiline {
            return Ok(Edit { range: at + vfrom..at + vfrom, text: format!(" {item}") });
        }
        return match value {
            Some(Value::List(_)) => {
                frontmatter::append_list_item(src, key, item).ok_or("it is a list written in a way that can't be extended")
            }
            _ => Err("it holds nested properties"),
        };
    }
    if vtext.starts_with('[') && !vtext.starts_with("[[") {
        let open = at + vstart;
        let list = &src[open..at + content.len()];
        let close = scan(list, Comments::EndAtTheirLine).close.ok_or("its list isn't closed on a line the reader can follow")?;
        let before = list[..close].trim_end();
        let last_line = before.rfind('\n').map_or(0, |i| i + 1);
        if scan_value(&before[last_line..]).comment.is_some() {
            return Err("its last item is followed by a comment");
        }
        let sep = match before.chars().next_back() {
            Some('[') => "",
            Some(',') => " ",
            _ => ", ",
        };
        let ins = open + before.len();
        return Ok(Edit { range: ins..ins, text: format!("{sep}{item}") });
    }
    if multiline || vtext.starts_with(['|', '>', '&', '*', '!']) {
        return Err("it is a multi-line text, block scalar, anchor or alias");
    }
    let quoted = vtext.len() >= 2
        && vtext.starts_with(['"', '\''])
        && vtext.ends_with(vtext.chars().next().unwrap_or('"'))
        && scan_value(vtext).quote.is_none();
    let old = if quoted { vtext.to_string() } else { flow_item(vtext) };
    Ok(Edit { range: at + vstart..at + vstart + vtext.len(), text: format!("[{old}, {item}]") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract;

    fn typed(src: &str) -> Vec<(Option<String>, String)> {
        extract(src).links.into_iter().map(|l| (l.field, l.target)).collect()
    }

    fn t(field: &str, target: &str) -> (Option<String>, String) {
        (Some(field.into()), target.into())
    }

    #[test]
    fn keys_normalize_like_dataview() {
        assert_eq!(normalize_key("Parent"), "parent");
        assert_eq!(normalize_key("**Basic  Field**"), "basic-field");
        assert_eq!(normalize_key(" see_also "), "see_also");
        assert_eq!(normalize_key("_Up_"), "up");
        assert_eq!(normalize_key("Связь"), "связь");
    }

    #[test]
    fn line_fields_type_their_links() {
        let src = "# N\nparent:: [[Rope]]\nchild:: [[A]], [[B|bee]]\n- up:: [[List Parent]]\n> same:: [[Quoted]]\nplain [[Untyped]]\n";
        assert_eq!(
            typed(src),
            vec![
                t("parent", "Rope"),
                t("child", "A"),
                t("child", "B"),
                t("up", "List Parent"),
                t("same", "Quoted"),
                (None, "Untyped".into())
            ]
        );
    }

    #[test]
    fn bracketed_and_paren_fields() {
        let src = "Claim [supports:: [[Theory]]] and (source:: [[Book#Ch 2]]) but [[Free]] and [md](Other.md).\n";
        assert_eq!(typed(src), vec![t("supports", "Theory"), t("source", "Book"), (None, "Free".into()), (None, "Other".into())]);
        let f = inline_fields(src);
        assert_eq!(f.len(), 2);
        assert_eq!(&src[f[0].range.clone()], "[supports:: [[Theory]]]");
        assert_eq!(&src[f[1].value_range.clone()], "[[Book#Ch 2]]");
        assert_eq!(f[1].style, FieldStyle::Paren);
    }

    #[test]
    fn tasks_need_brackets_and_code_is_skipped() {
        let src = "- [ ] up:: [[NotAField]] [project:: [[P]]]\n`up:: [[Code]]`\n```\nup:: [[Fenced]]\n```\nhttp://x.y::z\n";
        assert_eq!(typed(src), vec![(None, "NotAField".into()), t("project", "P")]);
    }

    #[test]
    fn markdown_links_in_fields() {
        assert_eq!(typed("next:: [Two](Two.md)\n"), vec![t("next", "Two")]);
    }

    #[test]
    fn front_matter_links_are_typed() {
        let src = "---\ntitle: X\nup: \"[[Parent]]\"\nrelated: [\"[[A]]\", \"[[B|b]]\"]\ndown:\n  - \"[[C]]\"\n  - '[[D#h]]'\n\"Odd Key\": \"[[E]]\"\ncover: \"![[pic.png]]\"\n---\nBody [[F]]\n";
        let links = extract(src).links;
        let got: Vec<_> = links.iter().map(|l| (l.field.clone(), l.target.clone())).collect();
        assert_eq!(
            got,
            vec![
                t("up", "Parent"),
                t("related", "A"),
                t("related", "B"),
                t("down", "C"),
                t("down", "D"),
                t("odd-key", "E"),
                t("cover", "pic.png"),
                (None, "F".into())
            ]
        );
        for l in &links {
            assert!(src[l.range.clone()].starts_with("[[") || src[l.range.clone()].starts_with("![["));
        }
        assert_eq!(links[6].kind, LinkKind::Embed);
    }

    #[test]
    fn adding_links_keeps_the_note_s_style() {
        let add = |src: &str, f: &str, t: &str| {
            let style = preferred_style(src);
            add_link(src, f, t, style).map(|e| e.apply(src))
        };
        assert_eq!(add("# A\nbody\n", "up", "Root").unwrap(), "---\nup: \"[[Root]]\"\n---\n# A\nbody\n");
        let one = "---\ntitle: A  # kept\nup: \"[[Root]]\"\n---\nbody\n";
        assert_eq!(add(one, "up", "Other").unwrap(), "---\ntitle: A  # kept\nup: [\"[[Root]]\", \"[[Other]]\"]\n---\nbody\n");
        let flow = "---\nrelated: [\"[[A]]\"]   # c\nz: 1\n---\n";
        assert_eq!(add(flow, "related", "B").unwrap(), "---\nrelated: [\"[[A]]\", \"[[B]]\"]   # c\nz: 1\n---\n");
        let block = "---\ndown:\n  - \"[[A]]\"\nz: 1\n---\n";
        assert_eq!(add(block, "Down", "B").unwrap(), "---\ndown:\n  - \"[[A]]\"\n  - \"[[B]]\"\nz: 1\n---\n");
        assert!(add(block, "down", "a").is_none(), "already linked");
        let bare = "---\nup: [[A]]\n---\n";
        assert_eq!(add(bare, "up", "B").unwrap(), "---\nup: [\"[[A]]\", \"[[B]]\"]\n---\n");
        let inline = "# T\nparent:: [[A]]\nstatus:: draft\n\nText.\n";
        assert_eq!(add(inline, "parent", "B").unwrap(), "# T\nparent:: [[A]], [[B]]\nstatus:: draft\n\nText.\n");
        assert_eq!(add(inline, "supports", "C").unwrap(), "# T\nparent:: [[A]]\nstatus:: draft\nsupports:: [[C]]\n\nText.\n");
        let titled = "---\ntags: [x]\n---\n# T\r\nstatus:: x [[Q]]\r\n";
        assert_eq!(preferred_style(titled), FieldStyle::Line);
        assert_eq!(add(titled, "next", "N").unwrap(), "---\ntags: [x]\n---\n# T\r\nstatus:: x [[Q]]\r\nnext:: [[N]]\r\n");
        assert_eq!(add_link("# T", "up", "R", FieldStyle::Line).unwrap().apply("# T"), "# T\nup:: [[R]]\n");
        for src in [one, flow, block, inline, titled] {
            let out = add(src, "see also", "Zed").unwrap();
            assert!(extract(&out).links.iter().any(|l| l.field.as_deref() == Some("see-also") && l.target == "Zed"), "{out}");
        }
    }

    #[test]
    fn yaml_quotes() {
        assert_eq!(yaml_quote_at(" [\"[[A's]]\", '"), Some('\''));
        assert_eq!(yaml_quote_at(" 'it''s "), Some('\''));
        assert_eq!(yaml_quote_at(" ['a', \"b\\\"c"), Some('"'));
        assert_eq!(yaml_quote_at(" Bob's "), None, "an apostrophe inside a plain value opens nothing");
        assert_eq!(yaml_quote_at(" a 'b "), None);
        assert_eq!(yaml_quote_at(" 'a' "), None);
        let links = extract("---\nup: [\"[[A's]]\", '[[B''s|x]]']\n---\n").links;
        assert_eq!(links.iter().map(|l| l.target.as_str()).collect::<Vec<_>>(), ["A's", "B's"]);
    }

    #[test]
    fn front_matter_links_skip_comments_and_code_spans() {
        let src = "---\nup: x # see [[Old]]\n# [[Whole line]]\nrel: \"[[Kept # not a comment]]\"  # [[Gone]]\ncode: \"`[[In code]]`\"\nlist:\n  - \"[[A]]\" # [[B]]\n  # [[C]]\n  - '[[D]]'\nlit: |\n  # [[Literal]] stays\n---\n";
        let got: Vec<_> = extract(src).links.into_iter().map(|l| l.target).collect();
        assert_eq!(got, ["Kept", "A", "D", "Literal"]);
        assert_eq!(typed("---\nup: \"[P](Projects.md)\"\n---\n"), [], "a Markdown link in a property is not a typed link");
    }

    #[test]
    fn adding_a_link_keeps_comments_layout_and_nesting() {
        let add = |src: &str, f: &str, t: &str| try_add_link(src, f, t, FieldStyle::FrontMatter).map(|e| e.map(|e| e.apply(src)));
        assert_eq!(
            add("---\nup: \"[[A]]\"   # parent\n---\n", "up", "X").unwrap().unwrap(),
            "---\nup: [\"[[A]]\", \"[[X]]\"]   # parent\n---\n"
        );
        assert_eq!(
            add("---\nup: 'a'  # c\n---\n", "up", "X").unwrap().unwrap(),
            "---\nup: ['a', \"[[X]]\"]  # c\n---\n",
            "the value keeps its own quotes and the comment stays"
        );
        let multi = "---\nup: [\n  \"[[A]]\",   # first\n  \"[[B]]\"\n]\nz: 1\n---\n";
        assert_eq!(
            add(multi, "up", "X").unwrap().unwrap(),
            "---\nup: [\n  \"[[A]]\",   # first\n  \"[[B]]\", \"[[X]]\"\n]\nz: 1\n---\n",
            "a list over several lines stays so"
        );
        assert!(add("---\nup: >\n  folded\n---\n", "up", "X").is_err(), "a block scalar is refused, not collapsed");
        assert!(add("---\nup: &a x\n---\n", "up", "X").is_err(), "an anchor is refused");
        let nested = "---\nmeta:\n  up: \"[[A]]\"\n---\n";
        assert_eq!(
            add(nested, "up", "X").unwrap().unwrap(),
            "---\nmeta:\n  up: \"[[A]]\"\nup: \"[[X]]\"\n---\n",
            "the nested key's link is not copied up"
        );
        let dup = "---\nup: \"[[A]]\"\nup: \"[[B]]\"\n---\n";
        let out = add(dup, "up", "X").unwrap().unwrap();
        assert!(out.contains("up: \"[[A]]\"\n") && !out.contains("[[A]]\", \"[[B]]"), "of a key written twice only one changes: {out}");
        for src in ["---\nz: 1\n---\n", "---\nup: [\"[[A]]\"]\n---\n", "---\nup:\n  - \"[[A]]\"\n---\n", "---\nup: \"[[A]]\"\n---\n"] {
            let out = add(src, "up", "Say \"hi\" \\ there").unwrap().unwrap();
            assert_eq!(crate::frontmatter::yaml_valid(&out), Some(true), "{out}");
            assert!(extract(&out).links.iter().any(|l| l.target == "Say \"hi\" \\ there"), "{out}");
        }
    }

    #[test]
    fn only_dataview_keys_make_fields() {
        assert!(typed("[[X]]:: y [[Z]]\n").iter().all(|l| l.0.is_none()), "a link before `::` is no key");
        assert_eq!(inline_fields("see http://x.y::z\n"), [], "a URL before `::` is no key");
        assert_eq!(typed("**Up**:: [[X]]\n"), vec![t("up", "X")], "formatting around a key is dropped");
        assert_eq!(typed("🎅:: [[Gift]]\n"), vec![t("🎅", "Gift")]);
    }

    mod old {
        use super::super::{Cursor, Inline, LineKind, Link, LinkKind, ValueScan, code_spans, fm_lines, normalize_key, unescape_dq};

        pub(super) fn scan(value: &str, lines: bool) -> ValueScan {
            let mut close = None;
            let chars: Vec<(usize, char)> = value.char_indices().collect();
            let ws_after = |k: usize| chars.get(k + 1).is_none_or(|(_, c)| c.is_whitespace());
            let (mut open, mut at_start, mut depth, mut prev): (Option<char>, bool, usize, Option<char>) = (None, true, 0, None);
            let mut k = 0;
            while k < chars.len() {
                let (i, c) = chars[k];
                if let Some(q) = open {
                    if q == '\'' && c == '\'' {
                        if chars.get(k + 1).is_some_and(|(_, n)| *n == '\'') {
                            k += 1;
                        } else {
                            open = None;
                            at_start = false;
                        }
                    } else if q == '"' && c == '\\' {
                        k += 1;
                    } else if q == '"' && c == '"' {
                        open = None;
                        at_start = false;
                    }
                    k += 1;
                    continue;
                }
                match c {
                    ' ' | '\t' | '\n' | '\r' => {}
                    '#' if prev.is_none_or(char::is_whitespace) => {
                        if !lines {
                            return ValueScan { quote: None, comment: Some(i), close };
                        }
                        while chars.get(k + 1).is_some_and(|(_, n)| *n != '\n') {
                            k += 1;
                        }
                    }
                    '\'' | '"' if at_start => open = Some(c),
                    '[' | '{' if at_start => {
                        depth += 1;
                        at_start = true;
                    }
                    ',' if depth > 0 => at_start = true,
                    ']' | '}' if depth > 0 => {
                        depth -= 1;
                        at_start = false;
                        if depth == 0 && close.is_none() {
                            close = Some(i);
                        }
                    }
                    ':' if depth > 0 && ws_after(k) => at_start = true,
                    '-' | '?' if at_start && depth == 0 && ws_after(k) => {}
                    _ => at_start = false,
                }
                prev = Some(c);
                k += 1;
            }
            ValueScan { quote: open, comment: None, close }
        }

        pub(super) fn front_matter_links(src: &str, end: usize, scan_value: fn(&str) -> ValueScan) -> Vec<Link> {
            let mut out = Vec::new();
            if !src[..end.min(src.len())].contains("[[") {
                return out;
            }
            let mut key: Option<String> = None;
            for l in fm_lines(src, end) {
                let value_from = match &l.kind {
                    LineKind::BlankOrComment => continue,
                    LineKind::Key(k, v) => {
                        key = Some(normalize_key(&l.text[k.clone()]));
                        *v
                    }
                    LineKind::Item(v) => *v,
                    LineKind::BlockScalarText | LineKind::LaterLineOfValue => 0,
                };
                let Some(name) = key.as_ref().filter(|k| !k.is_empty()) else { continue };
                let value_from = value_from.min(l.text.len());
                let limit = if matches!(l.kind, LineKind::BlockScalarText) {
                    l.text.len()
                } else {
                    scan_value(&l.text[value_from..]).comment.map_or(l.text.len(), |c| value_from + c)
                };
                let spans = code_spans(&l.text[..limit]);
                let mut cursor = Cursor::at(&l.text[..limit], l.start);
                let mut i = value_from;
                while let Some(off) = l.text[i.min(limit)..limit].find("[[") {
                    let open = i + off;
                    let embed = open > 0 && l.text.as_bytes()[open - 1] == b'!';
                    if spans.iter().any(|r| r.contains(&open)) {
                        i = open + 2;
                        continue;
                    }
                    match cursor.wikilink_at(l.start + open) {
                        Some((Inline::WikiLink { range, link }, end)) if end - l.start <= limit => {
                            let range = if embed { range.start - 1..range.end } else { range };
                            let q = scan_value(&l.text[value_from..open]).quote;
                            let unq = |s: &str| match q {
                                Some('\'') => s.replace("''", "'"),
                                Some(_) => unescape_dq(s),
                                None => s.to_string(),
                            };
                            out.push(Link {
                                kind: if embed { LinkKind::Embed } else { LinkKind::Wiki },
                                display: unq(link.display()),
                                target: unq(&link.target),
                                heading: link.heading.as_deref().map(unq),
                                range,
                                field: Some(name.clone()),
                            });
                            i = end - l.start;
                        }
                        _ => i = open + 2,
                    }
                }
            }
            out
        }
    }

    fn fresh_scan(value: &str) -> ValueScan {
        old::scan(value, false)
    }

    const YAML_PIECES: &[&str] = &[
        "[[a]]",
        "![[e]]",
        "[[b|c]]",
        "[[d#h]]",
        "[[",
        "]]",
        "[",
        "]",
        "{",
        "}",
        ",",
        ": ",
        ":",
        "- ",
        "-",
        "?",
        "? ",
        "'",
        "''",
        "\"",
        "\\\"",
        "\\",
        "#",
        " # note ",
        " ",
        "  ",
        "\t",
        "`",
        "``",
        "|",
        ">",
        "\u{e9}",
        "\u{65e5}\u{672c}",
        "\u{1f385}",
        "x",
        "a b",
    ];

    const SHAPES_THE_READER_TELLS_APART: &[&str] = &[
        " # [[c]]",
        " # 'q [[c]]",
        "#[[c]]",
        "a#b [[c]]",
        "'[[a]]'",
        "'[[it''s]]'",
        "'x' [[a]]",
        "'x''[[a]]",
        "\"[[a]]\"",
        "\"\\\" [[a]]\"",
        "\"\\\\\" [[a]]",
        "\"\\'[[a]]",
        "[ [[a]] ]",
        "[[[a]], [[b]]]",
        "[ # [[c]]\n [[a]] ]",
        "[ 'x', '[[it''s]]' ]",
        "{k: [[a]]}",
        "{k: '[[it''s]]'}",
        "{k:'[[it''s]]'}",
        "{k: x, j: \"[[a]]\"}",
        "- '[[it''s]]'",
        "? '[[it''s]]'",
        "[- '[[it''s]]']",
        "[? '[[it''s]]']",
        "-'[[it''s]]'",
        "'a' # 'b [[c]]",
        "'\u{e9}' \"\u{65e5}\" '[[a]]'",
    ];

    fn fm_pieces() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        let token = prop_oneof![
            5 => prop::sample::select(SHAPES_THE_READER_TELLS_APART),
            3 => prop::sample::select(YAML_PIECES),
        ];
        let prefix =
            prop::sample::select(vec!["up: ", "key: ", "up: [", "up: {k: ", "  - ", "up: - ", "up: # c ", "up: '", "up: \"", "", "up: "]);
        let line = (prefix, prop::collection::vec(token, 1..7), prop::sample::select(vec!["\n", "\n", "\r\n", "\n  "]))
            .prop_map(|(p, t, nl)| format!("{p}{}{nl}", t.concat()));
        prop::collection::vec(line, 1..5).prop_map(|v| format!("---\n{}---\nbody [[z]]\n", v.concat()))
    }

    fn same_links_as_old(src: &str) {
        let end = src.find("\n---\nbody").map_or(src.len(), |n| n + 5);
        assert_eq!(front_matter_links(src, end), old::front_matter_links(src, end, fresh_scan), "{src:?}");
    }

    #[test]
    fn front_matter_links_are_the_old_ones_on_written_cases() {
        for fm in [
            "up: [[a]] '[[b]]' \"[[c]]\" [[d]]",
            "up: \"a\\\" [[b]] \\\\\" [[c]] 'it''s [[d]]' [[e]]",
            "up: ['[[a]]', \"[[b]]\", [[c]]]  # [[no]]\nk:\n  - '[[d]]''s'\n  - \"[[e\\\\]]\"",
            "up: `[[no]]` [[yes]] ``[[no]] `` [[yes]] ` [[yes]]",
            "up: \u{e9}\u{65e5}\"[[a]]\" \u{1f385}'[[b]]'\r\nz: ![[c]] [[ [[d]] [[e",
            "up: |\n  [[a]] # \"[[b]] 'c' [[d]]\n  \"[[e]] #x [[f]]\nk: 1",
            "up: \"a\\\n [[b]] \"x\" [[c]]\"\nk: [[d]]",
        ] {
            same_links_as_old(&format!("---\n{fm}\n---\nbody\n"));
        }
    }

    #[test]
    fn the_resumable_reader_reads_like_the_old_one() {
        for v in ["a: 'x' \"y\" [z] {w: 1} # c", "'it''s' \"\\\"\" - ? : # x", "[a, 'b', \"c\"] d"] {
            let new = scan_value(v);
            let old = old::scan(v, false);
            assert_eq!((new.quote, new.comment, new.close), (old.quote, old.comment, old.close), "{v:?}");
        }
    }

    fn read(v: &str, lines: bool) -> (Option<char>, Option<usize>, Option<usize>) {
        let s = scan(v, if lines { Comments::EndAtTheirLine } else { Comments::EndTheValue });
        (s.quote, s.comment, s.close)
    }

    fn read_old(v: &str, lines: bool) -> (Option<char>, Option<usize>, Option<usize>) {
        let s = old::scan(v, lines);
        (s.quote, s.comment, s.close)
    }

    #[test]
    fn the_reader_finds_what_the_old_one_finds_where_each_mutant_goes_wrong() {
        type Row = (&'static str, &'static str, bool, (Option<char>, Option<usize>, Option<usize>));
        let rows: &[Row] = &[
            ("comment-skip: the line after a comment is read from its start", "[ # c\n]", true, (None, None, Some(6))),
            ("comment-skip: the line end after a comment is read", "[ # c\n# ]\n]", true, (None, None, Some(10))),
            ("comment-skip: a quote opens on the line after a comment", "[ # c\n'a", true, (Some('\''), None, None)),
            ("close: a list that is not closed has no close", "[[a], b", false, (None, None, None)),
            ("close: a map in a list that is not closed has no close", "[{a: 1}, b", false, (None, None, None)),
            ("close: an inner list's `]` is not the close", "[[a], b]", false, (None, None, Some(7))),
            ("close: an inner map's `}` is not the close", "[{a: 1}, b]", false, (None, None, Some(10))),
            ("ws_after: a quote opens after `: ` in a map", "{k: 'a", false, (Some('\''), None, None)),
            ("ws_after: no quote opens after `:` and a letter", "{k:'a", false, (None, None, None)),
            ("ws_after: a quote opens after a dash and a space", "- 'a", false, (Some('\''), None, None)),
            ("ws_after: a quote opens after `?` and a space", "? \"a", false, (Some('"'), None, None)),
            ("ws_after: no quote opens after a dash and a letter", "-'a", false, (None, None, None)),
            ("depth: a dash in a list does not let a quote open", "[- 'a", false, (None, None, None)),
            ("depth: a `?` in a list does not let a quote open", "[? 'a", false, (None, None, None)),
            ("depth: a colon outside a list does not let a quote open", "a: 'b", false, (None, None, None)),
            ("depth: a dash at the end of a value is read", "[a, -", false, (None, None, None)),
        ];
        for (mutant_and_rule, v, lines, want) in rows {
            assert_eq!(read(v, *lines), *want, "{mutant_and_rule}: {v:?}");
            assert_eq!(read_old(v, *lines), *want, "the old reader, {mutant_and_rule}: {v:?}");
        }
    }

    #[test]
    fn the_reader_stops_before_the_byte_it_is_given() {
        let mut r = Reader::new("'ab'", Comments::EndTheValue);
        r.read_to(0);
        assert_eq!(r.quote(), None, "the quote at byte 0 is not read yet");
        r.read_to(1);
        assert_eq!(r.quote(), Some('\''), "it is read once the end is past it");
        r.read_to(3);
        assert_eq!(r.quote(), Some('\''), "the closing quote at byte 3 is not read yet");
        r.read_to(4);
        assert_eq!(r.quote(), None);
        let mut r = Reader::new("a: 'x' [[l]] \"y\\\" [[m]]\"", Comments::EndTheValue);
        let at: Vec<usize> = r.chars.iter().map(|(i, _)| *i).collect();
        for e in at {
            r.read_to(e);
            let mut fresh = Reader::new("a: 'x' [[l]] \"y\\\" [[m]]\"", Comments::EndTheValue);
            fresh.read_to(e);
            assert_eq!(r.quote(), fresh.quote(), "at {e}");
        }
    }

    #[test]
    fn the_links_after_a_quote_or_a_comment_are_read_as_the_old_code_reads_them() {
        let rows: &[(&str, &str, &[&str])] = &[
            ("ws_after, depth: a quote opens after `: ` in a map", "up: {k: '[[it''s]]'}", &["it's"]),
            ("ws_after: no quote opens after `:` and a letter", "up: {k:'[[it''s]]'}", &["it''s"]),
            ("ws_after: a quote opens after a dash and a space", "up: - '[[it''s]]'", &["it's"]),
            ("ws_after: a quote opens after `?` and a space", "up: ? '[[it''s]]'", &["it's"]),
            ("ws_after: no quote opens after a dash and a letter", "up: -'[[it''s]]'", &["it''s"]),
            ("depth: a dash in a list does not let a quote open", "up: [- '[[it''s]]']", &["it''s"]),
            ("depth: a `?` in a list does not let a quote open", "up: [? '[[it''s]]']", &["it''s"]),
            ("depth: a quote opens after a comma in a list", "up: [x, '[[it''s]]']", &["it's"]),
            ("comment: a link after a comment is not read", "up: [[a]] # [[b]]", &["a"]),
            ("comment: a `#` without white space before it is no comment", "up: a#[[b]]", &["b"]),
            ("comment: a `#` at the start of a value is a comment", "up: #[[b]]", &[]),
            ("comment: a `#` inside a quote is no comment", "up: '# [[it''s]]'", &["it's"]),
            ("comment: a quote in a comment opens nothing", "up: 'a' # 'b\nk: '[[it''s]]'", &["it's"]),
            ("comment: a quote closed just before a link", "up: 'x'[[a]] \"y\"[[b\\\"]]", &["a", "b\\\""]),
            ("escape: an escaped quote does not close the string", "up: \"\\\" [[a\\\\]]\"", &["a\\"]),
            ("escape: a backslash before the closing quote", "up: \"a\\\\\" [[b\\\"]]", &["b\\\""]),
            ("quote: a quote that closes right at a link", "up: 'x' [[it''s]]", &["it''s"]),
            ("quote: a doubled quote stays inside the string", "up: 'a''[[it''s]]'", &["it's"]),
        ];
        for (mutant_and_rule, fm, want) in rows {
            let src = format!("---\n{fm}\n---\nbody\n");
            let end = src.len() - 5;
            let got: Vec<String> = front_matter_links(&src, end).into_iter().map(|l| l.target).collect();
            assert_eq!(got, *want, "{mutant_and_rule}: {fm:?}");
            let old: Vec<String> = old::front_matter_links(&src, end, fresh_scan).into_iter().map(|l| l.target).collect();
            assert_eq!(old, *want, "the old function, {mutant_and_rule}: {fm:?}");
        }
    }

    #[test]
    fn a_link_inside_a_code_span_is_skipped_and_one_right_after_it_is_not() {
        let src = "---\nup: `[[a]]` [[b]] `x` `[[c]]` [[d]]``[[e]]``[[f]]\n---\nbody\n";
        let end = src.len() - 5;
        let got: Vec<String> = front_matter_links(src, end).into_iter().map(|l| l.target).collect();
        assert_eq!(got, ["b", "d", "f"]);
        let old: Vec<String> = old::front_matter_links(src, end, fresh_scan).into_iter().map(|l| l.target).collect();
        assert_eq!(old, ["b", "d", "f"]);
    }

    #[test]
    fn the_generator_is_not_blind_its_front_matter_is_mostly_made_of_the_shapes_the_reader_tells_apart() {
        use proptest::strategy::{Strategy, ValueTree};
        let mut runner = proptest::test_runner::TestRunner::deterministic();
        let strategy = fm_pieces();
        let n = 1000;
        let (mut quote, mut comment, mut flow, mut nonempty, mut escaped, mut doubled) = (0, 0, 0, 0, 0, 0);
        for _ in 0..n {
            let src = strategy.new_tree(&mut runner).unwrap().current();
            let end = src.find("\n---\nbody").map_or(src.len(), |x| x + 5);
            let links = front_matter_links(&src, end);
            nonempty += usize::from(!links.is_empty());
            let before_links: Vec<&str> = src.lines().filter_map(|l| l.find("[[").map(|at| &l[..at])).collect();
            quote += usize::from(before_links.iter().any(|b| b.contains(['\'', '"'])));
            comment += usize::from(before_links.iter().any(|b| b.contains('#')));
            flow += usize::from(before_links.iter().any(|b| b.contains(['[', '{'])));
            escaped += usize::from(before_links.iter().any(|b| b.contains("\\\"") || b.contains("\\\\")));
            doubled += usize::from(links.iter().any(|l| l.target.contains('\'')));
        }
        let at_least =
            |what: &str, got: usize, per_cent: usize| assert!(got * 100 >= per_cent * n, "{what}: {got} of {n}, want {per_cent}%");
        at_least("a link after a quote", quote, 70);
        at_least("a link after a comment marker", comment, 50);
        at_least("a link after a flow bracket", flow, 60);
        at_least("a link after an escape", escaped, 15);
        at_least("a link read in single quotes", doubled, 15);
        at_least("front matter with a link", nonempty, 80);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(crate::test_notes::cases(2000)))]

        #[test]
        fn front_matter_links_are_the_old_ones_on_generated_front_matter(src in fm_pieces()) {
            same_links_as_old(&src);
        }

        #[test]
        fn the_reader_reads_the_values_of_generated_front_matter_as_the_old_one_does(v in fm_pieces()) {
            for text in std::iter::once(v.as_str()).chain(v.lines()) {
                proptest::prop_assert_eq!(read(text, false), read_old(text, false), "{:?}", text);
                proptest::prop_assert_eq!(read(text, true), read_old(text, true), "{:?}", text);
            }
        }

        #[test]
        fn the_reader_gives_the_old_quote_at_every_place(v in fm_pieces()) {
            let mut reader = Reader::new(&v, Comments::EndTheValue);
            for (at, _) in v.match_indices("[[") {
                reader.read_to(at);
                proptest::prop_assert_eq!(reader.quote(), old::scan(&v[..at], false).quote, "{:?} at {}", v, at);
            }
        }
    }
}
