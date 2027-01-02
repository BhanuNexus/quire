// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiteItem {
    pub key: String,
    pub prefix: String,
    pub locator: String,
    pub suppress_author: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Citation {
    pub range: Range<usize>,
    pub items: Vec<CiteItem>,
    pub in_text: bool,
}

fn key_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | ':' | '.' | '#' | '$' | '%' | '&' | '-' | '+' | '?' | '<' | '>' | '~' | '/')
}

fn key_at(s: &str) -> Option<(String, usize)> {
    if let Some(rest) = s.strip_prefix('{') {
        let end = rest.find('}')?;
        let key = rest[..end].trim();
        return (!key.is_empty() && !key.contains('\n')).then(|| (key.to_string(), end + 2));
    }
    let first = s.chars().next()?;
    if !(first.is_alphanumeric() || first == '_') {
        return None;
    }
    let mut end = s.find(|c: char| !key_char(c)).unwrap_or(s.len());
    while end > 0 {
        let last = s[..end].chars().next_back()?;
        if last.is_alphanumeric() || last == '_' {
            break;
        }
        end -= last.len_utf8();
    }
    (end > 0).then(|| (s[..end].to_string(), end))
}

fn bracket_items(inner: &str) -> Option<Vec<CiteItem>> {
    let mut items = Vec::new();
    for part in inner.split(';') {
        let at = part.find('@')?;
        let mut prefix = part[..at].trim().to_string();
        let mut suppress = false;
        if prefix.ends_with('-') {
            suppress = true;
            prefix.pop();
            prefix = prefix.trim().to_string();
        }
        let is_an_address = part[..at].chars().next_back().is_some_and(char::is_alphanumeric);
        if is_an_address {
            return None;
        }
        let (key, len) = key_at(&part[at + 1..])?;
        let rest = part[at + 1 + len..].trim();
        let locator = rest.strip_prefix(',').unwrap_or(rest).trim().to_string();
        items.push(CiteItem { key, prefix, locator, suppress_author: suppress });
    }
    (!items.is_empty()).then_some(items)
}

