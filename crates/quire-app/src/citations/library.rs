// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::fmt::Write as _;

use quire_markdown::cite::Formatter;
use quire_vault::NotePath;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Name {
    pub family: String,
    pub given: String,
}

impl Name {
    pub fn inverted(&self) -> String {
        if self.given.is_empty() { self.family.clone() } else { format!("{}, {}", self.family, self.given) }
    }

    pub fn natural(&self) -> String {
        if self.given.is_empty() { self.family.clone() } else { format!("{} {}", self.given, self.family) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reference {
    pub key: String,
    pub kind: String,
    pub authors: Vec<Name>,
    pub editors: Vec<Name>,
    pub title: String,
    pub container: String,
    pub year: String,
    pub volume: String,
    pub issue: String,
    pub pages: String,
    pub publisher: String,
    pub doi: String,
    pub url: String,
    pub file: String,
    pub source: Option<NotePath>,
}

impl Reference {
    fn names(&self) -> &[Name] {
        if self.authors.is_empty() { &self.editors } else { &self.authors }
    }

    pub fn short_authors(&self) -> String {
        match self.names() {
            [] => self.title.chars().take(40).collect(),
            [a] => a.family.clone(),
            [a, b] => format!("{} and {}", a.family, b.family),
            [a, ..] => format!("{} et al.", a.family),
        }
    }

    pub fn pdf_name(&self) -> Option<String> {
        self.file
            .split([';', ':'])
            .map(str::trim)
            .find(|p| p.to_lowercase().ends_with(".pdf"))
            .map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p).to_string())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Library {
    pub refs: Vec<Reference>,
    by_key: HashMap<String, usize>,
    year_labels: HashMap<String, String>,
    pub files: Vec<NotePath>,
    pub problems: Vec<String>,
}

impl Library {
    pub fn new(mut refs: Vec<Reference>, files: Vec<NotePath>, problems: Vec<String>) -> Self {
        let mut seen = std::collections::HashSet::new();
        refs.retain(|r| seen.insert(r.key.clone()));
        let by_key = refs.iter().enumerate().map(|(i, r)| (r.key.clone(), i)).collect();
        let mut groups: HashMap<(String, String), Vec<usize>> = HashMap::new();
        for (i, r) in refs.iter().enumerate() {
            groups.entry((r.short_authors(), r.year.clone())).or_default().push(i);
        }
        let mut year_labels = HashMap::new();
        for idx in groups.into_values().filter(|v| v.len() > 1) {
            let mut idx = idx;
            idx.sort_by(|a, b| refs[*a].title.to_lowercase().cmp(&refs[*b].title.to_lowercase()));
            for (n, i) in idx.into_iter().enumerate() {
                let suffix = char::from(b'a' + u8::try_from(n.min(25)).unwrap_or(25));
                let year = if refs[i].year.is_empty() { "n.d.".to_string() } else { refs[i].year.clone() };
                year_labels.insert(refs[i].key.clone(), format!("{year}{suffix}"));
            }
        }
        Self { refs, by_key, year_labels, files, problems }
    }

    pub fn get(&self, key: &str) -> Option<&Reference> {
        self.by_key.get(key).map(|i| &self.refs[*i])
    }

    pub fn is_empty(&self) -> bool {
        self.refs.is_empty()
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<&Reference> {
        let q: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut hits: Vec<(usize, &Reference)> = self
            .refs
            .iter()
            .filter_map(|r| {
                let hay = format!("{} {} {} {}", r.key, r.names().iter().map(Name::natural).collect::<Vec<_>>().join(" "), r.title, r.year)
                    .to_lowercase();
                let mut score = 0;
                for t in &q {
                    let at = hay.find(t.as_str())?;
                    score += usize::from(!r.key.to_lowercase().starts_with(t.as_str())) + usize::from(at > 0);
                }
                Some((score, r))
            })
            .collect();
        hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.key.cmp(&b.1.key)));
        hits.into_iter().take(limit).map(|(_, r)| r).collect()
    }
}

fn md_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '*' | '_' | '[' | ']' | '`' | '<' | '\\' | '#') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a}, and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

const MOST_NAMES_LISTED_IN_FULL: usize = 10;
const NAMES_BEFORE_ET_AL: usize = 7;

impl Formatter for Library {
    fn has(&self, key: &str) -> bool {
        self.by_key.contains_key(key)
    }

    fn authors(&self, key: &str) -> String {
        self.get(key).map_or_default(Reference::short_authors)
    }

    fn year(&self, key: &str) -> String {
        if let Some(y) = self.year_labels.get(key) {
            return y.clone();
        }
        match self.get(key) {
            Some(r) if !r.year.is_empty() => r.year.clone(),
            _ => "n.d.".into(),
        }
    }

    fn reference(&self, key: &str) -> String {
        let Some(r) = self.get(key) else { return String::new() };
        let mut names: Vec<String> = r.names().iter().enumerate().map(|(i, n)| if i == 0 { n.inverted() } else { n.natural() }).collect();
        if names.len() > MOST_NAMES_LISTED_IN_FULL {
            names.truncate(NAMES_BEFORE_ET_AL);
            names.push("et al".into());
        }
        let mut s = md_escape(&join_names(&names));
        if r.authors.is_empty() && !r.editors.is_empty() {
            s.push_str(if r.editors.len() == 1 { ", ed" } else { ", eds" });
        }
        if !s.is_empty() && !s.ends_with('.') {
            s.push('.');
        }
        s.push(' ');
        s.push_str(&self.year(key));
        s.push_str(". ");
        let in_container = !r.container.is_empty();
        let title = md_escape(r.title.trim_end_matches('.'));
        if in_container {
            write!(s, "“{title}.” *{}*", md_escape(&r.container)).expect("a String takes any text");
            if !r.volume.is_empty() {
                s.push(' ');
                s.push_str(&md_escape(&r.volume));
            }
            if !r.issue.is_empty() {
                write!(s, " ({})", md_escape(&r.issue)).expect("a String takes any text");
            }
            if !r.pages.is_empty() {
                write!(s, ": {}", md_escape(&r.pages.replace("--", "–"))).expect("a String takes any text");
            }
            s.push('.');
        } else if !title.is_empty() {
            write!(s, "*{title}*.").expect("a String takes any text");
        }
        if !r.publisher.is_empty() {
            s.push(' ');
            s.push_str(&md_escape(&r.publisher));
            s.push('.');
        }
        if !r.doi.is_empty() {
            let doi = r.doi.trim_start_matches("https://doi.org/");
            write!(s, " <https://doi.org/{doi}>.").expect("a String takes any text");
        } else if !r.url.is_empty() && (r.url.starts_with("http://") || r.url.starts_with("https://")) {
            write!(s, " <{}>.", r.url).expect("a String takes any text");
        }
        s
    }

    fn sort_key(&self, key: &str) -> String {
        self.get(key).map_or_default(|r| {
            format!("{} {} {}", r.names().first().map_or_default(|n| n.family.to_lowercase()), self.year(key), r.title.to_lowercase())
        })
    }
}
