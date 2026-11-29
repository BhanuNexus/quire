// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! The last step of capture: every link, image, autolink and link
//! reference definition of the Markdown, as a Markdown parser reads it
//! (pulldown-cmark, which renders notes), keeps its target only if
//! [`safe_target`](super::safe_target) allows the parser's decoded
//! destination. So entities (`&#106;avascript:`, `&colon;`), backslash
//! escapes (`javascript\:`), link text over several lines or of any length
//! and reference definitions are judged as the renderer will follow them.

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

/// Passes before the Markdown is given up on as links: dropping a link's
/// brackets can make a new link of the text around it, so each pass parses
/// the result again.
const PASSES: usize = 4;

/// How the Markdown is read: as each of Quire's renderers reads it, and as
/// plain `CommonMark` and with every extension. A link any reading finds is
/// checked: the same text can be a link to one and not to another (a
/// table cell, a definition list, front matter).
pub(super) fn readings() -> [Options; 6] {
    [
        Options::empty(),
        // `quire_markdown` (the web app, HTML export).
        Options::ENABLE_TABLES
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
            | Options::ENABLE_MATH
            | Options::ENABLE_GFM,
        // The desktop preview (`egui_commonmark`'s parser options, with math).
        Options::ENABLE_TABLES
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_DEFINITION_LIST
            | Options::ENABLE_MATH,
        // The Lite edition's preview: the same without math.
        Options::ENABLE_TABLES
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_DEFINITION_LIST,
        // PDF export (`quire-typeset`).
        Options::ENABLE_TABLES
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
            | Options::ENABLE_MATH
            | Options::ENABLE_WIKILINKS,
        Options::all(),
    ]
}

