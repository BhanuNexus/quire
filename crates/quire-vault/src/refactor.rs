// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_markdown::fields::{FmContext, front_matter_context};
use quire_markdown::frontmatter;
use quire_markdown::render::encode_url;
use quire_markdown::{LinkKind, extract};

#[derive(Clone)]
pub struct LinkRewrite<'a> {
    pub old_stem: &'a str,
    pub old_path: &'a str,
    pub new_stem: &'a str,
    pub resolves: Option<&'a dyn Fn(&str) -> bool>,
    pub new_path: Option<&'a str>,
}

impl LinkRewrite<'_> {
    fn matches(&self, target: &str) -> bool {
        if self.new_path.is_some() {
            return target.contains('/') && target.eq_ignore_ascii_case(self.old_path) && self.resolves.is_none_or(|f| f(target));
        }
        let by_name = target.eq_ignore_ascii_case(self.old_stem) || target.eq_ignore_ascii_case(self.old_path);
        by_name && self.resolves.is_none_or(|f| f(target))
    }

    fn new_target(&self, target: &str) -> String {
        if let Some(p) = self.new_path {
            return p.to_string();
        }
        match target.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{}", self.new_stem),
            None => self.new_stem.to_string(),
        }
    }
}

pub fn rewrite_links(src: &str, rw: &LinkRewrite<'_>) -> Option<String> {
    let ex = extract(src);
    let fm_end = ex.front_matter.as_ref().map_or(0, |f| f.range.end);
    let (body, front) = edits_for(src, &ex.links, fm_end, rw);
    let mut out = apply(src, body.iter().chain(&front))?;
    if !front.is_empty() && frontmatter::yaml_valid(src) == Some(true) && frontmatter::yaml_valid(&out) != Some(true) {
        out = apply(src, body.iter())?;
    }
    (out != src).then_some(out)
}

type Edits = Vec<(std::ops::Range<usize>, String)>;

fn apply<'a>(src: &str, edits: impl Iterator<Item = &'a (std::ops::Range<usize>, String)>) -> Option<String> {
    let mut edits: Vec<_> = edits.collect();
    if edits.is_empty() {
        return None;
    }
    edits.sort_by_key(|(r, _)| r.start);
    let mut out = String::with_capacity(src.len() + edits.len() * 8);
    let mut pos = 0;
    for (r, s) in edits {
        out.push_str(&src[pos..r.start]);
        out.push_str(s);
        pos = r.end;
    }
    out.push_str(&src[pos..]);
    Some(out)
}

fn yaml_could_misread_unquoted(name: &str) -> bool {
    name.contains([',', ':', '#', '\'', '"', '@', '`', '!', '&', '*', '%', '{', '}', '[', ']', '|', '>', '\\'])
        || name.starts_with(['-', '?', '~', '<', '='])
        || name.contains(" -")
        || name != name.trim()
        || name.chars().any(char::is_control)
}

fn double_quoted(s: &str) -> String {
    let mut q = String::with_capacity(s.len() + 2);
    q.push('"');
    for c in s.chars() {
        match c {
            '\\' => q.push_str("\\\\"),
            '"' => q.push_str("\\\""),
            c if c.is_control() => {
                std::fmt::Write::write_fmt(&mut q, format_args!("\\u{:04X}", u32::from(c))).expect("a String takes any text");
            }
            c => q.push(c),
        }
    }
    q.push('"');
    q
}

struct LinkInUnquotedValue {
    range: std::ops::Range<usize>,
    text: String,
    needs_quotes: bool,
}

type LinksByUnquotedValue = std::collections::BTreeMap<(usize, usize), Vec<LinkInUnquotedValue>>;

