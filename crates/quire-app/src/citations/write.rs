// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt::Write as _;

use super::library::{Name, Reference};

pub(super) fn bib_value(s: &str) -> String {
    if has_balanced_braces(s) { s.to_string() } else { s.replace(['{', '}'], "") }
}

fn has_balanced_braces(s: &str) -> bool {
    let mut depth = 0_i32;
    for c in s.chars() {
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => return false,
            '}' => depth -= 1,
            _ => {}
        }
    }
    depth == 0
}

pub(super) fn bib_names(v: &[Name]) -> String {
    v.iter()
        .map(|n| {
            let is_multi_word_family = n.given.is_empty() && n.family.contains(char::is_whitespace);
            if is_multi_word_family { format!("{{{}}}", n.family) } else { n.inverted() }
        })
        .collect::<Vec<_>>()
        .join(" and ")
}

pub fn to_bibtex(r: &Reference) -> String {
    let journal = r.kind == "article";
    let fields: [(&str, String); 12] = [
        ("author", bib_names(&r.authors)),
        ("editor", bib_names(&r.editors)),
        ("title", r.title.clone()),
        (if journal { "journal" } else { "booktitle" }, r.container.clone()),
        ("year", r.year.clone()),
        ("volume", r.volume.clone()),
        ("number", r.issue.clone()),
        ("pages", r.pages.clone()),
        ("publisher", r.publisher.clone()),
        ("doi", r.doi.clone()),
        ("url", r.url.clone()),
        ("file", r.file.clone()),
    ];
    let mut s = format!("@{}{{{},\n", if r.kind.is_empty() { "misc" } else { &r.kind }, r.key);
    for (k, v) in fields {
        if !v.trim().is_empty() {
            writeln!(s, "  {k} = {{{}}},", bib_value(v.trim())).expect("a String takes any text");
        }
    }
    s.push_str("}\n");
    s
}

pub(super) fn to_bibtex_with(r: &Reference, extra: &[(String, String)]) -> String {
    let mut s = to_bibtex(r);
    if extra.is_empty() {
        return s;
    }
    s.truncate(s.len() - "}\n".len());
    for (k, v) in extra {
        writeln!(s, "  {k} = {v},").expect("a String takes any text");
    }
    s.push_str("}\n");
    s
}
