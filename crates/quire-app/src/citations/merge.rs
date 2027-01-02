// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;

use super::library::Reference;
use super::read::{other_fields, parse_bibtex};
use super::write::{bib_names, bib_value, to_bibtex_with};

pub fn bib_spans(text: &str) -> Vec<(String, Range<usize>)> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    while let Some(at) = text[i..].find('@').map(|k| i + k) {
        let rest = &text[at + 1..];
        let Some(open) = rest.find(['{', '(']) else { break };
        let kind = rest[..open].trim().to_lowercase();
        let close_ch = if b[at + 1 + open] == b'{' { b'}' } else { b')' };
        let body = at + 1 + open + 1;
        let mut depth = 1;
        let mut j = body;
        while j < b.len() && depth > 0 {
            if b[j] == b[at + 1 + open] && close_ch == b'}' {
                depth += 1;
            } else if b[j] == close_ch {
                depth -= 1;
            }
            j += 1;
        }
        let end = text[j..].find('\n').map_or(text.len(), |n| j + n + 1);
        if !kind.is_empty() && kind.chars().all(char::is_alphanumeric) && !matches!(kind.as_str(), "string" | "comment" | "preamble") {
            let key = text[body..j.saturating_sub(1)].split(',').next().unwrap_or_default().trim().to_string();
            if !key.is_empty() {
                out.push((key, at..end));
            }
        }
        i = j.max(at + 1);
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportPlan {
    pub added: Vec<Reference>,
    pub updated: Vec<Reference>,
    pub unchanged: usize,
    pub extras: HashMap<String, Vec<(String, String)>>,
}

impl ImportPlan {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.updated.is_empty()
    }

    pub fn summary(&self) -> String {
        format!("{} new, {} updated, {} already there", self.added.len(), self.updated.len(), self.unchanged)
    }
}

pub fn plan_import(library_text: &str, incoming: Vec<Reference>) -> Result<ImportPlan, String> {
    let existing: HashMap<String, Reference> = parse_bibtex(library_text)?.into_iter().map(|r| (r.key.clone(), r)).collect();
    let mut plan = ImportPlan::default();
    let mut seen = std::collections::HashSet::new();
    for r in incoming {
        if !seen.insert(r.key.clone()) {
            continue;
        }
        match existing.get(&r.key) {
            None => plan.added.push(r),
            Some(old) => {
                let merged = keep_what_import_leaves_out(r, old);
                if is_unchanged_except_source(old, &merged) {
                    plan.unchanged += 1;
                } else {
                    plan.updated.push(merged);
                }
            }
        }
    }
    Ok(plan)
}

fn is_unchanged_except_source(a: &Reference, b: &Reference) -> bool {
    let mut b2 = b.clone();
    b2.source.clone_from(&a.source);
    *a == b2
}

fn keep_what_import_leaves_out(mut new: Reference, old: &Reference) -> Reference {
    for (n, o) in [
        (&mut new.kind, &old.kind),
        (&mut new.title, &old.title),
        (&mut new.container, &old.container),
        (&mut new.year, &old.year),
        (&mut new.volume, &old.volume),
        (&mut new.issue, &old.issue),
        (&mut new.pages, &old.pages),
        (&mut new.publisher, &old.publisher),
        (&mut new.doi, &old.doi),
        (&mut new.url, &old.url),
        (&mut new.file, &old.file),
    ] {
        if n.trim().is_empty() {
            n.clone_from(o);
        }
    }
    if new.authors.is_empty() {
        new.authors.clone_from(&old.authors);
    }
    if new.editors.is_empty() {
        new.editors.clone_from(&old.editors);
    }
    new
}

#[derive(Debug)]
struct RawField {
    name_lowercase: String,
    value: Range<usize>,
}

struct RawEntry {
    kind: Range<usize>,
    fields: Vec<RawField>,
    last_field_end: usize,
}

fn raw_entry(t: &str) -> Option<RawEntry> {
    let b = t.as_bytes();
    let at = t.find('@')?;
    let open = at + 1 + t[at + 1..].find(['{', '('])?;
    let close = if b[open] == b'{' { b'}' } else { b')' };
    let kind = at + 1..open;
    let mut i = open + 1 + t[open + 1..].find(',')? + 1;
    let mut fields = Vec::new();
    let mut last_field_end = i;
    let skip_ws = |i: &mut usize| {
        while *i < b.len() && b[*i].is_ascii_whitespace() {
            *i += 1;
        }
    };
    loop {
        skip_ws(&mut i);
        while i < b.len() && b[i] == b',' {
            i += 1;
            skip_ws(&mut i);
        }
        if i >= b.len() || b[i] == close {
            break;
        }
        let name_start = i;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b"_-:.+".contains(&b[i])) {
            i += 1;
        }
        if i == name_start {
            return None;
        }
        let name_lowercase = t[name_start..i].to_ascii_lowercase();
        skip_ws(&mut i);
        if b.get(i) != Some(&b'=') {
            return None;
        }
        i += 1;
        skip_ws(&mut i);
        let v_start = i;
        loop {
            match b.get(i)? {
                b'{' => {
                    let mut depth = 0;
                    while i < b.len() {
                        match b[i] {
                            b'{' => depth += 1,
                            b'}' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        i += 1;
                    }
                    i += 1;
                }
                b'"' => {
                    i += 1;
                    let mut depth = 0;
                    while i < b.len() && !(b[i] == b'"' && depth == 0) {
                        match b[i] {
                            b'{' => depth += 1,
                            b'}' => depth -= 1,
                            _ => {}
                        }
                        i += 1;
                    }
                    i += 1;
                }
                _ => {
                    while i < b.len() && !(b[i].is_ascii_whitespace() || b[i] == b',' || b[i] == b'#' || b[i] == close) {
                        i += 1;
                    }
                }
            }
            let v_end = i.min(b.len());
            skip_ws(&mut i);
            if b.get(i) == Some(&b'#') {
                i += 1;
                skip_ws(&mut i);
                continue;
            }
            fields.push(RawField { name_lowercase, value: v_start..v_end });
            last_field_end = v_end;
            break;
        }
    }
    Some(RawEntry { kind, fields, last_field_end })
}