fn edits_for(src: &str, links: &[quire_markdown::Link], fm_end: usize, rw: &LinkRewrite<'_>) -> (Edits, Edits) {
    let (mut body, mut front): (Edits, Edits) = (Vec::new(), Vec::new());
    let mut unquoted: LinksByUnquotedValue = std::collections::BTreeMap::new();
    for link in links {
        if !link.is_internal() || !rw.matches(&link.target) {
            continue;
        }
        let in_front = link.range.end <= fm_end;
        let raw = &src[link.range.clone()];
        let mut new_target = rw.new_target(&link.target);
        let ctx = in_front.then(|| front_matter_context(src, fm_end, link.range.start));
        match &ctx {
            Some(FmContext::Single) => new_target = new_target.replace('\'', "''"),
            Some(FmContext::Double) => new_target = new_target.replace('\\', "\\\\").replace('"', "\\\""),
            Some(FmContext::Unknown) if yaml_could_misread_unquoted(&new_target) => continue,
            _ => {}
        }
        let text = match link.kind {
            LinkKind::Wiki | LinkKind::Embed => {
                let open = if link.kind == LinkKind::Embed { "![[".len() } else { "[[".len() };
                let inner = &raw[open..raw.len() - "]]".len()];
                let heading_or_alias = inner.find(['#', '|']).unwrap_or(inner.len());
                format!("{}{new_target}{}]]", &raw[..open], &inner[heading_or_alias..])
            }
            LinkKind::Relative => {
                let Some(paren) = raw.rfind("](") else {
                    continue;
                };
                let dest = &raw[paren + "](".len()..raw.len() - ")".len()];
                let (dest_core, title) = match dest.find(" \"") {
                    Some(i) => (&dest[..i], &dest[i..]),
                    None => (dest, ""),
                };
                let anchor = dest_core.find('#').map_or("", |i| &dest_core[i..]);
                let ext = if dest_core.contains(".md") { ".md" } else { "" };
                format!("{}]({}{ext}{anchor}{title})", &raw[..paren], encode_url(&new_target))
            }
            LinkKind::External => continue,
        };
        match ctx {
            Some(FmContext::Flow) if yaml_could_misread_unquoted(&new_target) => front.push((link.range.clone(), double_quoted(&text))),
            Some(FmContext::Plain(r)) => {
                let needs_quotes = yaml_could_misread_unquoted(&new_target);
                unquoted.entry((r.start, r.end)).or_default().push(LinkInUnquotedValue { range: link.range.clone(), text, needs_quotes });
            }
            Some(_) => front.push((link.range.clone(), text)),
            None => body.push((link.range.clone(), text)),
        }
    }
    for ((start, end), links) in unquoted {
        if !links.iter().any(|l| l.needs_quotes) {
            front.extend(links.into_iter().map(|l| (l.range, l.text)));
            continue;
        }
        let mut whole_value = String::new();
        let mut pos = start;
        for l in &links {
            whole_value.push_str(&src[pos..l.range.start]);
            whole_value.push_str(&l.text);
            pos = l.range.end;
        }
        whole_value.push_str(&src[pos..end]);
        front.push((start..end, double_quoted(&whole_value)));
    }
    (body, front)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_all_link_forms() {
        let src = "[[Old Name]] [[old name#Part|alias]] ![[Folder/Old Name]] [md](Folder/Old%20Name.md#x) [[Other]] `[[Old Name]]`";
        let rw = LinkRewrite { old_stem: "Old Name", old_path: "Folder/Old Name", new_stem: "New Name", resolves: None, new_path: None };
        let out = rewrite_links(src, &rw).unwrap();
        assert_eq!(out, "[[New Name]] [[New Name#Part|alias]] ![[Folder/New Name]] [md](Folder/New%20Name.md#x) [[Other]] `[[Old Name]]`");
        assert!(rewrite_links("[[Other]]", &rw).is_none());
    }

    #[test]
    fn rewrites_typed_links_keeping_every_other_byte() {
        let src = "---\r\nup: \"[[Old Name]]\"   # parent\r\nrelated: ['[[Old Name|o]]', \"[[Keep]]\"]\r\ndown:\r\n  - \"[[Folder/Old Name#H]]\"\r\n---\r\nparent:: [[Old Name]]\r\n[supports:: [[old name]]]\r\n";
        let rw = LinkRewrite { old_stem: "Old Name", old_path: "Folder/Old Name", new_stem: "Ada's", resolves: None, new_path: None };
        let out = rewrite_links(src, &rw).unwrap();
        assert_eq!(
            out,
            "---\r\nup: \"[[Ada's]]\"   # parent\r\nrelated: ['[[Ada''s|o]]', \"[[Keep]]\"]\r\ndown:\r\n  - \"[[Folder/Ada's#H]]\"\r\n---\r\nparent:: [[Ada's]]\r\n[supports:: [[Ada's]]]\r\n"
        );
        let fm = frontmatter::parse(&out).unwrap();
        assert_eq!(fm.get("related").unwrap().as_list()[0], "[[Ada's|o]]");
    }

    #[test]
    fn hostile_new_names_never_break_the_yaml() {
        let names = [
            "Smith, John",
            "@Work",
            "`tick",
            "!bang",
            "Bob's",
            "a: b",
            "say \"hi\"",
            "back\\slash",
            "{curly}",
            "%pct",
            "&amp",
            "*star",
            "- dash",
            "?ask",
            ">fold",
            "x y z",
            "'quoted'",
            "tab\there",
            "Ada's \"best\"",
            "plain",
        ];
        let values = [
            "up: [[Old]]",
            "up: x [[Old]]",
            "up: Bob's [[Old]]",
            "up: \"[[Old]]\"",
            "up: '[[Old]]'",
            "up: [\"[[Old]]\", b]",
            "up: ['[[Old]]', \"[[Keep]]\"]",
            "up: [[[Old]], [[Keep]]]",
            "up:\n  - [[Old]]",
            "up:\n  - \"[[Old]]\"\n  - '[[Old|alias]]'",
            "up: \"[[Old#H]]\"",
            "up: see [[Old]] and [[Old]]",
            "up: |\n  text [[Old]]\n  more",
            "up: [\n  \"[[Old]]\",  # why\n  b\n]",
        ];
        for eol in ["\n", "\r\n"] {
            for v in values {
                for comment in ["", "   # trailing"] {
                    let value = if v.contains('\n') && !comment.is_empty() { v.to_string() } else { format!("{v}{comment}") };
                    let src = format!("---\ntitle: T\n{value}\nz: 1\n---\nbody [[Old]]\n").replace('\n', eol);
                    assert_eq!(frontmatter::yaml_valid(&src), Some(true), "bad template {src:?}");
                    for name in names {
                        let rw = LinkRewrite { old_stem: "Old", old_path: "Old", new_stem: name, resolves: None, new_path: None };
                        let out = rewrite_links(&src, &rw).unwrap();
                        assert_eq!(frontmatter::yaml_valid(&out), Some(true), "YAML broke: {name:?}\nin  {src:?}\nout {out:?}");
                        let (b, a) = (extract(&src).links, extract(&out).links);
                        let two_links_pair_up_as_a_code_span = name.contains('`');
                        if two_links_pair_up_as_a_code_span {
                            continue;
                        }
                        assert_eq!(b.len(), a.len(), "{name:?}\nin  {src:?}\nout {out:?}");
                        for (x, y) in b.iter().zip(&a) {
                            assert_eq!(x.field, y.field, "{name:?}\nout {out:?}");
                            let want = if x.target == "Old" { name } else { x.target.as_str() };
                            assert_eq!(y.target, want, "{name:?}\nin  {src:?}\nout {out:?}");
                            assert_eq!(x.heading, y.heading);
                        }
                        assert!(out.contains("title: T") && out.contains("z: 1"), "the other keys stay");
                        assert!(out.ends_with(&format!("body [[{name}]]{eol}")), "{out:?}");
                        if v.contains('\n') && v.contains("# why") {
                            assert!(out.contains("# why"));
                        }
                        if !comment.is_empty() && !v.contains('\n') {
                            assert!(out.contains("# trailing"), "{out:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn an_unquoted_value_is_quoted_whole_when_the_new_name_needs_it() {
        let rw = |n| LinkRewrite { old_stem: "Old", old_path: "Old", new_stem: n, resolves: None, new_path: None };
        assert_eq!(rewrite_links("---\nup: [[Old]]\n---\n", &rw("Smith, John")).unwrap(), "---\nup: \"[[Smith, John]]\"\n---\n");
        assert_eq!(rewrite_links("---\nrel: Bob's [[Old]]\n---\n", &rw("N'M")).unwrap(), "---\nrel: \"Bob's [[N'M]]\"\n---\n");
        assert_eq!(rewrite_links("---\nup: [[Old]]\n---\n", &rw("New")).unwrap(), "---\nup: [[New]]\n---\n");
        assert!(rewrite_links("---\nup: x # see [[Old]]\n---\n", &rw("New")).is_none(), "a YAML comment holds no links");
    }
}
