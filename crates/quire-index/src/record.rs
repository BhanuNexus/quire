// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use std::collections::BTreeMap;

use quire_markdown::{Extracted, Heading, Link, Stats, Task, Value, extract};
use quire_vault::NotePath;

use crate::plain::Plain;
use crate::terms::TermId;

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
    pub plain: Plain,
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
        let (found, len) = crate::fulltext::note_terms(&ex.plain, &name, &title, &aliases, &ex.tags);
        let properties = ex.front_matter.as_ref().map_or_default(|f| f.fields.clone());
        let content = found.iter().filter(|t| t.content > 0).map(|t| (t.text.clone(), t.content)).collect();
        let search_terms = (found.into_iter().map(|t| (t.text, t.weight)).collect(), len);
        let plain = Plain::of(&ex.plain, src);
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
            plain,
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
