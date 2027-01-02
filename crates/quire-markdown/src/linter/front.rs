// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;

use yaml_rust2::Yaml;

use crate::frontmatter::{self, Value};

use super::options::{Options, Sort, TagsCase, TagsFormat};
use super::rules::dominant_eol;

pub(super) enum Result {
    Same,
    Changed(String),
    Unreadable,
}

fn locate(text: &str) -> Option<(usize, usize)> {
    frontmatter::fences(text).map(|f| (f.inner().start, f.inner().end))
}

fn loose_opener(text: &str) -> bool {
    text.lines().next().is_some_and(|l| l.trim_end() == "---" && !frontmatter::is_opening_line(l))
}

struct Entry {
    key: String,
    lead: Vec<(String, String)>,
    lines: Vec<(String, String)>,
    block_scalar: bool,
}

fn key_of(line: &str) -> Option<(String, &str)> {
    if line.starts_with(['?', '&', '*', '!', '{', '[', '|', '>', '%', '@', '`', ',', '}', ']']) {
        return None;
    }
    if let Some(q) = line.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        let close = line[1..].find(q)? + 1;
        let rest = line[close + 1..].strip_prefix(':')?;
        if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
            return None;
        }
        return Some((line[..=close].to_string(), rest));
    }
    let mut at = 0;
    while let Some(i) = line[at..].find(':') {
        let idx = at + i;
        let after = &line[idx + 1..];
        if after.is_empty() || after.starts_with([' ', '\t']) {
            let key = line[..idx].trim_end();
            return (!key.is_empty() && !key.starts_with('#')).then(|| (key.to_string(), after));
        }
        at = idx + 1;
    }
    None
}

fn is_continuation(line: &str) -> bool {
    line.starts_with([' ', '\t']) || line == "-" || line.starts_with("- ")
}

type Line = (String, String);

fn entries_if_plain_key_value_lines(body: &str) -> Option<(Vec<Entry>, Vec<Line>)> {
    let mut lines: Vec<(String, String)> = Vec::new();
    for l in body.split_inclusive('\n') {
        let t = l.trim_end_matches(['\n', '\r']);
        lines.push((t.to_string(), l[t.len()..].to_string()));
    }
    let mut out: Vec<Entry> = Vec::new();
    let mut lead: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let (t, _) = &lines[i];
        if t.trim().is_empty() || t.starts_with('#') {
            lead.push(lines[i].clone());
            i += 1;
            continue;
        }
        if t.starts_with(['\t']) || (t.starts_with(' ') && t.trim_start().starts_with('\t')) {
            return None;
        }
        if is_continuation(t) {
            let e = out.last_mut()?;
            e.lines.append(&mut lead);
            e.lines.push(lines[i].clone());
            i += 1;
            continue;
        }
        let (key, rest) = key_of(t)?;
        let block_scalar = rest.trim_start().starts_with(['|', '>']);
        out.push(Entry { key, lead: std::mem::take(&mut lead), lines: vec![lines[i].clone()], block_scalar });
        i += 1;
    }
    Some((out, lead))
}

fn has_anchor_or_alias(body: &str) -> bool {
    body.lines().any(|l| {
        let t = l.trim_start();
        if t.starts_with("<<:") || t.starts_with("- <<:") {
            return true;
        }
        let b = l.as_bytes();
        b.iter().enumerate().any(|(i, c)| matches!(c, b'&' | b'*') && (i == 0 || matches!(b[i - 1], b' ' | b'\t' | b'[' | b',' | b'{')))
    })
}

fn tidy_key_line(line: &str) -> String {
    let Some((key, rest)) = key_of(line) else { return line.trim_end().to_string() };
    let value = rest.trim();
    if value.is_empty() { format!("{key}:") } else { format!("{key}: {value}") }
}

fn tag_items(raw: &Value, case: TagsCase) -> Vec<String> {
    let mut seen = Vec::new();
    for item in raw.as_list() {
        let pieces: Vec<&str> = if item.split_whitespace().count() > 1 && item.split_whitespace().all(|p| p.starts_with('#')) {
            item.split_whitespace().collect()
        } else {
            vec![item.as_str()]
        };
        for p in pieces {
            let t = p.trim().trim_start_matches('#').split_whitespace().collect::<Vec<_>>().join("-");
            let t = if case == TagsCase::Lower { t.to_lowercase() } else { t };
            if !t.is_empty() && !seen.contains(&t) {
                seen.push(t);
            }
        }
    }
    seen
}