pub fn scan(src: &str) -> Vec<Citation> {
    if !src.contains('@') {
        return Vec::new();
    }
    let verbatim = crate::scan::verbatim_ranges(src);
    let skip = |at: usize| crate::scan::covering(&verbatim, at).is_some();
    let mut cursor = crate::scan::Cursor::new(src);
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let b = bytes[i];
        if b == b'[' && !skip(i) {
            if src[i..].starts_with("[[") {
                i = cursor.close_at(i + 2).map_or(i + 2, |c| c + 2);
                continue;
            }
            if let Some(close) = src[i + 1..].find([']', '\n', '[']).filter(|c| src.as_bytes()[i + 1 + c] == b']')
                && let Some(items) = bracket_items(&src[i + 1..i + 1 + close])
            {
                let end = i + close + 2;
                if !src[end..].starts_with('(') {
                    out.push(Citation { range: i..end, items, in_text: false });
                    i = end;
                    continue;
                }
            }
        } else if b == b'@' && !skip(i) {
            let before = src[..i].chars().next_back();
            if before.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '"' | '“' | '*' | '_'))
                && let Some((key, len)) = key_at(&src[i + 1..])
            {
                let mut end = i + 1 + len;
                let mut locator = String::new();
                let rest = &src[end..];
                if let Some(l) = rest.strip_prefix(" [")
                    && let Some(c) = l.find(']')
                    && !l[..c].contains(['@', '\n', '['])
                {
                    locator = l[..c].trim().to_string();
                    end += 2 + c + 1;
                }
                out.push(Citation {
                    range: i..end,
                    items: vec![CiteItem { key, prefix: String::new(), locator, suppress_author: false }],
                    in_text: true,
                });
                i = end;
                continue;
            }
        }
        i += src[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

pub fn at(src: &str, at: usize) -> Option<Citation> {
    scan(src).into_iter().find(|c| c.range.start <= at && at <= c.range.end)
}

pub fn keys(src: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in scan(src) {
        for i in c.items {
            if !out.contains(&i.key) {
                out.push(i.key);
            }
        }
    }
    out
}

pub trait Formatter {
    fn has(&self, key: &str) -> bool;
    fn authors(&self, key: &str) -> String;
    fn year(&self, key: &str) -> String;
    fn reference(&self, key: &str) -> String;
    fn sort_key(&self, key: &str) -> String;
}

fn item_text(f: &dyn Formatter, i: &CiteItem) -> String {
    let mut s = String::new();
    if !i.prefix.is_empty() {
        s.push_str(&i.prefix);
        s.push(' ');
    }
    if !i.suppress_author {
        s.push_str(&f.authors(&i.key));
        s.push(' ');
    }
    s.push_str(&f.year(&i.key));
    if !i.locator.is_empty() {
        s.push_str(", ");
        s.push_str(&i.locator);
    }
    s
}

pub fn format_citation(f: &dyn Formatter, c: &Citation) -> String {
    if c.in_text {
        let i = &c.items[0];
        let inner = if i.locator.is_empty() { f.year(&i.key) } else { format!("{}, {}", f.year(&i.key), i.locator) };
        return format!("{} ({inner})", f.authors(&i.key));
    }
    format!("({})", c.items.iter().map(|i| item_text(f, i)).collect::<Vec<_>>().join("; "))
}

pub fn render(src: &str, f: &dyn Formatter) -> String {
    let cites = scan(src);
    let known: Vec<&Citation> = cites.iter().filter(|c| c.items.iter().all(|i| f.has(&i.key))).collect();
    if known.is_empty() {
        return src.to_string();
    }
    let mut out = String::with_capacity(src.len() + 512);
    let mut pos = 0;
    let mut used: Vec<String> = Vec::new();
    for c in &known {
        out.push_str(&src[pos..c.range.start]);
        out.push_str(&escape_md(&format_citation(f, c)));
        pos = c.range.end;
        for i in &c.items {
            if !used.contains(&i.key) {
                used.push(i.key.clone());
            }
        }
    }
    out.push_str(&src[pos..]);
    used.sort_by_key(|k| f.sort_key(k));
    let list = used.iter().fold(String::new(), |mut s, k| {
        s.push_str(&f.reference(k));
        s.push_str("\n\n");
        s
    });
    let has_heading = out.lines().rev().find(|l| !l.trim().is_empty()).is_some_and(|l| {
        l.starts_with('#') && matches!(l.trim_start_matches('#').trim().to_lowercase().as_str(), "references" | "bibliography")
    });
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
    if has_heading {
        out.push_str("\n\n");
    } else {
        out.push_str("\n\n## References\n\n");
    }
    out.push_str(list.trim_end());
    out.push('\n');
    out
}

fn escape_md(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '*' | '_' | '[' | ']' | '`' | '<' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    mod old {
        use super::super::*;

        pub(super) fn scan(src: &str) -> Vec<Citation> {
            if !src.contains('@') {
                return Vec::new();
            }
            let verbatim = crate::scan::verbatim_ranges(src);
            let skip = |at: usize| verbatim.iter().any(|r| r.contains(&at));
            let bytes = src.as_bytes();
            let mut out = Vec::new();
            let mut i = 0;
            while i < src.len() {
                let b = bytes[i];
                if b == b'[' && !skip(i) {
                    if src[i..].starts_with("[[") {
                        i += src[i + 2..].find("]]").map_or(2, |e| e + 4);
                        continue;
                    }
                    if let Some(close) = src[i + 1..].find([']', '\n', '[']).filter(|c| src.as_bytes()[i + 1 + c] == b']')
                        && let Some(items) = bracket_items(&src[i + 1..i + 1 + close])
                    {
                        let end = i + close + 2;
                        if !src[end..].starts_with('(') {
                            out.push(Citation { range: i..end, items, in_text: false });
                            i = end;
                            continue;
                        }
                    }
                } else if b == b'@' && !skip(i) {
                    let before = src[..i].chars().next_back();
                    if before.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '"' | '“' | '*' | '_'))
                        && let Some((key, len)) = key_at(&src[i + 1..])
                    {
                        let mut end = i + 1 + len;
                        let mut locator = String::new();
                        let rest = &src[end..];
                        if let Some(l) = rest.strip_prefix(" [")
                            && let Some(c) = l.find(']')
                            && !l[..c].contains(['@', '\n', '['])
                        {
                            locator = l[..c].trim().to_string();
                            end += 2 + c + 1;
                        }
                        out.push(Citation {
                            range: i..end,
                            items: vec![CiteItem { key, prefix: String::new(), locator, suppress_author: false }],
                            in_text: true,
                        });
                        i = end;
                        continue;
                    }
                }
                i += src[i..].chars().next().map_or(1, char::len_utf8);
            }
            out
        }
    }

    #[test]
    fn citations_are_the_old_ones_on_fixture_and_generated_notes() {
        use proptest::prelude::*;
        for note in crate::test_notes::fixture_notes() {
            assert_eq!(scan(&note), old::scan(&note));
        }
        let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig::with_cases(crate::test_notes::cases(1000)));
        runner
            .run(&crate::test_notes::note_lines(), |t| {
                prop_assert_eq!(scan(&t), old::scan(&t), "{:?}", t);
                Ok(())
            })
            .unwrap();
    }

    struct Lib;
    impl Formatter for Lib {
        fn has(&self, key: &str) -> bool {
            matches!(key, "ada" | "babbage1864")
        }
        fn authors(&self, key: &str) -> String {
            if key == "ada" { "Lovelace".into() } else { "Babbage".into() }
        }
        fn year(&self, key: &str) -> String {
            if key == "ada" { "1843".into() } else { "1864".into() }
        }
        fn reference(&self, key: &str) -> String {
            format!("{} ref", self.authors(key))
        }
        fn sort_key(&self, key: &str) -> String {
            self.authors(key)
        }
    }

    fn keys_of(c: &Citation) -> Vec<&str> {
        c.items.iter().map(|i| i.key.as_str()).collect()
    }

    #[test]
    fn scans_the_pandoc_forms() {
        let src = "As [@ada, p. 4] and [see @ada; -@babbage1864] show, @ada [p. 7] said it.\nMail me at x@y.org. `[@code]` [[Note]] [@link](https://x)";
        let c = scan(src);
        assert_eq!(c.len(), 3, "{c:#?}");
        assert_eq!(&src[c[0].range.clone()], "[@ada, p. 4]");
        assert_eq!(c[0].items[0].locator, "p. 4");
        assert_eq!(keys_of(&c[1]), ["ada", "babbage1864"]);
        assert_eq!(c[1].items[0].prefix, "see");
        assert!(c[1].items[1].suppress_author);
        assert!(c[2].in_text);
        assert_eq!(&src[c[2].range.clone()], "@ada [p. 7]");
        assert_eq!(c[2].items[0].locator, "p. 7");
        assert_eq!(
            scan("End of a sentence @ada."),
            vec![Citation {
                range: 18..22,
                items: c[2].items.iter().map(|i| CiteItem { locator: String::new(), ..i.clone() }).collect(),
                in_text: true
            }]
        );
        assert_eq!(keys("[@{weird key}] @ada"), ["weird key", "ada"]);
        assert_eq!(scan("```\n[@ada]\n```\n$@ada$"), []);
        assert!(scan("---\nauthor: \"@ada\"\n---\nText").is_empty(), "front matter is skipped");
        assert_eq!(at("x [@ada] y", 4).map(|c| c.range), Some(2..8));
    }

    #[test]
    fn a_bare_key_ends_before_trailing_punctuation() {
        for (s, key) in [
            ("ada", "ada"),
            ("ada.", "ada"),
            ("ada, and", "ada"),
            ("ada) x", "ada"),
            ("ada?", "ada"),
            ("ada:", "ada"),
            ("ada's", "ada"),
            ("a.b.", "a.b"),
            ("a-b-", "a-b"),
            ("a1..", "a1"),
            ("_x_.", "_x_"),
            ("é.", "é"),
            ("日本語/x.", "日本語/x"),
        ] {
            assert_eq!(key_at(s), Some((key.to_string(), key.len())), "{s:?}");
        }
        for s in ["", ".x", "-a", "?", ".."] {
            assert_eq!(key_at(s), None, "{s:?}");
        }
    }

    #[test]
    fn a_braced_key_is_trimmed_and_must_be_one_line_and_not_empty() {
        assert_eq!(key_at("{a b} c"), Some(("a b".to_string(), 5)));
        assert_eq!(key_at("{ a }"), Some(("a".to_string(), 5)));
        for s in ["{}", "{ }", "{a\nb}", "{abc"] {
            assert_eq!(key_at(s), None, "{s:?}");
        }
        assert_eq!(scan("@{} x [@{ }] @{a\nb} y"), []);
        let src = "[@{ a b }] and @{c d}, then";
        let c = scan(src);
        assert_eq!(c.iter().map(|c| &src[c.range.clone()]).collect::<Vec<_>>(), ["[@{ a b }]", "@{c d}"]);
        assert_eq!(keys(src), ["a b", "c d"]);
    }

    #[test]
    fn a_citation_key_stops_at_punctuation_in_text_and_in_brackets() {
        let src = "See @ada, @babbage1864. Also (@ada) and [@ada.], [@ada]. End @ada";
        let c = scan(src);
        assert_eq!(
            c.iter().map(|c| &src[c.range.clone()]).collect::<Vec<_>>(),
            ["@ada", "@babbage1864", "@ada", "[@ada.]", "[@ada]", "@ada"]
        );
        assert!(c.iter().all(|c| c.items[0].key.chars().all(char::is_alphanumeric)));
    }

    #[test]
    fn a_wikilink_is_skipped_whole_and_the_scan_carries_on_after_it() {
        for (src, found) in [
            ("[[note]] [@ada]", &[(9, 15)][..]),
            ("[[a]][@ada]", &[(5, 11)][..]),
            ("[[a]] @ada", &[(6, 10)][..]),
            ("[[note]]\n[[other]] [@ada] [[x]] @babbage1864", &[(19, 25), (32, 44)][..]),
            ("[[@ada]] x", &[][..]),
            ("[[a@b]] x", &[][..]),
            ("[[x [@ada]] y", &[][..]),
            ("[[unclosed [@ada]", &[(11, 17)][..]),
            ("[[ [@ada] @babbage1864", &[(3, 9), (10, 22)][..]),
        ] {
            let got: Vec<_> = scan(src).into_iter().map(|c| (c.range.start, c.range.end)).collect();
            assert_eq!(got, found.to_vec(), "{src:?}");
        }
    }

    #[test]
    fn renders_known_citations_and_a_reference_list() {
        let src = "# Notes\n\nUndo is cheap [@ada, p. 4; @babbage1864]. @ada showed it. Unknown [@nobody] stays.\n";
        let out = render(src, &Lib);
        assert!(out.contains("Undo is cheap (Lovelace 1843, p. 4; Babbage 1864)."), "{out}");
        assert!(out.contains("Lovelace (1843) showed it."));
        assert!(out.contains("Unknown [@nobody] stays."));
        assert!(out.ends_with("## References\n\nBabbage ref\n\nLovelace ref\n"), "{out}");
        let with_heading = render("Text [@ada].\n\n## Bibliography\n", &Lib);
        assert!(with_heading.ends_with("## Bibliography\n\nLovelace ref\n"), "{with_heading}");
        assert_eq!(render("No citations here.", &Lib), "No citations here.");
        let star = render("[-@ada]", &Lib);
        assert!(star.starts_with("(1843)"), "{star}");
    }

    #[test]
    fn a_citation_inside_a_wikilink_is_skipped_up_to_the_closing_brackets() {
        assert_eq!(scan("[[a @k]]"), [], "the scan resumes after the `]]`, not at the `@k` near its end");
        let v = scan("[[a @k]] @j");
        assert_eq!(v.len(), 1);
        assert_eq!(keys_of(&v[0]), vec!["j"]);
    }
}
