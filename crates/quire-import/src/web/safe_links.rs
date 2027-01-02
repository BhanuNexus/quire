// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

const PASSES_BEFORE_ESCAPING_ALL_LINKS: usize = 4;

pub(super) fn readings() -> [Options; 6] {
    let commonmark = Options::empty();
    let quire_markdown = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_MATH
        | Options::ENABLE_GFM;
    let lite_desktop_preview = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_DEFINITION_LIST;
    let desktop_preview = lite_desktop_preview | Options::ENABLE_MATH;
    let pdf_export = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_MATH
        | Options::ENABLE_WIKILINKS;
    [commonmark, quire_markdown, desktop_preview, lite_desktop_preview, pdf_export, Options::all()]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Edit {
    from: usize,
    to: usize,
    with: &'static str,
}

impl Edit {
    const fn replace(from: usize, to: usize, with: &'static str) -> Self {
        Self { from, to, with }
    }

    const fn delete(from: usize, to: usize) -> Self {
        Self::replace(from, to, "")
    }

    const fn insert(at: usize, with: &'static str) -> Self {
        Self::replace(at, at, with)
    }
}

struct OpenLink {
    span: std::ops::Range<usize>,
    drop: bool,
    text: Option<(usize, usize)>,
}

pub(super) fn drop_unsafe_links(md: &str) -> String {
    let mut md = md.to_string();
    for _ in 0..PASSES_BEFORE_ESCAPING_ALL_LINKS {
        let mut edits = Vec::new();
        for opts in readings() {
            unsafe_spans(&md, opts, &mut edits);
        }
        if edits.is_empty() {
            return md;
        }
        md = apply_without_overlaps(&md, edits);
    }
    if readings().into_iter().all(|opts| {
        let mut edits = Vec::new();
        unsafe_spans(&md, opts, &mut edits);
        edits.is_empty()
    }) {
        return md;
    }
    escape_link_marks(&md)
}

fn unsafe_spans(md: &str, opts: Options, edits: &mut Vec<Edit>) {
    let parser = Parser::new_ext(md, opts);
    for (_, def) in parser.reference_definitions().iter() {
        if !super::safe_target(&def.dest, true) {
            edits.push(Edit::delete(def.span.start, def.span.end));
        }
    }
    let mut open: Vec<OpenLink> = Vec::new();
    for (event, range) in parser.into_offset_iter() {
        match event {
            Event::Start(Tag::Link { link_type, dest_url, .. }) => {
                let opened_by_quire_as_a_note = matches!(link_type, LinkType::WikiLink { .. });
                let unsafe_target = !opened_by_quire_as_a_note && !super::safe_target(&dest_url, false);
                if unsafe_target && matches!(link_type, LinkType::Autolink | LinkType::Email) {
                    edits.push(Edit::insert(range.start, "\\"));
                    open.push(OpenLink { span: range, drop: false, text: None });
                } else {
                    open.push(OpenLink { span: range, drop: unsafe_target, text: None });
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                let unsafe_target = !super::safe_target(&dest_url, true);
                open.push(OpenLink { span: range, drop: unsafe_target, text: None });
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                let Some(OpenLink { span, drop, text }) = open.pop() else { continue };
                if drop {
                    match text {
                        Some((a, b)) => {
                            edits.push(Edit::delete(span.start, a));
                            edits.push(Edit::delete(b, span.end));
                        }
                        None => edits.push(Edit::delete(span.start, span.end)),
                    }
                }
                widen_innermost_text(&mut open, span.start, span.end);
            }
            _ => widen_innermost_text(&mut open, range.start, range.end),
        }
    }
}

fn widen_innermost_text(open: &mut [OpenLink], from: usize, to: usize) {
    if let Some(link) = open.last_mut() {
        link.text = Some(link.text.map_or((from, to), |(a, b)| (a.min(from), b.max(to))));
    }
}

fn apply_without_overlaps(md: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_unstable();
    edits.dedup();
    let mut out = String::with_capacity(md.len() + edits.len());
    let mut last = 0;
    for Edit { from, to, with } in edits {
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
        let dropping_makes_a_new_link = "[[a](javascript:1)](javascript:2)";
        assert_no_script(&drop_unsafe_links(dropping_makes_a_new_link));
        let more_links_than_passes = format!("{}x{}", "[".repeat(50), "](javascript:1)".repeat(50));
        let got = drop_unsafe_links(&more_links_than_passes);
        assert_no_script(&got);
        assert!(got.contains('x'));
        assert_eq!(drop_unsafe_links("[p](data:image/png;base64,iVBOR)"), "p", "a data image used as a link goes");
        assert_eq!(drop_unsafe_links("![p](data:image/png;base64,iVBOR)"), "![p](data:image/png;base64,iVBOR)");
        let links_only_some_renderers_see = [
            "Release notes\n: see below\n\n    [Download](file:///C:/Windows/System32/calc.exe)\n",
            "---\n| h | h |\n|---|---|\n| `a | [x](smb://evil/share) ` |\n---\n",
            "| h | h |\n|---|---|\n| `a | $`[x](smb://evil/share)`$ |\n",
        ];
        for md in links_only_some_renderers_see {
            let got = drop_unsafe_links(md);
            assert_no_script(&got);
            assert!(!got.contains("](file:") && !got.contains("](smb:"), "{got}");
        }
        assert_eq!(drop_unsafe_links("[**b** ![i](https://e.com/i.png)](javascript:x)"), "**b** ![i](https://e.com/i.png)");
    }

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

    #[test]
    fn edits_apply_in_order_and_skip_overlaps() {
        assert_eq!(apply_without_overlaps("abcdef", vec![Edit::replace(2, 5, "X"), Edit::delete(1, 4)]), "aef");
        assert_eq!(apply_without_overlaps("abcdef", vec![Edit::replace(1, 2, "B"), Edit::insert(4, "!")]), "aBcd!ef");
        assert_eq!(apply_without_overlaps("é", vec![Edit::delete(1, 2)]), "é", "inside a character");
        assert_eq!(apply_without_overlaps("éa", vec![Edit::delete(0, 1)]), "éa", "ending inside a character");
    }

    #[test]
    fn escaping_leaves_no_link() {
        let md = "[a](javascript:1) \\[b] \\\\[c](javascript:2) <javascript:3>";
        let got = escape_link_marks(md);
        assert_eq!(got, "\\[a\\](javascript:1) \\[b\\] \\\\\\[c\\](javascript:2) \\<javascript:3>");
        assert!(destinations(&got).is_empty(), "{got}");
    }
}
