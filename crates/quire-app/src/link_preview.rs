// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use quire_markdown::plain::readable;
use quire_vault::NotePath;

use crate::workspace::Workspace;

const LONGEST_PREVIEW_IN_BLOCKS: usize = 10;
const LONGEST_PREVIEW_IN_CHARS: usize = 700;
const TALLEST_BLOCK_IN_LINES: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LinkTarget {
    pub note: String,
    pub heading: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkPreview {
    Note { path: NotePath, title: String, blocks: Vec<PreviewBlock>, shortened: bool },
    NotCreated { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewBlock {
    Heading(String),
    Paragraph(String),
    Item(String),
    Code(String),
}

impl PreviewBlock {
    fn cut_at(mut self, end: usize) -> Self {
        let (Self::Heading(text) | Self::Paragraph(text) | Self::Item(text) | Self::Code(text)) = &mut self;
        text.truncate(end);
        self
    }

    const fn text(&self) -> &String {
        match self {
            Self::Heading(text) | Self::Paragraph(text) | Self::Item(text) | Self::Code(text) => text,
        }
    }
}

pub fn link_under(line: &str, byte: usize) -> Option<LinkTarget> {
    let links = quire_markdown::extract(line).links;
    let link = links.into_iter().find(|link| link.is_internal() && link.range.contains(&byte))?;
    Some(LinkTarget { note: link.target, heading: link.heading })
}

impl Workspace {
    pub fn preview_link(&self, target: &LinkTarget) -> Option<LinkPreview> {
        let from = self.active_doc().and_then(|doc| doc.path.clone());
        self.try_with_notes(|notes| {
            let Some(path) = notes.resolve(&target.note, from.as_ref()) else {
                return Some(LinkPreview::NotCreated { name: target.note.clone() });
            };
            let title = notes.get(&path)?.title.clone();
            let section = section_named(notes.source(&path)?, target.heading.as_deref());
            let (blocks, shortened) = opening_blocks(section, &title);
            Some(LinkPreview::Note { path, title, blocks, shortened })
        })
        .flatten()
    }
}

fn section_named<'a>(source: &'a str, heading: Option<&str>) -> &'a str {
    let body_start = quire_markdown::frontmatter::parse(source).map_or(0, |front| front.range.end);
    let Some(wanted) = heading else { return &source[body_start..] };
    let headings = quire_markdown::outline(source);
    let Some(at) = headings.iter().position(|h| h.text.eq_ignore_ascii_case(wanted) || h.anchor == wanted) else {
        return &source[body_start..];
    };
    let end = headings[at + 1..].iter().find(|next| next.level <= headings[at].level).map_or(source.len(), |next| next.offset);
    &source[headings[at].offset..end]
}

fn opening_blocks(section: &str, title: &str) -> (Vec<PreviewBlock>, bool) {
    let mut blocks = Vec::new();
    let mut chars_left = LONGEST_PREVIEW_IN_CHARS;
    for block in blocks_of(section) {
        if blocks.is_empty() && matches!(&block, PreviewBlock::Heading(text) if text == title) {
            continue;
        }
        if blocks.len() == LONGEST_PREVIEW_IN_BLOCKS || chars_left == 0 {
            return (blocks, true);
        }
        if let Some(end) = end_of_what_fits(block.text(), chars_left) {
            blocks.push(block.cut_at(end));
            return (blocks, true);
        }
        chars_left -= block.text().chars().count();
        blocks.push(block);
    }
    (blocks, false)
}

fn end_of_what_fits(text: &str, chars_left: usize) -> Option<usize> {
    let by_length = text.char_indices().nth(chars_left).map(|(at, _)| at);
    let by_height = text.match_indices('\n').nth(TALLEST_BLOCK_IN_LINES - 1).map(|(at, _)| at);
    by_length.into_iter().chain(by_height).min()
}

fn blocks_of(section: &str) -> impl Iterator<Item = PreviewBlock> + '_ {
    let mut lines = section.lines().peekable();
    std::iter::from_fn(move || {
        while lines.next_if(|line| line.trim().is_empty()).is_some() {}
        let first = lines.next()?;
        if let Some(fence) = fence_of(first) {
            let code: Vec<&str> = lines.by_ref().take_while(|line| !line.trim_start().starts_with(fence)).collect();
            return Some(PreviewBlock::Code(code.join("\n")));
        }
        if is_heading(first) {
            return Some(PreviewBlock::Heading(readable(first)));
        }
        let mut passage = first.to_string();
        while let Some(line) = lines.next_if(|line| continues_a_passage(line)) {
            passage.push('\n');
            passage.push_str(line);
        }
        let words = readable(&passage);
        Some(if is_item(first) { PreviewBlock::Item(words) } else { PreviewBlock::Paragraph(words) })
    })
    .filter(|block| !block.text().is_empty())
}

