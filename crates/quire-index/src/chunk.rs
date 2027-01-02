// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

use quire_markdown::{Heading, outline, prose};
use quire_vault::NotePath;

pub const MAX_WORDS: usize = 350;
const MIN_WORDS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub path: NotePath,
    pub heading: Option<String>,
    pub range: Range<usize>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub heading: Option<String>,
    pub range: Range<usize>,
}

pub fn parts(src: &str) -> Vec<Part> {
    parts_under(src, &outline(src))
}

pub(crate) fn parts_under(src: &str, heads: &[Heading]) -> Vec<Part> {
    let mut bounds: Vec<(usize, Option<String>)> = vec![(0, None)];
    for h in heads {
        if h.offset == 0 {
            bounds[0].1 = Some(h.text.clone());
        } else {
            bounds.push((h.offset, Some(h.text.clone())));
        }
    }
    let mut out = Vec::new();
    for (i, (start, heading)) in bounds.iter().enumerate() {
        let end = bounds.get(i + 1).map_or(src.len(), |b| b.0);
        let section = &src[*start..end];
        let mut piece_start = 0;
        let mut words = 0;
        let mut pos = 0;
        for para in section.split_inclusive("\n\n") {
            let w = para.split_whitespace().count();
            if words > 0 && words + w > MAX_WORDS {
                out.push(Part { heading: heading.clone(), range: start + piece_start..start + pos });
                piece_start = pos;
                words = 0;
            }
            words += w;
            pos += para.len();
        }
        out.push(Part { heading: heading.clone(), range: start + piece_start..end });
    }
    out
}

pub fn chunk_note(path: &NotePath, src: &str) -> Vec<Chunk> {
    chunk_under(path, src, &outline(src))
}

pub(crate) fn chunk_under(path: &NotePath, src: &str, heads: &[Heading]) -> Vec<Chunk> {
    let title = path.stem();
    let mut out = Vec::new();
    for p in parts_under(src, heads) {
        push(&mut out, path, title, p.heading.as_ref(), src, p.range);
    }
    out
}

fn push(out: &mut Vec<Chunk>, path: &NotePath, title: &str, heading: Option<&String>, src: &str, range: Range<usize>) {
    let plain = prose(&src[range.clone()]);
    if plain.split_whitespace().count() < MIN_WORDS {
        return;
    }
    out.push(Chunk {
        path: path.clone(),
        heading: heading.cloned(),
        range,
        text: prose_under_its_title(title, heading.map(String::as_str), &plain),
    });
}

fn prose_under_its_title(title: &str, heading: Option<&str>, plain: &str) -> String {
    let ctx = match heading {
        Some(h) if h != title => format!("{title} — {h}\n"),
        _ => format!("{title}\n"),
    };
    format!("{ctx}{}", plain.trim())
}

pub fn passage_text(path: &NotePath, heading: Option<&str>, src: &str, range: Range<usize>) -> Option<String> {
    let part = src.get(range)?;
    Some(prose_under_its_title(path.stem(), heading, &prose(part)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    #[test]
    fn splits_by_heading_and_length() {
        let long: String = (0..60).fold(String::new(), |mut s, i| {
            let _ = write!(s, "Paragraph {i} has exactly eight words here.\n\n");
            s
        });
        let src = format!("# Note\nIntro text about ropes.\n## Details\n{long}## Tiny\nok\n");
        let chunks = chunk_note(&NotePath::new("Note.md"), &src);
        assert_eq!(chunks[0].heading.as_deref(), Some("Note"));
        assert!(chunks[0].text.contains("Intro text"));
        let details: Vec<_> = chunks.iter().filter(|c| c.heading.as_deref() == Some("Details")).collect();
        assert!(details.len() >= 2, "long section should be split");
        assert!(details.iter().all(|c| c.text.split_whitespace().count() <= MAX_WORDS + 10));
        assert!(chunks.iter().all(|c| c.heading.as_deref() != Some("Tiny")), "too-short passages are dropped");
        for c in &chunks {
            assert!(src.is_char_boundary(c.range.start) && src.is_char_boundary(c.range.end));
        }
    }
}
