// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

use quire_markdown::{Heading, outline, prose};
use quire_vault::NotePath;

use crate::words::is_unspaced;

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
            let w = words_in(para);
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

fn words_in(text: &str) -> usize {
    text.split_whitespace().map(|w| if w.is_ascii() { 1 } else { w.chars().filter(|&c| is_unspaced(c)).count().max(1) }).sum()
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
    if words_in(&plain) < MIN_WORDS {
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

    #[test]
    fn a_section_written_without_spaces_is_a_passage_and_splits_when_long() {
        let path = NotePath::new("备份.md");
        let short = chunk_note(&path, "# 备份\n\n每个星期天晚上备份全部照片。\n");
        assert_eq!(short.len(), 1);
        let long = format!("# 备份\n\n{}", "每个星期天晚上备份全部照片。\n\n".repeat(60));
        assert!(chunk_note(&path, &long).len() >= 2);
    }

    #[test]
    fn accented_and_spaced_text_counts_words_by_its_spaces() {
        assert_eq!(words_in("Żółw je sałatę co-dzień"), 4);
        assert_eq!(words_in("東京 hotel"), 3);
    }
}
