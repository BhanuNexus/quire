// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashSet;

use quire_markdown::Task;
use quire_vault::NotePath;

use crate::graph::Backlink;
use crate::index::Index;
use crate::record::NoteRecord;
use crate::relations::{LinkConfig, Relations};

fn line_around(src: &str, range: &std::ops::Range<usize>) -> String {
    let (s, e) = (range.start.min(src.len()), range.end.min(src.len()));
    let start = src.get(..s).and_then(|h| h.rfind('\n')).map_or(0, |i| i + 1);
    let end = src.get(e..).and_then(|t| t.find('\n')).map_or(src.len(), |i| e + i);
    src.get(start..end).unwrap_or_default().trim().to_string()
}

#[derive(Debug, Default, Clone)]
pub struct CrossLinks {
    links: Vec<(NotePath, Backlink)>,
    relations: Relations,
}

impl CrossLinks {
    pub fn build(main: &Index, extra: &Index) -> Self {
        let mut links = Vec::new();
        let mut add = |from: &NoteRecord, src: Option<&str>, own: &Index, other: &Index| {
            let mut seen = HashSet::new();
            for link in from.links.iter().filter(|l| l.is_internal() && !l.target.is_empty()) {
                if own.resolve(&link.target, Some(&from.path)).is_some() {
                    continue;
                }
                let Some(to) = other.resolve(&link.target, Some(&from.path)) else { continue };
                if to == from.path || !seen.insert((to.clone(), link.range.start)) {
                    continue;
                }
                let context = src.map_or_else(|| link.display.clone(), |s| line_around(s, &link.range));
                links.push((to, Backlink { from: from.path.clone(), link: std::sync::Arc::clone(link), context }));
            }
        };
        let mut notes_with_unresolved_links: Vec<&NotePath> = main.graph().unresolved().into_iter().flat_map(|(_, f)| f.iter()).collect();
        notes_with_unresolved_links.sort();
        notes_with_unresolved_links.dedup();
        for p in notes_with_unresolved_links {
            if let Some(r) = main.get(p) {
                add(r, main.source(p), main, extra);
            }
        }
        for r in extra.records() {
            add(r, extra.source(&r.path), extra, main);
        }
        let typed = links.iter().filter_map(|(to, b)| Some((b.from.clone(), b.link.field.clone()?, to.clone()))).collect();
        let relations = Relations::merged(&[main.relations(), extra.relations()], typed, main.link_config());
        Self { links, relations }
    }

    pub const fn len(&self) -> usize {
        self.links.len()
    }

    pub const fn is_empty(&self) -> bool {
        self.links.is_empty()
    }
}

#[derive(Clone, Copy)]
pub struct Joined<'a> {
    main: &'a Index,
    extra: Option<(&'a Index, &'a CrossLinks)>,
}

impl<'a> Joined<'a> {
    pub const fn main_only(main: &'a Index) -> Self {
        Self { main, extra: None }
    }

    pub const fn new(main: &'a Index, extra: &'a Index, cross: &'a CrossLinks) -> Self {
        Self { main, extra: Some((extra, cross)) }
    }