fn fence_of(line: &str) -> Option<&'static str> {
    ["```", "~~~"].into_iter().find(|fence| line.trim_start().starts_with(fence))
}

fn is_heading(line: &str) -> bool {
    line.trim_start_matches('#').len() < line.len() && line.trim_start_matches('#').starts_with(' ')
}

fn is_item(line: &str) -> bool {
    let line = line.trim_start();
    let after_number = line.trim_start_matches(|c: char| c.is_ascii_digit());
    ["- ", "* ", "+ "].iter().any(|bullet| line.starts_with(bullet))
        || (after_number.len() < line.len() && (after_number.starts_with(". ") || after_number.starts_with(") ")))
}

fn continues_a_passage(line: &str) -> bool {
    !line.trim().is_empty() && !is_heading(line) && !is_item(line) && fence_of(line).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::switch_state::tests::ws;

    fn target(note: &str, heading: Option<&str>) -> LinkTarget {
        LinkTarget { note: note.into(), heading: heading.map(Into::into) }
    }

    #[test]
    fn the_link_under_the_pointer_is_found_in_both_syntaxes() {
        let line = "See [[Plan#Next|the plan]] or [notes](Notes.md), not [a site](https://example.com).";
        assert_eq!(link_under(line, line.find("the plan").unwrap()), Some(target("Plan", Some("Next"))));
        assert_eq!(link_under(line, line.find("notes").unwrap()), Some(target("Notes", None)));
        assert_eq!(link_under(line, line.find("a site").unwrap()), None);
        assert_eq!(link_under(line, 0), None);
    }

    #[test]
    fn a_preview_shows_how_the_note_or_the_section_starts() {
        let w = ws(&[(
            "Plan.md",
            "---\ntags: [x]\n---\n# Plan\n\nWe **ship** [[Notes|soon]].\n\n## Next\n- one\n- [ ] two\n\n```rust\nlet a = 1;\n```\n\n## Later\nrest\n",
        )]);
        w.index().flush();
        let Some(LinkPreview::Note { title, blocks, shortened, .. }) = w.preview_link(&target("Plan", None)) else {
            panic!("the note is previewed");
        };
        assert_eq!((title.as_str(), shortened), ("Plan", false));
        assert_eq!(blocks[0], PreviewBlock::Paragraph("We ship soon.".into()));
        let Some(LinkPreview::Note { blocks, .. }) = w.preview_link(&target("Plan", Some("next"))) else {
            panic!("the section is previewed");
        };
        assert_eq!(
            blocks,
            [
                PreviewBlock::Heading("Next".into()),
                PreviewBlock::Item("one".into()),
                PreviewBlock::Item("two".into()),
                PreviewBlock::Code("let a = 1;".into()),
            ]
        );
        assert_eq!(w.preview_link(&target("Missing", None)), Some(LinkPreview::NotCreated { name: "Missing".into() }));
    }

    #[test]
    fn a_long_note_is_shortened() {
        let w = ws(&[("Long.md", &"A paragraph of text.\n\n".repeat(50))]);
        w.index().flush();
        let Some(LinkPreview::Note { blocks, shortened, .. }) = w.preview_link(&target("Long", None)) else {
            panic!("the note is previewed");
        };
        assert!(shortened && blocks.len() == LONGEST_PREVIEW_IN_BLOCKS);
    }

    #[test]
    fn one_long_or_tall_block_is_cut() {
        for (code, shown) in
            [("é".repeat(5000), "é".repeat(LONGEST_PREVIEW_IN_CHARS)), (["x"; 300].join("\n"), ["x"; TALLEST_BLOCK_IN_LINES].join("\n"))]
        {
            assert_eq!(opening_blocks(&format!("```\n{code}\n```\n"), "Log"), (vec![PreviewBlock::Code(shown)], true));
        }
    }
}