fn patch_entry(entry: &str, old: &Reference, new: &Reference, extras: &[(String, String)]) -> Option<String> {
    let RawEntry { kind, fields, last_field_end } = raw_entry(entry)?;
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut added: Vec<(String, String)> = Vec::new();
    let braced = |v: &str| format!("{{{}}}", bib_value(v.trim()));
    let find = |names: &[&str]| names.iter().find_map(|n| fields.iter().find(|f| f.name_lowercase == *n));
    let mut set = |names: &[&str], default: &str, old_v: &str, new_v: &str, value: String| {
        if old_v == new_v || new_v.trim().is_empty() {
            return;
        }
        match find(names) {
            Some(f) => edits.push((f.value.clone(), value)),
            None => added.push((default.to_string(), value)),
        }
    };
    if old.authors != new.authors {
        set(&["author"], "author", "", "changed", braced(&bib_names(&new.authors)));
    }
    if old.editors != new.editors {
        set(&["editor"], "editor", "", "changed", braced(&bib_names(&new.editors)));
    }
    set(&["title"], "title", &old.title, &new.title, braced(&new.title));
    let container_key = if new.kind == "article" { "journal" } else { "booktitle" };
    let containers = ["journaltitle", "journal", "booktitle", "maintitle", "series"];
    set(&containers, container_key, &old.container, &new.container, braced(&new.container));
    set(&["volume"], "volume", &old.volume, &new.volume, braced(&new.volume));
    set(&["number", "issue"], "number", &old.issue, &new.issue, braced(&new.issue));
    set(&["pages"], "pages", &old.pages, &new.pages, braced(&new.pages));
    set(&["publisher", "institution", "school", "organization"], "publisher", &old.publisher, &new.publisher, braced(&new.publisher));
    set(&["doi"], "doi", &old.doi, &new.doi, braced(&new.doi));
    set(&["url"], "url", &old.url, &new.url, braced(&new.url));
    set(&["file"], "file", &old.file, &new.file, braced(&new.file));
    if old.year != new.year && !new.year.is_empty() {
        match (find(&["year"]), find(&["date"])) {
            (Some(f), _) => edits.push((f.value.clone(), braced(&new.year))),
            (None, Some(f)) if !old.year.is_empty() && entry[f.value.clone()].contains(&old.year) => {
                edits.push((f.value.clone(), entry[f.value.clone()].replacen(&old.year, &new.year, 1)));
            }
            _ => added.push(("year".into(), braced(&new.year))),
        }
    }
    for (k, v) in extras {
        match fields.iter().find(|f| f.name_lowercase == k.to_ascii_lowercase()) {
            Some(f) if entry[f.value.clone()] != *v => edits.push((f.value.clone(), v.clone())),
            Some(_) => {}
            None => added.push((k.clone(), v.clone())),
        }
    }
    if old.kind != new.kind && !new.kind.is_empty() {
        edits.push((kind, new.kind.clone()));
    }
    let mut out = entry.to_string();
    if !added.is_empty() {
        let mut tail = String::new();
        for (k, v) in &added {
            write!(tail, ",\n  {k} = {v}").expect("a String takes any text");
        }
        out.insert_str(last_field_end, &tail);
    }
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    for (r, v) in edits {
        out.replace_range(r, &v);
    }
    Some(out)
}

pub fn apply_import(library_text: &str, plan: &ImportPlan) -> String {
    let spans = bib_spans(library_text);
    let before: HashMap<String, Reference> =
        parse_bibtex(library_text).unwrap_or_default().into_iter().map(|r| (r.key.clone(), r)).collect();
    let kept = other_fields(library_text);
    let extra_for = |key: &str| {
        let mut v: Vec<(String, String)> = kept.get(key).cloned().unwrap_or_default();
        for (k, val) in plan.extras.get(key).into_iter().flatten() {
            match v.iter_mut().find(|(k2, _)| k2 == k) {
                Some(slot) => slot.1.clone_from(val),
                None => v.push((k.clone(), val.clone())),
            }
        }
        v
    };
    let mut out = library_text.to_string();
    let mut repl: Vec<(Range<usize>, String)> = plan
        .updated
        .iter()
        .filter_map(|r| {
            let (_, range) = spans.iter().find(|(k, _)| *k == r.key)?;
            let patched = before
                .get(&r.key)
                .and_then(|old| patch_entry(&library_text[range.clone()], old, r, plan.extras.get(&r.key).map_or(&[], Vec::as_slice)));
            Some((range.clone(), patched.unwrap_or_else(|| to_bibtex_with(r, &extra_for(&r.key)))))
        })
        .collect();
    repl.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    for (r, text) in repl {
        out.replace_range(r, &text);
    }
    if !plan.added.is_empty() {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        for r in &plan.added {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&to_bibtex_with(r, plan.extras.get(&r.key).map_or(&[], Vec::as_slice)));
        }
    }
    out
}