/// An edit of the Markdown: replace `from..to` by the text.
type Edit = (usize, usize, &'static str);

/// A link or image being read: its span, whether it goes, and the span of
/// its text so far.
type OpenLink = (std::ops::Range<usize>, bool, Option<(usize, usize)>);

/// `md` without a link, image or reference definition whose target isn't
/// safe: a link or image keeps its text (an image its alt text), an
/// autolink becomes text, a definition goes.
pub(super) fn drop_unsafe_links(md: &str) -> String {
    let mut md = md.to_string();
    for _ in 0..PASSES {
        let mut edits = Vec::new();
        for opts in readings() {
            unsafe_spans(&md, opts, &mut edits);
        }
        if edits.is_empty() {
            return md;
        }
        md = apply(&md, edits);
    }
    if readings().into_iter().all(|opts| {
        let mut edits = Vec::new();
        unsafe_spans(&md, opts, &mut edits);
        edits.is_empty()
    }) {
        return md;
    }
    // Links nested to defeat the passes: no bracket or `<` is markup any more.
    escape_link_marks(&md)
}

/// The edits that drop each unsafe link, image, autolink and definition of
/// `md` read with `opts`.
fn unsafe_spans(md: &str, opts: Options, edits: &mut Vec<Edit>) {
    let parser = Parser::new_ext(md, opts);
    for (_, def) in parser.reference_definitions().iter() {
        if !super::safe_target(&def.dest, true) {
            edits.push((def.span.start, def.span.end, ""));
        }
    }
    let mut open: Vec<OpenLink> = Vec::new();
    for (event, range) in parser.into_offset_iter() {
        match event {
            Event::Start(Tag::Link { link_type, dest_url, .. }) => {
                // A wikilink names a note, which Quire opens itself.
                let unsafe_target = !matches!(link_type, LinkType::WikiLink { .. }) && !super::safe_target(&dest_url, false);
                if unsafe_target && matches!(link_type, LinkType::Autolink | LinkType::Email) {
                    // `<javascript:…>` as text.
                    edits.push((range.start, range.start, "\\"));
                    open.push((range, false, None));
                } else {
                    open.push((range, unsafe_target, None));
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                let unsafe_target = !super::safe_target(&dest_url, true);
                open.push((range, unsafe_target, None));
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                let Some((span, drop, text)) = open.pop() else { continue };
                if drop {
                    match text {
                        Some((a, b)) => {
                            edits.push((span.start, a, ""));
                            edits.push((b, span.end, ""));
                        }
                        None => edits.push((span.start, span.end, "")),
                    }
                }
                widen(&mut open, span.start, span.end);
            }
            _ => widen(&mut open, range.start, range.end),
        }
    }
}

/// Count `from..to` into the text of the innermost open link.
fn widen(open: &mut [OpenLink], from: usize, to: usize) {
    if let Some((_, _, text)) = open.last_mut() {
        *text = Some(text.map_or((from, to), |(a, b)| (a.min(from), b.max(to))));
    }
}

/// `md` with `edits` made; an edit overlapping an earlier one waits for the next pass.
fn apply(md: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_unstable();
    edits.dedup();
    let mut out = String::with_capacity(md.len() + edits.len());
    let mut last = 0;
    for (from, to, with) in edits {
        if from < last || !md.is_char_boundary(from) || !md.is_char_boundary(to) {
            continue;
        }
        out.push_str(&md[last..from]);
        out.push_str(with);
        last = to;
    }
    out.push_str(&md[last..]);
    out
}

/// `md` with every `[`, `]` and `<` not already escaped escaped.
fn escape_link_marks(md: &str) -> String {
    let mut out = String::with_capacity(md.len() + md.len() / 8);
    let mut backslashes = 0usize;
    for c in md.chars() {
        if matches!(c, '[' | ']' | '<') && backslashes.is_multiple_of(2) {
            out.push('\\');
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every link destination either reading of `md` finds.
    fn destinations(md: &str) -> Vec<String> {
        let mut out = Vec::new();
        for opts in readings() {
            let parser = Parser::new_ext(md, opts);
            out.extend(parser.reference_definitions().iter().map(|(_, d)| d.dest.to_string()));
            for event in parser {
                if let Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) = event {
                    out.push(dest_url.to_string());
                }
            }
        }
        out
    }

    fn assert_no_script(md: &str) {
        for d in destinations(md) {
            assert!(super::super::safe_target(&d, true), "{d:?} left in {md:?}");
        }
    }

    /// The forms a text scan misses: entities, backslash escapes, text over
    /// lines or of any length, reference definitions and autolinks.
    #[test]
    fn targets_are_judged_as_the_parser_decodes_them() {
        let long = "x".repeat(5_000);
        for (md, want) in [
            ("a [t](&#106;avascript:alert(1)) b", "a t b"),
            ("a [t](&#x6A;avascript:alert(1)) b", "a t b"),
            ("a [t](javascript&colon;alert(1)) b", "a t b"),
            ("a [t](javascript\\:alert(1)) b", "a t b"),
            ("a [two\nlines](javascript:alert(1)) b", "a two\nlines b"),
            ("a [t](<javascript:alert(1)>) b", "a t b"),
            ("![alt](&#106;avascript:alert(1))", "alt"),
            ("a [t][r] b\n\n[r]: javascript:alert(1)\n", "a t b\n\n\n"),
            ("a [r] b\n\n[r]: &#106;avascript:x\n", "a r b\n\n\n"),
            ("a <javascript:alert(1)> b", "a \\<javascript:alert(1)> b"),
            ("[](javascript:x)", ""),
            ("[ok](https://e.com/) [m](mailto:a@b.example) ![p](data:image/png;base64,iVBOR)", ""),
        ] {
            let got = drop_unsafe_links(md);
            if want.is_empty() && md.starts_with("[ok]") {
                assert_eq!(got, md, "safe links stay");
            } else {
                assert_eq!(got, want, "{md:?}");
            }
            assert_no_script(&got);
        }
        let md = format!("a [{long}](javascript:alert(1)) b");
        assert_eq!(drop_unsafe_links(&md), format!("a {long} b"));
        // Dropping brackets makes a new link: the next pass drops it too.
        let nested = "[[a](javascript:1)](javascript:2)";
        assert_no_script(&drop_unsafe_links(nested));
        let deep = format!("{}x{}", "[".repeat(50), "](javascript:1)".repeat(50));
        let got = drop_unsafe_links(&deep);
        assert_no_script(&got);
        assert!(got.contains('x'));
        // A data link (not an image) and a data image used as a link go; a data image stays.
        assert_eq!(drop_unsafe_links("[p](data:image/png;base64,iVBOR)"), "p");
        assert_eq!(drop_unsafe_links("![p](data:image/png;base64,iVBOR)"), "![p](data:image/png;base64,iVBOR)");
        // A link only some renderers see: in a definition list's body, and in
        // a table that front matter hides from others.
        for md in [
            "Release notes\n: see below\n\n    [Download](file:///C:/Windows/System32/calc.exe)\n",
            "---\n| h | h |\n|---|---|\n| `a | [x](smb://evil/share) ` |\n---\n",
            "| h | h |\n|---|---|\n| `a | $`[x](smb://evil/share)`$ |\n",
        ] {
            let got = drop_unsafe_links(md);
            assert_no_script(&got);
            assert!(!got.contains("](file:") && !got.contains("](smb:"), "{got}");
        }
        // Markup in the text stays, an image inside a dropped link too.
        assert_eq!(drop_unsafe_links("[**b** ![i](https://e.com/i.png)](javascript:x)"), "**b** ![i](https://e.com/i.png)");
    }

    /// The readings are each renderer's options, flag for flag: a reading
    /// that loses a flag can miss a link that renderer shows.
    #[test]
    fn the_readings_are_the_renderers_options() {
        let quire = Options::ENABLE_TABLES
            .union(Options::ENABLE_FOOTNOTES)
            .union(Options::ENABLE_STRIKETHROUGH)
            .union(Options::ENABLE_TASKLISTS)
            .union(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS)
            .union(Options::ENABLE_MATH);
        let lite = Options::ENABLE_TABLES
            .union(Options::ENABLE_TASKLISTS)
            .union(Options::ENABLE_STRIKETHROUGH)
            .union(Options::ENABLE_FOOTNOTES)
            .union(Options::ENABLE_DEFINITION_LIST);
        assert_eq!(
            readings(),
            [
                Options::empty(),
                quire.union(Options::ENABLE_GFM),
                lite.union(Options::ENABLE_MATH),
                lite,
                quire.union(Options::ENABLE_WIKILINKS),
                Options::all(),
            ]
        );
    }

    /// Edits are made in order; one overlapping an earlier one, or not on a
    /// character boundary, waits.
    #[test]
    fn edits_apply_in_order_and_skip_overlaps() {
        assert_eq!(apply("abcdef", vec![(2, 5, "X"), (1, 4, "")]), "aef");
        assert_eq!(apply("abcdef", vec![(1, 2, "B"), (4, 4, "!")]), "aBcd!ef");
        assert_eq!(apply("é", vec![(1, 2, "")]), "é", "inside a character");
        assert_eq!(apply("éa", vec![(0, 1, "")]), "éa", "ending inside a character");
    }

    #[test]
    fn escaping_leaves_no_link() {
        let md = "[a](javascript:1) \\[b] \\\\[c](javascript:2) <javascript:3>";
        let got = escape_link_marks(md);
        assert_eq!(got, "\\[a\\](javascript:1) \\[b\\] \\\\\\[c\\](javascript:2) \\<javascript:3>");
        assert!(destinations(&got).is_empty(), "{got}");
    }
}
