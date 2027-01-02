// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;

use serde_json::Value as Json;

use super::library::{Name, Reference};

fn person(p: &biblatex::Person) -> Name {
    let family = if p.prefix.is_empty() { p.name.clone() } else { format!("{} {}", p.prefix, p.name) };
    let family = if p.suffix.is_empty() { family } else { format!("{family}, {}", p.suffix) };
    Name { family, given: p.given_name.clone() }
}

const MAX_BRACE_DEPTH: usize = 128;

fn too_deeply_braced(text: &str) -> bool {
    let (mut depth, mut prev) = (0usize, '\0');
    for c in text.chars() {
        match c {
            '{' => {
                depth += 1;
                if depth > MAX_BRACE_DEPTH {
                    return true;
                }
            }
            '}' if prev != '\\' => depth = depth.saturating_sub(1),
            _ => {}
        }
        prev = c;
    }
    false
}

pub fn parse_bibtex(text: &str) -> Result<Vec<Reference>, String> {
    use biblatex::ChunksExt as _;
    if too_deeply_braced(text) {
        return Err("the BibTeX file nests braces too deeply to read".to_string());
    }
    #[expect(clippy::map_err_ignore, reason = "what a panic carries says nothing to the person")]
    let bib = std::panic::catch_unwind(|| biblatex::Bibliography::parse(text))
        .map_err(|_| "the BibTeX reader failed on this file".to_string())?
        .map_err(|e| {
            let line = text[..e.span.start.min(text.len())].matches('\n').count() + 1;
            format!("line {line}: {:?}", e.kind)
        })?;
    let field =
        |e: &biblatex::Entry, k: &str| e.get(k).map_or_default(|c| c.format_verbatim().split_whitespace().collect::<Vec<_>>().join(" "));
    Ok(bib
        .iter()
        .map(|e| {
            let year_src = [field(e, "year"), field(e, "date")].into_iter().find(|y| !y.is_empty()).unwrap_or_default();
            let year: String = year_src.chars().filter(char::is_ascii_digit).take(4).collect();
            let container = ["journaltitle", "journal", "booktitle", "maintitle", "series"]
                .iter()
                .map(|k| field(e, k))
                .find(|v| !v.is_empty())
                .unwrap_or_default();
            Reference {
                key: e.key.clone(),
                kind: e.entry_type.to_string(),
                authors: e.author().map_or_default(|v| v.iter().map(person).collect()),
                editors: e.editors().map_or_default(|v| v.iter().flat_map(|(ps, _)| ps.iter().map(person)).collect()),
                title: field(e, "title"),
                container,
                year: if year.len() == 4 { year } else { String::new() },
                volume: field(e, "volume"),
                issue: [field(e, "number"), field(e, "issue")].into_iter().find(|v| !v.is_empty()).unwrap_or_default(),
                pages: field(e, "pages"),
                publisher: [field(e, "publisher"), field(e, "institution"), field(e, "school"), field(e, "organization")]
                    .into_iter()
                    .find(|v| !v.is_empty())
                    .unwrap_or_default(),
                doi: field(e, "doi"),
                url: field(e, "url"),
                file: field(e, "file"),
                source: None,
            }
        })
        .collect())
}

fn csl_names(v: Option<&Json>) -> Vec<Name> {
    v.and_then(Json::as_array).map_or_default(|a| {
        a.iter()
            .filter_map(|n| {
                let s = |k: &str| n.get(k).and_then(Json::as_str).unwrap_or_default().trim().to_string();
                let literal = s("literal");
                if !literal.is_empty() {
                    return Some(Name { family: literal, given: String::new() });
                }
                let particle = s("non-dropping-particle");
                let family = if particle.is_empty() { s("family") } else { format!("{particle} {}", s("family")) };
                (!family.is_empty()).then(|| Name { family, given: s("given") })
            })
            .collect()
    })
}