fn render_tags(key: &str, tags: &[String], flow: bool, eol: &str) -> Vec<(String, String)> {
    if tags.is_empty() {
        return vec![(format!("{key}: []"), eol.to_string())];
    }
    if flow {
        let items: Vec<String> = tags.iter().map(|t| frontmatter::yaml_text_scalar(t)).collect();
        return vec![(format!("{key}: [{}]", items.join(", ")), eol.to_string())];
    }
    let mut v = vec![(format!("{key}:"), eol.to_string())];
    v.extend(tags.iter().map(|t| (format!("  - {}", frontmatter::yaml_text_scalar(t)), eol.to_string())));
    v
}

pub(super) fn tidy(text: &str, o: &Options) -> Result {
    let Some((start, end)) = locate(text) else { return Result::Same };
    if frontmatter::parse(text).is_none() {
        return Result::Unreadable;
    }
    let Some((mut list, tail)) = entries_if_plain_key_value_lines(&text[start..end]) else { return Result::Unreadable };
    let eol = dominant_eol(text);

    if o.front_matter {
        for e in &mut list {
            if let Some(first) = e.lines.first_mut() {
                first.0 = tidy_key_line(&first.0);
            }
            if !e.block_scalar {
                for l in e.lines.iter_mut().skip(1) {
                    l.0 = l.0.trim_end().to_string();
                }
            }
            for l in &mut e.lead {
                l.0 = l.0.trim_end().to_string();
            }
        }
    }

    if o.tags_format != TagsFormat::Keep || o.tags_case != TagsCase::Keep {
        for e in &mut list {
            if e.key != "tags" || e.lines.iter().any(|(t, _)| t.trim_start().starts_with('#')) {
                continue;
            }
            let mut block = String::new();
            for (t, el) in &e.lines {
                block.push_str(t);
                block.push_str(if el.is_empty() { "\n" } else { el });
            }
            let Some(raw) = real_tags(&block) else { continue };
            let was_flow = e.lines[0].0.split_once(':').is_some_and(|(_, v)| v.trim_start().starts_with('['));
            let flow = match o.tags_format {
                TagsFormat::Flow => true,
                TagsFormat::List => false,
                TagsFormat::Keep => was_flow,
            };
            e.lines = render_tags(&e.key, &tag_items(&raw, o.tags_case), flow, eol);
        }
    }

    let mut order_matters = has_anchor_or_alias(&text[start..end]);
    for (i, e) in list.iter().enumerate() {
        order_matters |= list[..i].iter().any(|p| p.key == e.key);
    }
    if !order_matters && (!o.front_matter_order.is_empty() || o.front_matter_sort == Sort::Alpha) {
        let rank = |k: &str| o.front_matter_order.iter().position(|x| x == k).unwrap_or(usize::MAX);
        let alpha = o.front_matter_sort == Sort::Alpha;
        list.sort_by(|a, b| {
            let (ra, rb) = (rank(&a.key), rank(&b.key));
            ra.cmp(&rb).then_with(|| {
                if alpha && ra == usize::MAX { a.key.to_lowercase().cmp(&b.key.to_lowercase()) } else { std::cmp::Ordering::Equal }
            })
        });
    }

    let mut body = String::new();
    let mut push = |(t, el): &(String, String)| {
        body.push_str(t);
        body.push_str(if el.is_empty() { eol } else { el });
    };
    for e in &list {
        e.lead.iter().for_each(&mut push);
        e.lines.iter().for_each(&mut push);
    }
    tail.iter().for_each(&mut push);
    if body == text[start..end] {
        return Result::Same;
    }
    let starts_blank = |s: &str| s.lines().next().is_some_and(|l| l.trim().is_empty());
    let would_stop_being_front_matter = starts_blank(&body) && !starts_blank(&text[start..end]);
    if would_stop_being_front_matter {
        return Result::Same;
    }
    Result::Changed(format!("{}{body}{}", &text[..start], &text[end..]))
}