    pub const fn main(&self) -> &'a Index {
        self.main
    }

    pub fn extra(&self) -> Option<&'a Index> {
        self.extra.map(|(e, _)| e)
    }

    pub fn is_extra(&self, p: &NotePath) -> bool {
        self.extra().is_some_and(|e| e.get(p).is_some())
    }

    pub fn relations(&self) -> &'a Relations {
        self.extra.map_or_else(|| self.main.relations(), |(_, c)| &c.relations)
    }

    pub fn link_config(&self) -> &'a LinkConfig {
        self.main.link_config()
    }

    pub fn records(&self) -> impl Iterator<Item = &'a NoteRecord> + Clone + use<'a> {
        self.main.records().chain(self.extra().into_iter().flat_map(Index::records))
    }

    pub fn len(&self) -> usize {
        self.main.len() + self.extra().map_or(0, Index::len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, p: &NotePath) -> Option<&'a NoteRecord> {
        self.main.get(p).or_else(|| self.extra()?.get(p))
    }

    pub fn source(&self, p: &NotePath) -> Option<&'a str> {
        self.main.source(p).or_else(|| self.extra()?.source(p))
    }

    pub fn modified(&self, p: &NotePath) -> Option<i64> {
        self.main.modified(p).or_else(|| self.extra()?.modified(p))
    }

    pub fn paths(&self) -> Vec<NotePath> {
        let mut v = self.main.paths();
        if let Some(e) = self.extra() {
            v.extend(e.paths());
            v.sort();
        }
        v
    }

    pub fn resolve(&self, target: &str, from: Option<&NotePath>) -> Option<NotePath> {
        let Some(extra) = self.extra() else { return self.main.resolve(target, from) };
        let (first, second) = if from.is_some_and(|f| extra.get(f).is_some()) { (extra, self.main) } else { (self.main, extra) };
        first.resolve(target, from).or_else(|| second.resolve(target, from))
    }

    pub fn tasks(&self, include_done: bool) -> Vec<(NotePath, Task)> {
        let mut v = self.main.tasks(include_done);
        if let Some(e) = self.extra() {
            v.extend(e.tasks(include_done));
            v.sort_by(|a, b| a.1.done.cmp(&b.1.done).then_with(|| a.0.cmp(&b.0)).then(a.1.offset.cmp(&b.1.offset)));
        }
        v
    }

    pub fn backlinks(&self, p: &NotePath) -> Vec<Backlink> {
        let mut v = self.main.backlinks(p).to_vec();
        if let Some((e, cross)) = self.extra {
            v.extend_from_slice(e.backlinks(p));
            v.extend(cross.links.iter().filter(|(to, _)| to == p).map(|(_, b)| b.clone()));
        }
        v
    }

    pub fn outgoing(&self, p: &NotePath) -> Vec<NotePath> {
        let mut v = self.main.graph().outgoing(p).to_vec();
        if let Some((e, cross)) = self.extra {
            v.extend_from_slice(e.graph().outgoing(p));
            for (to, b) in &cross.links {
                if b.from == *p && !v.contains(to) {
                    v.push(to.clone());
                }
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(files: &[(&str, &str)]) -> Index {
        let mut ix = Index::new();
        for (p, s) in files {
            ix.insert_record(NoteRecord::from_source(NotePath::new(*p), s), (*s).to_string());
        }
        ix.refresh();
        ix
    }

    #[test]
    fn links_across_the_two_sides_resolve() {
        let main = index(&[("Plain.md", "# Plain\nSee [[Day]].\n- [ ] plain task\n"), ("Other.md", "# Other\n[[Plain]]\n")]);
        let extra =
            index(&[("Journal/Day.md", "# Day\nBack to [[Plain]] and [[Old]].\n- [ ] locked task\n"), ("Journal/Old.md", "# Old\n")]);
        let cross = CrossLinks::build(&main, &extra);
        assert_eq!(cross.len(), 2);
        let j = Joined::new(&main, &extra, &cross);
        let from = |v: Vec<Backlink>| {
            let mut f: Vec<String> = v.into_iter().map(|b| b.from.as_str().to_string()).collect();
            f.sort();
            f
        };
        assert_eq!(from(j.backlinks(&NotePath::new("Plain.md"))), ["Journal/Day.md", "Other.md"]);
        assert_eq!(from(j.backlinks(&NotePath::new("Journal/Day.md"))), ["Plain.md"]);
        assert_eq!(j.backlinks(&NotePath::new("Journal/Day.md"))[0].context, "See [[Day]].");
        assert_eq!(from(j.backlinks(&NotePath::new("Journal/Old.md"))), ["Journal/Day.md"]);
        let mut out = j.outgoing(&NotePath::new("Journal/Day.md"));
        out.sort();
        assert_eq!(out, [NotePath::new("Journal/Old.md"), NotePath::new("Plain.md")]);
        assert_eq!(j.outgoing(&NotePath::new("Plain.md")), [NotePath::new("Journal/Day.md")]);
        assert_eq!(j.tasks(false).len(), 2);
        assert_eq!(j.len(), 4);
        assert_eq!(j.paths().len(), 4);
        assert!(j.is_extra(&NotePath::new("Journal/Old.md")) && !j.is_extra(&NotePath::new("Plain.md")));
        assert_eq!(j.resolve("Day", None), Some(NotePath::new("Journal/Day.md")));
        let vault_index_alone = Joined::main_only(&main);
        assert!(vault_index_alone.backlinks(&NotePath::new("Plain.md")).iter().all(|b| !b.from.as_str().starts_with("Journal/")));
        assert_eq!(vault_index_alone.tasks(false).len(), 1);
        assert!(vault_index_alone.get(&NotePath::new("Journal/Day.md")).is_none());
    }

    #[test]
    fn typed_links_and_the_hierarchy_cross_the_two_sides() {
        let p = |s: &str| NotePath::new(s);
        let main = index(&[("Plain.md", "---\nup: \"[[Day]]\"\n---\n# Plain\n"), ("Own.md", "---\nup: \"[[Plain]]\"\n---\n# Own\n")]);
        let extra = index(&[("Journal/Day.md", "# Day\nsupports:: [[Plain]]\n"), ("Journal/Kid.md", "---\nup: \"[[Day]]\"\n---\n# Kid\n")]);
        let cross = CrossLinks::build(&main, &extra);
        let j = Joined::new(&main, &extra, &cross);
        let r = j.relations();
        assert_eq!(r.parents(&p("Plain.md")), [&p("Journal/Day.md")]);
        let mut kids: Vec<&NotePath> = r.children(&p("Journal/Day.md"));
        kids.sort();
        assert_eq!(kids, [&p("Journal/Kid.md"), &p("Plain.md")]);
        assert_eq!(r.incoming(&p("Plain.md")).iter().filter(|e| e.field == "supports").count(), 1);
        assert_eq!(r.trails(&p("Own.md"), 3, 10), [vec![p("Journal/Day.md"), p("Plain.md"), p("Own.md")]]);
        assert_eq!(r.siblings(&p("Plain.md")), [p("Journal/Kid.md")]);
        let vault_index_alone = Joined::main_only(&main);
        assert_eq!(vault_index_alone.relations().parents(&p("Plain.md")), Vec::<&NotePath>::new());
        assert!(
            vault_index_alone.relations().trails(&p("Own.md"), 3, 10).iter().all(|t| t.iter().all(|q| !q.as_str().starts_with("Journal/")))
        );
    }
}
