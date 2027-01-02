// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

use pulldown_cmark::{Event, LinkType, Parser, Tag, TagEnd};

use crate::frontmatter::{self, FrontMatter};
use crate::outline::Heading;
use crate::scan::{Inline, scan_with};
use crate::words::words;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkKind {
    Wiki,
    Embed,
    Relative,
    External,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub kind: LinkKind,
    pub target: String,
    pub heading: Option<String>,
    pub display: String,
    pub range: Range<usize>,
    pub field: Option<String>,
}

impl Link {
    pub fn is_internal(&self) -> bool {
        !matches!(self.kind, LinkKind::External)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Task {
    pub done: bool,
    pub text: String,
    pub offset: usize,
    pub due: Option<String>,
    pub scheduled: Option<String>,
    pub start: Option<String>,
    pub done_on: Option<String>,
    pub created: Option<String>,
    pub recurrence: Option<String>,
    pub priority: Option<u8>,
    pub reminder: Option<String>,
    pub time_block: Option<(String, String)>,
    pub meta_range: Option<Range<usize>>,
    pub time_spent: Option<String>,
    pub estimate: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    pub words: usize,
    pub chars: usize,
    pub lines: usize,
    pub reading_minutes: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Extracted {
    pub front_matter: Option<FrontMatter>,
    pub headings: Vec<Heading>,
    pub links: Vec<Link>,
    pub tags: Vec<String>,
    pub tasks: Vec<Task>,
    pub stats: Stats,
    pub plain: String,
}

impl Extracted {
    pub fn title(&self) -> Option<&str> {
        self.front_matter
            .as_ref()
            .and_then(FrontMatter::title)
            .or_else(|| self.headings.iter().find(|h| h.level == 1).map(|h| h.text.as_str()))
    }
}

use quire_base::enc::percent_decode_lossy as percent_decode;

fn is_external(url: &str) -> bool {
    url.contains("://") || url.starts_with("mailto:") || url.starts_with("tel:")
}

pub fn internal_target(dest: &str) -> (String, Option<String>) {
    let (path, heading) = match dest.split_once('#') {
        Some((p, h)) => (p, Some(percent_decode(h))),
        None => (dest, None),
    };
    let path = percent_decode(path);
    let path = path.strip_suffix(".md").unwrap_or(&path).trim_start_matches("./").to_string();
    (path, heading.filter(|h| !h.is_empty()))
}

fn strip_wikilinks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find("[[") {
        let Some(close) = rest[open + 2..].find("]]") else {
            break;
        };
        out.push_str(rest[..open].trim_end_matches('!'));
        let inner = &rest[open + 2..open + 2 + close];
        let shown = match inner.split_once('|') {
            Some((_, alias)) => alias,
            None => inner.split('#').find(|p| !p.is_empty()).unwrap_or(inner),
        };
        out.push_str(shown.trim());
        rest = &rest[open + 2 + close + 2..];
    }
    out.push_str(rest);
    out
}

const WORDS_READ_PER_MINUTE: usize = 230;

fn without_callout_markers_and_block_ids(plain: &str) -> String {
    plain
        .split('\n')
        .map(|line| {
            let line = crate::callout::parse_header(&format!("> {line}")).map_or(line, |h| &line[h.marker.end - "> ".len()..]);
            crate::callout::block_id(line).map_or_else(|| line.to_string(), |(r, _)| line[..r.start].to_string())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Default)]
struct Prose {
    text: String,
    in_code_block: bool,
    in_meta: bool,
}

impl Prose {
    fn event(&mut self, ev: &Event<'_>) {
        match ev {
            Event::Start(Tag::CodeBlock(_)) => self.in_code_block = true,
            Event::End(TagEnd::CodeBlock) => self.in_code_block = false,
            Event::Start(Tag::MetadataBlock(_)) => self.in_meta = true,
            Event::End(TagEnd::MetadataBlock(_)) => self.in_meta = false,
            Event::Text(t) | Event::Code(t) if !self.in_meta && !self.in_code_block => self.text.push_str(t),
            Event::SoftBreak | Event::HardBreak => self.text.push(' '),
            Event::End(TagEnd::Paragraph | TagEnd::Item | TagEnd::Heading(_) | TagEnd::TableCell) => self.text.push('\n'),
            _ => {}
        }
    }

    fn finish(mut self) -> String {
        if self.text.contains("[!") || self.text.contains('^') {
            self.text = without_callout_markers_and_block_ids(&self.text);
        }
        strip_wikilinks(&self.text)
    }
}

pub fn prose(src: &str) -> String {
    let mut prose = Prose::default();
    let parsed = crate::parse_source(src);
    for ev in Parser::new_ext(&parsed, crate::options()) {
        prose.event(&ev);
    }
    prose.finish()
}

pub fn extract(src: &str) -> Extracted {
    let mut out = Extracted { front_matter: frontmatter::parse(src), ..Default::default() };
    let mut outliner = crate::outline::Outliner::default();
    let mut verbatim = crate::scan::Verbatim::default();

    let mut link_stack: Vec<(Range<usize>, String, String)> = Vec::new();
    let mut in_task: Option<(bool, usize, String)> = None;
    let mut prose = Prose::default();

    let parsed = crate::parse_source(src);
    for (ev, range) in Parser::new_ext(&parsed, crate::options()).into_offset_iter() {
        outliner.event(&ev, &range);
        verbatim.event(src, &ev, &range);
        prose.event(&ev);
        match ev {
            Event::Start(Tag::Link { link_type, dest_url, .. }) => {
                let dest = if link_type == LinkType::Email { format!("mailto:{dest_url}") } else { dest_url.to_string() };
                link_stack.push((range, dest, String::new()));
            }
            Event::End(TagEnd::Link) => {
                if let Some((range, dest, display)) = link_stack.pop() {
                    let link = if is_external(&dest) {
                        Link { kind: LinkKind::External, target: dest, heading: None, display, range, field: None }
                    } else {
                        let (target, heading) = internal_target(&dest);
                        Link { kind: LinkKind::Relative, target, heading, display, range, field: None }
                    };
                    out.links.push(link);
                }
            }
            Event::TaskListMarker(done) => in_task = Some((done, range.start, String::new())),
            Event::End(TagEnd::Paragraph | TagEnd::Item) => {
                if let Some((done, offset, text)) = in_task.take() {
                    let mut task = Task { done, text: text.trim().to_string(), offset, ..Task::default() };
                    let line_start = src[..offset.min(src.len())].rfind('\n').map_or(0, |i| i + 1);
                    let line_end = src[offset.min(src.len())..].find('\n').map_or(src.len(), |i| offset + i);
                    crate::tasks::parse_meta(&src[line_start..line_end], offset - line_start, &mut task);
                    out.tasks.push(task);
                }
            }
            Event::Text(t) | Event::Code(t) => {
                if prose.in_meta {
                    continue;
                }
                if let Some((_, _, d)) = link_stack.last_mut() {
                    d.push_str(&t);
                }
                if let Some((_, _, text)) = in_task.as_mut() {
                    text.push_str(&t);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some((_, _, text)) = in_task.as_mut() {
                    text.push(' ');
                }
            }
            _ => {}
        }
    }

    out.headings = outliner.out;

    let verbatim = verbatim.finish();
    let mut tags: Vec<String> = out.front_matter.as_ref().map_or_default(FrontMatter::tags);
    for inline in scan_with(src, &verbatim) {
        match inline {
            Inline::WikiLink { range, link } => out.links.push(Link {
                kind: if link.embed { LinkKind::Embed } else { LinkKind::Wiki },
                display: link.display().to_string(),
                target: link.target,
                heading: link.heading,
                range,
                field: None,
            }),
            Inline::Tag { name, .. } => tags.push(name),
            Inline::Highlight { .. } => {}
        }
    }
    if let Some(fm) = &out.front_matter {
        out.links.extend(crate::fields::front_matter_links(src, fm.range.end));
    }
    out.links.sort_by_key(|l| l.range.start);
    crate::fields::type_links(&mut out.links, &crate::fields::inline_fields_with(src, &verbatim));
    let mut seen = std::collections::HashSet::new();
    out.tags = tags.into_iter().filter(|t| seen.insert(t.to_lowercase())).collect();

    out.plain = prose.finish();
    let words = words(&out.plain).count();
    out.stats =
        Stats { words, chars: src.chars().count(), lines: src.lines().count(), reading_minutes: words.div_ceil(WORDS_READ_PER_MINUTE) };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: &str = "---\ntags: [project]\n---\n# Quire Plan\n\nSee [[Rope Notes#Undo|undo]], [spec](docs/My%20Spec.md#api) and [site](https://example.com).\n\n- [ ] write parser #todo\n- [x] pick rope\n\n```\n[[ignored]] #ignored\n```\n";

    #[test]
    fn extracts_everything() {
        let e = extract(NOTE);
        assert_eq!(e.title(), Some("Quire Plan"));
        let kinds: Vec<_> = e.links.iter().map(|l| (l.kind, l.target.as_str())).collect();
        assert_eq!(
            kinds,
            vec![(LinkKind::Wiki, "Rope Notes"), (LinkKind::Relative, "docs/My Spec"), (LinkKind::External, "https://example.com"),]
        );
        assert_eq!(e.links[0].display, "undo");
        assert_eq!(e.links[1].heading.as_deref(), Some("api"));
        assert_eq!(e.tags, vec!["project", "todo"]);
        assert_eq!(e.tasks.len(), 2);
        assert_eq!(e.tasks[0].text, "write parser #todo");
        assert!(e.tasks[1].done);
        assert!(e.stats.words >= 10);
        assert!(!e.plain.contains("ignored"));
        assert!(e.plain.contains("See undo,") && !e.plain.contains('|'));
    }

    #[test]
    fn prose_alone_and_headings_alone_are_what_extract_gives() {
        for note in crate::test_notes::fixture_notes().iter().map(String::as_str).chain([NOTE]) {
            let e = extract(note);
            assert_eq!(prose(note), e.plain);
            assert_eq!(crate::outline(note), e.headings);
        }
    }
    #[test]
    fn prose_keeps_text_around_code_and_front_matter_and_joins_wrapped_lines() {
        let note = "---\ntitle: Hidden\n---\n\nA wrapped\nline.  \nBroken.\n\n```\nhidden\n```\n\nAfter code.\n\nMarked. ^an-id\n\n- [ ] A wrapped\n  task\n";
        let e = extract(note);
        assert_eq!(e.plain, "A wrapped line. Broken.\nAfter code.\nMarked.\nA wrapped task\n");
        assert_eq!(prose(note), e.plain);
        assert_eq!(e.tasks[0].text, "A wrapped task");
    }
}