pub(super) fn set_modified(text: &str, key: &str, stamp: &str, eol: &str) -> Result {
    let could_write_lines_of_its_own = |s: &str| s.chars().any(char::is_control);
    if could_write_lines_of_its_own(stamp) || could_write_lines_of_its_own(key) {
        return Result::Unreadable;
    }
    match locate(text) {
        None if loose_opener(text) => Result::Unreadable,
        None => {
            let rest = if text.trim().is_empty() { String::new() } else { format!("{eol}{text}") };
            let fresh = format!("---{eol}{}: {}{eol}---{eol}{rest}", frontmatter::yaml_scalar(key), frontmatter::yaml_scalar(stamp));
            if frontmatter::parse(&fresh).is_some() { Result::Changed(fresh) } else { Result::Unreadable }
        }
        Some((start, end)) => {
            if frontmatter::parse(text).is_none() || entries_if_plain_key_value_lines(&text[start..end]).is_none() {
                return Result::Unreadable;
            }
            let edit = frontmatter::set_field(text, key, &Value::Str(stamp.to_string()));
            let new = edit.apply(text);
            if new == text { Result::Same } else { Result::Changed(new) }
        }
    }
}

fn real_tags(block: &str) -> Option<Value> {
    if block.contains(['&', '*', '!', '{', '}', '|', '>']) {
        return None;
    }
    let may_hold_a_comment = block.lines().any(|l| l.trim_start().starts_with('#') || l.contains(" #") || l.contains("\t#"));
    if may_hold_a_comment {
        return None;
    }
    let docs = frontmatter::load_yaml(block).ok()?;
    let [Yaml::Hash(h)] = docs.as_slice() else { return None };
    if h.len() != 1 {
        return None;
    }
    let (_, v) = h.iter().next()?;
    match v {
        Yaml::String(s) if !s.contains(['\n', '\r']) => Some(Value::Str(s.clone())),
        Yaml::Array(items) => {
            let mut out = Vec::new();
            for i in items {
                match i {
                    Yaml::String(s) if !s.contains(['\n', '\r']) => out.push(s.clone()),
                    _ => return None,
                }
            }
            Some(Value::List(out))
        }
        _ => None,
    }
}

fn real_map(text: &str) -> Option<BTreeMap<String, Yaml>> {
    let (start, end) = locate(text)?;
    let docs = frontmatter::load_yaml(&text[start..end]).ok()?;
    let mut out = BTreeMap::new();
    match docs.as_slice() {
        [] | [Yaml::Null] => {}
        [Yaml::Hash(h)] => {
            for (k, v) in h {
                let key_written_twice = out.insert(format!("{k:?}"), v.clone()).is_some();
                if key_written_twice {
                    return None;
                }
            }
        }
        _ => return None,
    }
    Some(out)
}

pub(super) fn is_valid_yaml(text: &str) -> bool {
    real_map(text).is_some()
}

fn normal_tags(v: &Yaml) -> Option<Vec<String>> {
    let norm = |s: &str| {
        let items = Value::Str(s.to_string()).as_list();
        tag_items(&Value::List(items), TagsCase::Lower)
    };
    let mut out = match v {
        Yaml::String(s) => norm(s).into_iter().map(|t| format!("S:{t}")).collect::<Vec<_>>(),
        Yaml::Array(items) => {
            let mut out = Vec::new();
            for i in items {
                match i {
                    Yaml::String(s) => {
                        out.extend(tag_items(&Value::List(vec![s.clone()]), TagsCase::Lower).into_iter().map(|t| format!("S:{t}")));
                    }
                    other => out.push(format!("{other:?}")),
                }
            }
            out
        }
        Yaml::Null => Vec::new(),
        _ => return None,
    };
    out.sort();
    out.dedup();
    Some(out)
}

pub(super) fn same_meaning(before: &str, after: &str, o: &Options) -> bool {
    let (Some(a), Some(b)) = (real_map(before), real_map(after)) else { return false };
    let tags_rule = o.tags_format != TagsFormat::Keep || o.tags_case != TagsCase::Keep;
    let tags_key = format!("{:?}", Yaml::String("tags".into()));
    if a.len() != b.len() {
        return false;
    }
    a.iter().all(|(k, va)| {
        b.get(k).is_some_and(|vb| {
            if tags_rule && *k == tags_key { matches!((normal_tags(va), normal_tags(vb)), (Some(x), Some(y)) if x == y) } else { va == vb }
        })
    })
}
