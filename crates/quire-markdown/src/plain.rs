// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use pulldown_cmark::{Event, Parser, TagEnd};

use crate::scan::{Inline, scan_inlines};

pub fn readable(src: &str) -> String {
    let mut words = String::with_capacity(src.len());
    for event in Parser::new_ext(&without_quire_syntax(src), crate::options()) {
        match event {
            Event::Text(text) | Event::Code(text) | Event::InlineMath(text) | Event::DisplayMath(text) => words.push_str(&text),
            Event::SoftBreak | Event::HardBreak | Event::End(TagEnd::Paragraph | TagEnd::Item | TagEnd::Heading(_) | TagEnd::TableCell) => {
                words.push(' ');
            }
            _ => {}
        }
    }
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn without_quire_syntax(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut copied = 0;
    for inline in scan_inlines(src) {
        let range = inline.range();
        let shown = match &inline {
            Inline::WikiLink { link, .. } => link.display(),
            Inline::Highlight { .. } => src[range.clone()].trim_matches('='),
            Inline::Tag { .. } => continue,
        };
        if range.start < copied {
            continue;
        }
        out.push_str(&src[copied..range.start]);
        out.push_str(shown);
        copied = range.end;
    }
    out.push_str(&src[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::readable;

    #[test]
    fn markup_is_left_out_and_words_are_kept() {
        for (markdown, words) in [
            ("- [ ] Rename with `F2` and every [[Rope Notes|link to it]] follows", "Rename with F2 and every link to it follows"),
            ("The **Insights** panel shows *mentions* of [[Welcome]].", "The Insights panel shows mentions of Welcome."),
            ("Related: [[Rope Notes#Why]] #reading/cs", "Related: Rope Notes #reading/cs"),
            ("==Marked== and [a page](https://example.com)", "Marked and a page"),
            ("first line\nsecond line", "first line second line"),
            ("Write `[[double brackets]]` to link", "Write [[double brackets]] to link"),
        ] {
            assert_eq!(readable(markdown), words);
        }
    }
}
