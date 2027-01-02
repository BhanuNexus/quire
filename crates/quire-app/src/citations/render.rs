// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_markdown::cite;
use quire_vault::Vault;

use super::library::Library;
use super::prefs::CitationPrefs;
use super::read_library;
#[cfg(feature = "typeset")]
use super::write::to_bibtex;
use crate::workspace::Workspace;

pub fn render_source(ws: &Workspace, src: &str) -> String {
    let lib = &ws.features.citations.library;
    if lib.is_empty() || !src.contains('@') {
        return src.to_string();
    }
    cite::render(src, lib.as_ref())
}

pub fn render_with<'a>(lib: &Library, src: &'a str) -> std::borrow::Cow<'a, str> {
    if lib.is_empty() || !src.contains('@') { std::borrow::Cow::Borrowed(src) } else { std::borrow::Cow::Owned(cite::render(src, lib)) }
}

pub fn render_with_vault(vault: &Vault, src: &str) -> String {
    if !src.contains('@') {
        return src.to_string();
    }
    let lib = read_library(vault, &CitationPrefs::load(vault));
    if lib.is_empty() { src.to_string() } else { cite::render(src, &lib) }
}

#[cfg(feature = "typeset")]
pub fn for_pdf(vault: &Vault, src: &str) -> (String, Option<quire_typeset::Bibliography>) {
    use quire_markdown::cite::Formatter as _;
    use quire_typeset::{BibCite, CiteForm};
    if !src.contains('@') {
        return (src.to_string(), None);
    }
    let prefs = CitationPrefs::load(vault);
    let lib = read_library(vault, &prefs);
    if lib.is_empty() {
        return (src.to_string(), None);
    }
    let mut out = String::with_capacity(src.len());
    let mut pos = 0;
    let mut cites = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    for c in cite::scan(src) {
        if !c.items.iter().all(|i| lib.has(&i.key)) {
            continue;
        }
        let works = c
            .items
            .iter()
            .map(|i| BibCite {
                key: i.key.clone(),
                prefix: i.prefix.clone(),
                supplement: i.locator.clone(),
                form: if c.in_text {
                    CiteForm::Prose
                } else if i.suppress_author {
                    CiteForm::Year
                } else {
                    CiteForm::Normal
                },
            })
            .collect();
        for i in &c.items {
            if !keys.contains(&i.key) {
                keys.push(i.key.clone());
            }
        }
        out.push_str(&src[pos..c.range.start]);
        out.push_str(&quire_typeset::cite_placeholder(cites.len()));
        cites.push((works, cite::format_citation(&lib, &c)));
        pos = c.range.end;
    }
    if cites.is_empty() {
        return (src.to_string(), None);
    }
    out.push_str(&src[pos..]);
    let bibtex = keys.iter().filter_map(|k| lib.get(k)).map(to_bibtex).collect::<Vec<_>>().join("\n");
    (out, Some(quire_typeset::Bibliography { bibtex, style: prefs.style().to_string(), cites }))
}