pub fn parse_csl_json(text: &str) -> Result<Vec<Reference>, String> {
    let v: Json = serde_json::from_str(text).map_err(|e| format!("not CSL-JSON: {e}"))?;
    let items = match &v {
        Json::Array(a) => a.clone(),
        Json::Object(o) if o.contains_key("items") => o.get("items").and_then(Json::as_array).cloned().unwrap_or_default(),
        Json::Object(_) => vec![v.clone()],
        _ => return Err("not CSL-JSON: expected a list of items".into()),
    };
    let mut out = Vec::new();
    for (n, it) in items.iter().enumerate() {
        let s = |k: &str| match it.get(k) {
            Some(Json::String(s)) => s.trim().to_string(),
            Some(Json::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        let key = [s("citation-key"), s("citationKey"), s("id")]
            .into_iter()
            .find(|k| !k.is_empty())
            .ok_or_else(|| format!("item {} has no id", n + 1))?;
        let issued = it.get("issued");
        let year = issued
            .and_then(|d| d.get("date-parts"))
            .and_then(|p| p.get(0))
            .and_then(|p| p.get(0))
            .and_then(|y| y.as_i64().map(|y| y.to_string()).or_else(|| y.as_str().map(str::to_string)))
            .or_else(|| {
                issued
                    .and_then(|d| d.get("raw").or_else(|| d.get("literal")))
                    .and_then(Json::as_str)
                    .map(|r| r.chars().filter(char::is_ascii_digit).take(4).collect())
            })
            .unwrap_or_default();
        let kind = match s("type").as_str() {
            "article-journal" | "article-magazine" | "article-newspaper" | "article" => "article",
            "book" => "book",
            "chapter" => "incollection",
            "paper-conference" => "inproceedings",
            "thesis" => "phdthesis",
            "report" => "techreport",
            "webpage" | "post-weblog" | "post" => "online",
            _ => "misc",
        };
        out.push(Reference {
            key: key.replace([' ', ',', '{', '}'], "_"),
            kind: kind.into(),
            authors: csl_names(it.get("author")),
            editors: csl_names(it.get("editor")),
            title: s("title"),
            container: s("container-title"),
            year: if year.len() == 4 { year } else { String::new() },
            volume: s("volume"),
            issue: s("issue"),
            pages: s("page"),
            publisher: s("publisher"),
            doi: s("DOI"),
            url: s("URL"),
            file: String::new(),
            source: None,
        });
    }
    Ok(out)
}

pub fn parse_any(text: &str) -> Result<Vec<Reference>, String> {
    let t = text.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with('[') || t.starts_with('{') { parse_csl_json(t) } else { parse_bibtex(t) }
}

const READ_FIELDS: [&str; 20] = [
    "author",
    "editor",
    "title",
    "journaltitle",
    "journal",
    "booktitle",
    "maintitle",
    "series",
    "year",
    "date",
    "volume",
    "number",
    "issue",
    "pages",
    "publisher",
    "institution",
    "school",
    "organization",
    "doi",
    "url",
];

pub fn other_fields(text: &str) -> HashMap<String, Vec<(String, String)>> {
    use biblatex::ChunksExt as _;
    let t = text.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with('[') || t.starts_with('{') {
        return HashMap::new();
    }
    if too_deeply_braced(t) {
        return HashMap::new();
    }
    let Ok(Ok(bib)) = std::panic::catch_unwind(|| biblatex::Bibliography::parse(t)) else { return HashMap::new() };
    bib.iter()
        .map(|e| {
            let mut v: Vec<(String, String)> = e
                .fields
                .iter()
                .filter(|(k, _)| {
                    let k = k.to_ascii_lowercase();
                    k != "file" && !READ_FIELDS.contains(&k.as_str())
                })
                .map(|(k, c)| (k.clone(), c.to_biblatex_string(matches!(k.as_str(), "url" | "doi" | "file"))))
                .collect();
            v.sort_by(|a, b| a.0.cmp(&b.0));
            (e.key.clone(), v)
        })
        .collect()
}
