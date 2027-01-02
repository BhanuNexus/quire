// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use std::collections::{BTreeMap, HashMap};

use quire_markdown::{Extracted, Heading, Link, Stats, Task, Value, extract};
use quire_vault::NotePath;

use crate::terms::TermId;
use crate::tokenize::FastHash;

#[derive(Debug, Clone)]
pub struct NoteRecord {
    pub path: NotePath,
    pub name: String,
    pub title: String,
    pub aliases: Vec<String>,
    pub headings: Vec<Heading>,
    pub links: Vec<Link>,
    pub tags: Vec<String>,
    pub tasks: Vec<Task>,
    pub stats: Stats,
    pub properties: BTreeMap<String, Value>,
    pub plain: String,
    pub terms: Vec<(TermId, u32)>,
    pub(crate) content: Vec<(String, u32)>,
    pub(crate) search_terms: (Vec<(String, f32)>, f32),
}

impl NoteRecord {
    pub fn from_source(path: NotePath, src: &str) -> Self {
        let ex: Extracted = extract(src);
        let name = path.stem().to_string();
        let title = ex.title().map_or_else(|| name.clone(), str::to_string);
        let aliases = ex.front_matter.as_ref().map_or_default(quire_markdown::FrontMatter::aliases);
        let mut terms: HashMap<String, u32, FastHash> = HashMap::default();
        let search_terms = crate::fulltext::note_terms(&ex.plain, &name, &title, &aliases, &ex.tags, Some(&mut terms));
        let properties = ex.front_matter.as_ref().map_or_default(|f| f.fields.clone());
        let mut content: Vec<(String, u32)> = terms.into_iter().collect();
        content.sort_unstable();
        let mut search_terms = search_terms;
        search_terms.0.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Self {
            properties,
            search_terms,
            path,
            name,
            title,
            aliases,
            headings: ex.headings,
            links: ex.links,
            tags: ex.tags,
            tasks: ex.tasks,
            stats: ex.stats,
            plain: ex.plain,
            terms: Vec::new(),
            content,
        }
    }

    pub fn has_tag(&self, tag: &str) -> bool {
        let tag = tag.trim_start_matches('#');
        self.tags.iter().any(|t| {
            t.eq_ignore_ascii_case(tag)
                || (t.len() > tag.len() && t[..tag.len()].eq_ignore_ascii_case(tag) && t.as_bytes()[tag.len()] == b'/')
        })
    }
}
