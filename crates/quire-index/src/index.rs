// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock};

use quire_markdown::Task;
use quire_vault::NotePath;

use crate::attach::AttachmentText;
use crate::fulltext::{DocId, FullText, Query, SearchHit, snippet};
use crate::fuzzy::{QuickOpenHit, misspelled, quick_open};
use crate::graph::{Backlink, LinkGraph};
use crate::record::NoteRecord;
use crate::terms::{TermCounts, TermId};

const SNIPPET_WIDTH: usize = 140;

#[derive(Debug, Default)]
pub struct Index {
    records: HashMap<NotePath, NoteRecord>,
    sources: HashMap<NotePath, OnceLock<String>>,
    source_loader: Option<SourceLoader>,
    pub(crate) fulltext: FullText,
    graph: LinkGraph,
    line_starts: HashMap<NotePath, Box<[u32]>>,
    modified: HashMap<NotePath, i64>,
    attachments: HashMap<NotePath, AttachmentText>,
    pub(crate) attachment_text: FullText,
    link_config: crate::relations::LinkConfig,
    build: Build,
}

#[derive(Debug)]
struct Build(u64);

impl Default for Build {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

#[derive(Clone)]
pub(crate) struct SourceLoader(pub(crate) Arc<LoadText>);

pub(crate) type LoadText = dyn Fn(&NotePath) -> Option<String> + Send + Sync;

impl std::fmt::Debug for SourceLoader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SourceLoader")
    }
}

fn source_in<'a>(sources: &'a HashMap<NotePath, OnceLock<String>>, source_loader: Option<&SourceLoader>, p: &NotePath) -> Option<&'a str> {
    let cell = sources.get(p)?;
    if let Some(s) = cell.get() {
        return Some(s);
    }
    let text = (source_loader?.0)(p)?;
    Some(cell.get_or_init(|| text))
}

pub(crate) fn line_starts(src: &str) -> Box<[u32]> {
    std::iter::once(0).chain(src.match_indices('\n').map(|(i, _)| u32::try_from(i + 1).unwrap_or(u32::MAX))).collect()
}

pub(crate) fn page_key(path: &NotePath, page: usize) -> NotePath {
    NotePath::new(format!("{path}#page={}", page + 1))
}

impl Index {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn build(&self) -> u64 {
        self.build.0
    }

    pub fn upsert(&mut self, path: NotePath, src: &str) {
        let rec = NoteRecord::from_source(path, src);
        let patch = self.graph_patchable(&rec);
        let path = rec.path.clone();
        self.insert_record(rec, src.to_string());
        if patch {
            self.patch_graph(&[path], &[]);
        } else {
            self.refresh();
        }
    }

    pub fn graph_patchable(&self, rec: &NoteRecord) -> bool {
        match self.records.get(&rec.path) {
            Some(old) => old.name == rec.name && old.aliases == rec.aliases,
            None => self.graph.can_add(rec),
        }
    }

    pub fn graph_removable(&self, path: &NotePath) -> bool {
        self.records.get(path).is_some_and(|r| self.graph.can_remove(r))
    }

    pub fn patch_graph(&mut self, changed: &[NotePath], removed: &[NoteRecord]) {
        let (sources, source_loader) = (&self.sources, self.source_loader.as_ref());
        let recs: Vec<&NoteRecord> = changed.iter().filter_map(|p| self.records.get(p)).collect();
        self.graph.patch(&recs, removed, self.records.values(), &|p| source_in(sources, source_loader, p), &self.link_config);
    }

    pub fn contains(&self, p: &NotePath) -> bool {
        self.records.contains_key(p)
    }

    pub fn insert_record(&mut self, mut rec: NoteRecord, src: String) {
        self.fulltext.upsert(&rec);
        rec.search_terms = (Vec::new(), 0.0);
        let content = std::mem::take(&mut rec.content);
        rec.terms = TermCounts::of(content.iter().map(|(t, n)| (self.fulltext.intern(t), *n)).collect());
        self.line_starts.insert(rec.path.clone(), line_starts(&src));
        self.sources.insert(rec.path.clone(), OnceLock::from(src));
        self.records.insert(rec.path.clone(), rec);
    }

    pub(crate) fn insert_stored(&mut self, stored: crate::codec::Stored, map: &[TermId], src: Option<String>) {
        let crate::codec::Stored { mut rec, content, bm25, len } = stored;
        let tf: Vec<(TermId, f32)> = bm25.into_iter().map(|(t, f)| (map[t as usize], f)).collect();
        self.fulltext.upsert_ids(&rec.path, &tf, len);
        rec.terms = TermCounts::of(content.into_iter().map(|(t, n)| (map[t as usize], n)).collect());
        if let Some(src) = src {
            self.line_starts.insert(rec.path.clone(), line_starts(&src));
            self.sources.insert(rec.path.clone(), OnceLock::from(src));
        } else {
            self.line_starts.remove(&rec.path);
            self.sources.insert(rec.path.clone(), OnceLock::new());
        }
        self.records.insert(rec.path.clone(), rec);
    }

    pub(crate) fn set_source_loader(&mut self, loader: Option<SourceLoader>) {
        self.source_loader = loader;
    }

    pub(crate) fn fill_sources(&mut self, texts: Vec<(NotePath, String, Box<[u32]>)>) {
        for (p, text, starts) in texts {
            let Some(cell) = self.sources.get(&p) else { continue };
            if cell.get().is_none() {
                drop(cell.set(text));
            }
            if cell.get().is_some() && !self.line_starts.contains_key(&p) {
                self.line_starts.insert(p, starts);
            }
        }
    }

    pub(crate) fn intern_all(&mut self, table: &[&str]) -> Vec<TermId> {
        table.iter().map(|t| self.fulltext.intern(t)).collect()
    }

    pub fn remove(&mut self, path: &NotePath) {
        let patch = self.graph_removable(path).then(|| self.records.get(path).cloned()).flatten();
        self.remove_no_refresh(path);
        match patch {
            Some(old) => self.patch_graph(&[], &[old]),
            None => self.refresh(),
        }
        self.end_batch();
    }

    pub fn end_batch(&mut self) {
        self.fulltext.end_batch();
        self.attachment_text.end_batch();
    }

    pub(crate) fn recount(&mut self) {
        self.fulltext.recount_len();
        self.attachment_text.recount_len();
    }

    pub const fn fulltext(&self) -> &FullText {
        &self.fulltext
    }

    pub const fn attachment_fulltext(&self) -> &FullText {
        &self.attachment_text
    }

    pub fn term(&self, id: TermId) -> &str {
        self.fulltext.term(id)
    }

    pub fn term_id(&self, term: &str) -> Option<TermId> {
        self.fulltext.term_id(term)
    }

    pub fn doc_id(&self, path: &NotePath) -> Option<DocId> {
        self.fulltext.doc_id(path)
    }

    pub fn remove_no_refresh(&mut self, path: &NotePath) {
        self.records.remove(path);
        self.sources.remove(path);
        self.line_starts.remove(path);
        self.modified.remove(path);
        self.fulltext.remove(path);
    }

    pub fn modified(&self, p: &NotePath) -> Option<i64> {
        self.modified.get(p).copied()
    }

    pub fn set_modified(&mut self, p: &NotePath, ms: i64) {
        self.modified.insert(p.clone(), ms);
    }

    pub fn line_of(&self, p: &NotePath, byte: usize) -> u32 {
        let owned;
        let starts = if let Some(s) = self.line_starts.get(p) {
            s
        } else {
            let Some(src) = self.source(p) else { return 1 };
            owned = line_starts(src);
            &owned
        };
        let b = u32::try_from(byte).unwrap_or(u32::MAX);
        u32::try_from(starts.partition_point(|s| *s <= b)).unwrap_or(u32::MAX).max(1)
    }

    pub fn lines_of(&self, p: &NotePath, range: &std::ops::Range<usize>) -> (u32, u32) {
        let first = self.line_of(p, range.start);
        let last_byte = if range.end > range.start { range.end - 1 } else { range.start };
        let last = self.line_of(p, last_byte);
        let ends_on_newline = self.source(p).is_some_and(|s| s.as_bytes().get(last_byte) == Some(&b'\n'));
        (first, if ends_on_newline && last > first { last - 1 } else { last }.max(first))
    }

    pub fn refresh(&mut self) {
        self.graph = self.build_graph();
    }

    pub fn build_graph(&self) -> LinkGraph {
        let (sources, source_loader) = (&self.sources, self.source_loader.as_ref());
        LinkGraph::build(self.records.values(), &|p| source_in(sources, source_loader, p), &self.link_config)
    }

    pub fn install_graph(&mut self, graph: LinkGraph) {
        self.graph = graph;
    }

    pub const fn link_config(&self) -> &crate::relations::LinkConfig {
        &self.link_config
    }

    pub fn set_link_config(&mut self, cfg: crate::relations::LinkConfig) {
        if cfg != self.link_config {
            self.link_config = cfg;
            self.refresh();
        }
    }

    pub(crate) fn set_link_config_without_refresh(&mut self, cfg: crate::relations::LinkConfig) {
        self.link_config = cfg;
    }

    pub fn relations(&self) -> &crate::relations::Relations {
        self.graph.relations()
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn get(&self, p: &NotePath) -> Option<&NoteRecord> {
        self.records.get(p)
    }

    pub fn source(&self, p: &NotePath) -> Option<&str> {
        source_in(&self.sources, self.source_loader.as_ref(), p)
    }

    pub fn plain(&self, p: &NotePath) -> Option<String> {
        self.get(p).map(|rec| self.plain_of(rec))
    }

    pub fn plain_start(&self, p: &NotePath, at_least: usize) -> String {
        self.get(p).map_or_default(|rec| rec.plain.start(self.source(p).unwrap_or_default(), at_least))
    }

    pub(crate) fn plain_of(&self, rec: &NoteRecord) -> String {
        rec.plain.text(self.source(&rec.path).unwrap_or_default())
    }

    pub fn upsert_attachment(&mut self, text: AttachmentText) {
        self.remove_attachment(&text.path);
        let name = text.path.stem().to_string();
        for (i, page) in text.pages.iter().enumerate() {
            let title = if i == 0 { name.as_str() } else { "" };
            let (terms, len) = crate::fulltext::search_terms(page, title, title, &[], &[]);
            self.attachment_text.upsert_terms(&page_key(&text.path, i), &terms, len);
        }
        self.attachments.insert(text.path.clone(), text);
    }

    pub fn has_attachments(&self) -> bool {
        !self.attachments.is_empty()
    }

    pub fn remove_attachment(&mut self, path: &NotePath) {
        if let Some(old) = self.attachments.remove(path) {
            for i in 0..old.pages.len() {
                self.attachment_text.remove(&page_key(path, i));
            }
        }
    }

    pub fn attachment(&self, path: &NotePath) -> Option<&AttachmentText> {
        self.attachments.get(path)
    }

    pub fn attachments(&self) -> impl Iterator<Item = &AttachmentText> {
        self.attachments.values()
    }

    pub fn records(&self) -> impl Iterator<Item = &NoteRecord> + Clone {
        self.records.values()
    }

    pub fn paths(&self) -> Vec<NotePath> {
        let mut v: Vec<_> = self.records.keys().cloned().collect();
        v.sort();
        v
    }

    pub fn graph(&self) -> &LinkGraph {
        &self.graph
    }

    pub fn resolve(&self, target: &str, from: Option<&NotePath>) -> Option<NotePath> {
        self.graph.resolver.resolve(target, from)
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        self.search_where(query, limit, &|_| true)
    }

    pub fn search_where(&self, query: &str, limit: usize, keep: crate::Keep<'_>) -> Vec<SearchHit> {
        self.search_ranked(query, limit, None, keep)
    }

    pub(crate) fn search_ranked(
        &self,
        query: &str,
        limit: usize,
        stats: Option<&crate::scope::DocStats>,
        keep: crate::Keep<'_>,
    ) -> Vec<SearchHit> {
        let q = Query::parse(query);
        if q.is_empty() {
            return Vec::new();
        }
        let ft = &self.fulltext;
        let plan = ft.plan(&q, stats);
        let terms = plan.highlights();
        let mut accept = |(id, _): &(DocId, f32)| {
            let Some(path) = ft.path_of(*id) else { return false };
            let Some(rec) = self.records.get(path) else { return false };
            q.tags.iter().all(|t| rec.has_tag(t))
                && (q.phrases.is_empty() || {
                    let folded = crate::tokenize::fold_str(&self.plain_of(rec));
                    q.phrases.iter().all(|ph| folded.contains(ph.as_str()))
                })
                && keep(path)
        };
        let mut shown = crate::fulltext::best(
            self.emphasise(ft, &plan, ft.rank_all_words(&plan, stats)),
            limit,
            |a, b| ft.by_rank(*a, *b),
            &mut accept,
        );
        if shown.is_empty() && q.phrases.is_empty() && plan.required().count() >= crate::sections::MIN_TERMS_FOR_PARTIAL_MATCHES {
            shown =
                crate::fulltext::best(self.emphasise(ft, &plan, ft.rank_some_words(&plan)), limit, |a, b| ft.by_rank(*a, *b), &mut accept);
        }
        shown
            .into_iter()
            .filter_map(|(id, score)| {
                let path = ft.path_of(id)?.clone();
                let rec = self.records.get(&path)?;
                let (snippet, highlights) = snippet(&self.plain_of(rec), &terms, SNIPPET_WIDTH);
                Some(SearchHit { path, title: rec.title.clone(), score, snippet, highlights })
            })
            .collect()
    }

    pub fn idf(&self, term: &str) -> Option<f32> {
        let idf = self.fulltext.term_idf(term);
        self.fulltext.has_term(term).then_some(idf)
    }

    pub fn quick_open(&self, query: &str, limit: usize) -> Vec<QuickOpenHit> {
        let hits = quick_open(self.records.values(), query, limit);
        if hits.is_empty() { misspelled(self.records.values(), query, limit) } else { hits }
    }

    pub fn backlinks(&self, p: &NotePath) -> &[Backlink] {
        self.graph.backlinks(p)
    }

    pub fn tags(&self) -> Vec<(String, usize)> {
        let mut counts: BTreeMap<String, std::collections::HashSet<&NotePath>> = BTreeMap::new();
        #[expect(clippy::iter_over_hash_type, reason = "counts into a BTreeMap")]
        for rec in self.records.values() {
            for tag in &rec.tags {
                let lower = tag.to_lowercase();
                let mut acc = String::new();
                for (i, part) in lower.split('/').enumerate() {
                    if i > 0 {
                        acc.push('/');
                    }
                    acc.push_str(part);
                    counts.entry(acc.clone()).or_default().insert(&rec.path);
                }
            }
        }
        let mut out: Vec<(String, usize)> = counts.into_iter().map(|(k, v)| (k, v.len())).collect();
        out.sort_by(|a, b| a.0.split('/').cmp(b.0.split('/')));
        out
    }

    pub fn notes_with_tag(&self, tag: &str) -> Vec<NotePath> {
        let mut v: Vec<_> = self.records.values().filter(|r| r.has_tag(tag)).map(|r| r.path.clone()).collect();
        v.sort();
        v
    }

    pub fn tasks(&self, include_done: bool) -> Vec<(NotePath, Task)> {
        let mut v: Vec<_> = self
            .records
            .values()
            .flat_map(|r| r.tasks.iter().filter(|t| include_done || !t.done).map(|t| (r.path.clone(), t.clone())))
            .collect();
        v.sort_by(|a, b| a.1.done.cmp(&b.1.done).then_with(|| a.0.cmp(&b.0)).then(a.1.offset.cmp(&b.1.offset)));
        v
    }

    pub fn orphans(&self) -> Vec<NotePath> {
        let mut v: Vec<_> = self.records.keys().filter(|p| self.graph.is_orphan(p)).cloned().collect();
        v.sort();
        v
    }

    pub fn total_words(&self) -> usize {
        self.records.values().map(|r| r.stats.words).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> Index {
        let mut ix = Index::new();
        for (p, s) in [
            ("Rope Notes.md", "# Rope Notes\nA rope is a balanced tree of strings. Great for editors. #cs/data-structures\n"),
            ("Editors.md", "# Editors\nZed uses a rope. Helix too. See [[Rope Notes]] and [[Missing Note]].\n- [ ] try GPUI\n"),
            ("Cooking.md", "# Cooking\nA rope of dough? No: bread. #food\n- [x] bake\n"),
            ("Lonely.md", "nothing links here"),
        ] {
            ix.insert_record(NoteRecord::from_source(NotePath::new(p), s), s.to_string());
        }
        ix.refresh();
        ix
    }

    fn graph_text(ix: &Index) -> String {
        let mut out = Vec::new();
        let mut paths = ix.paths();
        paths.push(NotePath::new("Nowhere.md"));
        for p in &paths {
            let mut o: Vec<String> = ix.graph().outgoing(p).iter().map(ToString::to_string).collect();
            o.sort();
            let backlinks_in_list_order: Vec<String> =
                ix.backlinks(p).iter().map(|b| format!("{} {:?} {:?} {}", b.from, b.link.range, b.link.field, b.context)).collect();
            let relations_in_list_order: Vec<String> = ix.relations().of(p).iter().map(|e| format!("{e:?}")).collect();
            let incoming_in_list_order: Vec<String> = ix.relations().incoming(p).iter().map(|e| format!("{e:?}")).collect();
            out.push(format!(
                "{p}\n out {o:?}\n back {backlinks_in_list_order:?}\n rel {relations_in_list_order:?}\n in {incoming_in_list_order:?}"
            ));
        }
        let mut u: Vec<String> = ix
            .graph()
            .unresolved()
            .iter()
            .map(|(t, v)| {
                let v: Vec<&str> = v.iter().map(NotePath::as_str).collect();
                format!("{t} {v:?}")
            })
            .collect();
        u.sort();
        out.push(format!("unresolved {u:?}"));
        out.push(format!("fields {:?} hier {}", ix.relations().fields(), ix.relations().has_hierarchy()));
        out.push(ix.graph().tables_text());
        out.join("\n")
    }

    #[test]
    fn patched_graph_equals_a_rebuild() {
        use std::fmt::Write as _;
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % n as u64).expect("small")
        };
        let names_apart_by_more_than_case = ["A", "B", "C", "D", "x.y", "x", "Deep/E", "Deep/F", "Ünï", "Index", "Plan"];
        let note = |next: &mut dyn FnMut(usize) -> usize, me: usize| -> String {
            let mut s = String::new();
            match me {
                9 => s.push_str("---\nBC-tag-note-tag: '#topic'\n---\n"),
                10 => s.push_str("---\nBC-list-note-field: down\nBC-list-note-neighbour-field: next\n---\n"),
                _ if next(3) == 0 => s.push_str("---\naliases: [Alias"),
                _ => {}
            }
            if s.ends_with("Alias") {
                let _ = writeln!(s, "{me}]\nup: \"[[{}]]\"\n---", names_apart_by_more_than_case[next(names_apart_by_more_than_case.len())]);
            }
            for _ in 0..next(8) {
                match next(9) {
                    0 => {
                        let _ = writeln!(s, "see [[{}]] here", names_apart_by_more_than_case[next(names_apart_by_more_than_case.len())]);
                    }
                    1 => {
                        let _ = writeln!(s, "up:: [[{}]]", names_apart_by_more_than_case[next(names_apart_by_more_than_case.len())]);
                    }
                    2 => {
                        let _ = writeln!(
                            s,
                            "- [[{}]]\n  - child [[{}]]",
                            names_apart_by_more_than_case[next(names_apart_by_more_than_case.len())],
                            names_apart_by_more_than_case[next(names_apart_by_more_than_case.len())]
                        );
                    }
                    3 => s.push_str("#topic and #topic/sub\n"),
                    4 => s.push_str("[[Missing]] and [[Gone|shown]] and ![[pic.png]]\n"),
                    5 => s.push_str("[[unï]] [[Alias3]] [[#Heading]]\n"),
                    6 => {
                        let _ = writeln!(s, "supports:: [[{}]]", names_apart_by_more_than_case[next(names_apart_by_more_than_case.len())]);
                    }
                    _ => s.push_str("plain words\n"),
                }
            }
            s
        };
        let cfg = crate::relations::LinkConfig {
            dendron: crate::relations::Dendron { enabled: true, ..Default::default() },
            ..crate::relations::LinkConfig::default()
        };
        let mut ix = Index::new();
        ix.set_link_config_without_refresh(cfg);
        let mut texts: Vec<String> = Vec::new();
        for (i, n) in names_apart_by_more_than_case.iter().enumerate() {
            let t = note(&mut next, i);
            ix.insert_record(NoteRecord::from_source(NotePath::new(format!("{n}.md")), &t), t.clone());
            texts.push(t);
        }
        ix.refresh();
        let mut patched = 0;
        for round in 0..400 {
            let i = next(names_apart_by_more_than_case.len());
            let path = NotePath::new(format!("{}.md", names_apart_by_more_than_case[i]));
            let same_lines_moved = next(2) == 0;
            let t = if same_lines_moved { format!("{}\n{}", "x".repeat(next(5)), texts[i]) } else { note(&mut next, i) };
            if ix.graph_patchable(&NoteRecord::from_source(path.clone(), &t)) {
                patched += 1;
            }
            ix.upsert(path, &t);
            texts[i] = t;
            let mut fresh = Index::new();
            fresh.set_link_config_without_refresh(ix.link_config().clone());
            for p in ix.paths() {
                let src = ix.source(&p).expect("indexed").to_string();
                fresh.insert_record(NoteRecord::from_source(p, &src), src);
            }
            fresh.refresh();
            assert_eq!(graph_text(&ix), graph_text(&fresh), "round {round}");
        }
        assert!(patched > 200, "most edits patch the graph ({patched})");
    }

    #[test]
    fn added_and_removed_notes_patch_the_graph_as_a_rebuild() {
        for seed in [0x2545_f491_4f6c_dd1d_u64, 0x9e37_79b9_7f4a_7c15, 0xdead_beef_cafe_f00d] {
            added_and_removed_round(seed);
        }
    }

    #[test]
    fn batched_adds_and_removes_through_the_worker_equal_a_rebuild() {
        let mut seed = 0x0123_4567_89ab_cdef_u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % n as u64).expect("small")
        };
        let paths = ["A", "B", "Deep/A", "deep/b", "Ünï", "Uni", "Day 1", "Day 2", "Day 3", "Inbox/C1", "Inbox/C2", "Gone"];
        let texts =
            ["see [[A]]", "up:: [[Gone]]", "see [[Uni]] and [[Missing]]", "---\naliases: [Alias1]\n---\nplain", "plain words", "[[Day 1]]"];
        let svc = crate::IndexService::spawn();
        svc.load(quire_vault::Vault::in_memory(&[("A.md", "see [[B]]"), ("B.md", "plain")]));
        svc.flush();
        let same = |svc: &crate::IndexService, round: &str| {
            let ix = svc.read();
            let mut fresh = Index::new();
            for p in ix.paths() {
                let src = ix.source(&p).expect("indexed").to_string();
                fresh.insert_record(NoteRecord::from_source(p, &src), src);
            }
            fresh.refresh();
            assert_eq!(graph_text(&ix), graph_text(&fresh), "{round}");
        };
        svc.upsert(NotePath::new("X2/Same.md"), "see [[Same]]".into());
        svc.upsert(NotePath::new("X1/Same.md"), "see [[Same]] and [[Uni]]".into());
        svc.upsert(NotePath::new("Uni.md"), "[[Ünï]]".into());
        svc.upsert(NotePath::new("Ünï.md"), "[[Uni]]".into());
        svc.flush();
        same(&svc, "one name twice in a batch");
        for round in 0..150 {
            for _ in 0..=next(4) {
                let path = NotePath::new(format!("{}.md", paths[next(paths.len())]));
                if next(3) == 0 {
                    svc.remove(path);
                } else {
                    svc.upsert(path, texts[next(texts.len())].to_string());
                }
            }
            svc.flush();
            same(&svc, &format!("round {round}"));
        }
    }

    fn added_and_removed_round(seed: u64) {
        use std::fmt::Write as _;
        let mut seed = seed;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % n as u64).expect("small")
        };
        let paths_that_clash_by_name_case_accent_and_folder = [
            "A",
            "B",
            "Deep/A",
            "deep/b",
            "Deep/B",
            "Ünï",
            "Uni",
            "unï",
            "x.y",
            "Day 1",
            "Day 2",
            "Day 3",
            "Day 4",
            "Day 5",
            "Inbox/Capture 1",
            "Inbox/Capture 2",
            "Inbox/Capture 3",
            "Gone",
            "Missing",
            "Note 7",
            "Note 8",
            "Note 9",
        ];
        let targets = ["A", "B", "Deep/A", "deep/b", "Uni", "unï", "x.y", "Missing", "Gone", "Alias1", "alias2", "Note 7", "pic.png"];
        let text = |next: &mut dyn FnMut(usize) -> usize| -> String {
            let mut s = String::new();
            if next(4) == 0 {
                let _ = writeln!(s, "---\naliases: [{}]\n---", ["Alias1", "alias2", "Älias1", "Fresh"][next(4)]);
            }
            for _ in 0..next(4) {
                match next(3) {
                    0 => {
                        let _ = writeln!(s, "see [[{}]]", targets[next(targets.len())]);
                    }
                    1 => {
                        let _ = writeln!(s, "up:: [[{}]]", targets[next(targets.len())]);
                    }
                    _ => s.push_str("plain words\n"),
                }
            }
            s
        };
        let mut ix = Index::new();
        for p in &paths_that_clash_by_name_case_accent_and_folder[..6] {
            let t = text(&mut next);
            ix.insert_record(NoteRecord::from_source(NotePath::new(format!("{p}.md")), &t), t);
        }
        ix.refresh();
        let (mut added, mut removed) = (0, 0);
        for round in 0..600 {
            let path = NotePath::new(format!(
                "{}.md",
                paths_that_clash_by_name_case_accent_and_folder[next(paths_that_clash_by_name_case_accent_and_folder.len())]
            ));
            if ix.contains(&path) && next(2) == 0 {
                if ix.graph_removable(&path) {
                    removed += 1;
                }
                ix.remove(&path);
            } else {
                let t = text(&mut next);
                if !ix.contains(&path) && ix.graph_patchable(&NoteRecord::from_source(path.clone(), &t)) {
                    added += 1;
                }
                ix.upsert(path, &t);
            }
            let mut fresh = Index::new();
            for p in ix.paths() {
                let src = ix.source(&p).expect("indexed").to_string();
                fresh.insert_record(NoteRecord::from_source(p, &src), src);
            }
            fresh.refresh();
            let (g, f) = (graph_text(&ix), graph_text(&fresh));
            if g != f {
                let diff: Vec<String> =
                    g.lines().zip(f.lines()).filter(|(a, b)| a != b).map(|(a, b)| format!("patched: {a}\nrebuilt: {b}")).collect();
                panic!("round {round}:\n{}", diff.join("\n"));
            }
        }
        assert!(added > 30 && removed > 30, "adds and removes patch ({added} added, {removed} removed)");
    }

    #[test]
    fn link_lists_do_not_follow_hash_order() {
        let notes: Vec<(String, String)> = (0..40)
            .map(|i| (format!("N{i:02}.md"), format!("up:: [[Hub]]\nsee [[Hub]] and [[Missing]]\nsupports:: [[N{:02}]]\n", (i + 1) % 40)))
            .chain([("Hub.md".to_string(), "# Hub\n".to_string())])
            .collect();
        let raw = |order: &mut dyn Iterator<Item = &(String, String)>| {
            let mut ix = Index::new();
            for (p, t) in order {
                ix.insert_record(NoteRecord::from_source(NotePath::new(p.as_str()), t), t.clone());
            }
            ix.refresh();
            let hub = NotePath::new("Hub.md");
            let back: Vec<String> = ix.backlinks(&hub).iter().map(|b| format!("{} {:?}", b.from, b.link.range)).collect();
            let incoming: Vec<String> = ix.relations().incoming(&hub).iter().map(|e| format!("{e:?}")).collect();
            let unresolved: Vec<String> = ix.graph().unresolved().iter().map(|(t, v)| format!("{t} {v:?}")).collect();
            format!("{back:?}\n{incoming:?}\n{unresolved:?}")
        };
        let first = raw(&mut notes.iter());
        for _ in 0..5 {
            assert_eq!(raw(&mut notes.iter().rev()), first);
            assert_eq!(raw(&mut notes.iter()), first);
        }
    }

    #[test]
    fn document_ids_are_stable_and_reused_only_after_the_batch() {
        let mut ix = Index::new();
        let (a, b, c, d) = (NotePath::new("Alpha.md"), NotePath::new("Beta.md"), NotePath::new("Gamma.md"), NotePath::new("Delta.md"));
        ix.upsert(a.clone(), "rope tree");
        ix.upsert(b, "rope bread");
        let id_a = ix.doc_id(&a).expect("indexed");
        let names = |ix: &Index, id: DocId| {
            let mut v: Vec<String> = ix.fulltext().doc_terms(id).iter().map(|t| ix.term(t).to_string()).collect();
            v.sort();
            v
        };
        assert_eq!(names(&ix, id_a), ["alpha", "rope", "tree"]);
        assert_eq!(ix.fulltext().doc_len(id_a), Some(4.0), "two words, the name and the title");
        ix.upsert(a.clone(), "rope cable");
        assert_eq!(ix.doc_id(&a), Some(id_a), "an edit keeps the id");
        assert_eq!(names(&ix, id_a), ["alpha", "cable", "rope"]);
        let rec = ix.get(&a).expect("indexed");
        let content: Vec<&str> = rec.terms.iter().map(|(t, _)| ix.term(t)).collect();
        assert!(content.contains(&"cable") && content.contains(&"rope"), "the record's terms are ids of the same interner: {content:?}");
        ix.remove_no_refresh(&a);
        assert_eq!(ix.fulltext().doc_len(id_a), None);
        assert_eq!(ix.fulltext().doc_terms(id_a).iter().next(), None);
        ix.upsert(c.clone(), "rope");
        assert_ne!(ix.doc_id(&c), Some(id_a), "not reused in the batch that removed it");
        ix.end_batch();
        ix.upsert(d.clone(), "rope");
        assert_eq!(ix.doc_id(&d), Some(id_a), "reused after it");
        assert_eq!(ix.fulltext().doc_count(), 3);
        assert!(ix.idf("tree").is_none() && ix.term_id("tree").is_some(), "a word no note uses is not found but keeps its id");
        assert_eq!(ix.search("tree", 5), []);
    }

    #[test]
    fn keyword_index_after_edits_equals_a_rebuild() {
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % n as u64).expect("small")
        };
        let words = ["rope", "ropes", "tree", "bread", "editor", "edit", "café", "cafe", "zebra", "undo", "#tag", "#tag/sub"];
        let mut ix = Index::new();
        let mut live: BTreeMap<NotePath, String> = BTreeMap::new();
        for round in 0..300 {
            let path = NotePath::new(format!("N{}.md", next(12)));
            if next(4) == 0 {
                ix.remove_no_refresh(&path);
                live.remove(&path);
            } else {
                let text: Vec<&str> = (0..next(12)).map(|_| words[next(words.len())]).collect();
                let text = text.join(" ");
                ix.upsert(path.clone(), &text);
                live.insert(path, text);
            }
            if next(3) == 0 {
                ix.end_batch();
            }
            let mut fresh = Index::new();
            for (p, t) in &live {
                fresh.insert_record(NoteRecord::from_source(p.clone(), t), t.clone());
            }
            fresh.refresh();
            for q in ["rope", "ro", "e", "cafe tree", "edit", "#tag", "zebra -undo", "\"rope tree\"", "undo ed"] {
                let got: Vec<(String, u32, String)> =
                    ix.search(q, 50).into_iter().map(|h| (h.path.to_string(), h.score.to_bits(), h.snippet)).collect();
                let want: Vec<(String, u32, String)> =
                    fresh.search(q, 50).into_iter().map(|h| (h.path.to_string(), h.score.to_bits(), h.snippet)).collect();
                assert_eq!(got, want, "round {round}, query {q:?}");
            }
            for p in live.keys() {
                let terms = |ix: &Index| {
                    let rec = ix.get(p).expect("indexed");
                    let mut v: Vec<(String, u32)> = rec.terms.iter().map(|(t, n)| (ix.term(t).to_string(), n)).collect();
                    v.sort();
                    v
                };
                assert_eq!(terms(&ix), terms(&fresh));
            }
            assert_eq!(ix.fulltext().doc_count(), live.len());
            assert_eq!(ix.fulltext().total_len().to_bits(), fresh.fulltext().total_len().to_bits());
        }
    }

    #[test]
    fn bm25_ranks_and_filters() {
        let ix = index();
        let hits = ix.search("rope", 10);
        assert_eq!(hits[0].path.as_str(), "Rope Notes.md");
        assert_eq!(hits.len(), 3);
        assert_eq!(ix.search("rope #food", 10).len(), 1);
        assert_eq!(ix.search("rope -bread", 10).len(), 2);
        assert_eq!(ix.search("\"balanced tree\"", 10).len(), 1);
        assert_eq!(ix.search("edit", 10)[0].path.as_str(), "Editors.md", "the last word is a prefix");
        assert_eq!(ix.search("rope zebra", 10), []);
        assert!(ix.search("#cs", 10).iter().any(|h| h.path.as_str() == "Rope Notes.md"));
    }

    #[test]
    fn nested_tags_form_a_tree() {
        let mut ix = Index::new();
        for (p, s) in [
            ("A.md", "# A\n#proj/web/ui and #proj/web/api\n"),
            ("B.md", "---\ntags: [proj/ios, Proj/Web]\n---\n# B\n"),
            ("C.md", "# C\n#proj-old and #project\n"),
            ("D.md", "# D\nin code `#proj/hidden` is not a tag\n"),
        ] {
            ix.insert_record(NoteRecord::from_source(NotePath::new(p), s), s.to_string());
        }
        ix.refresh();
        let tags = ix.tags();
        let names: Vec<&str> = tags.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(names, ["proj", "proj/ios", "proj/web", "proj/web/api", "proj/web/ui", "proj-old", "project"]);
        let count = |t: &str| tags.iter().find(|(n, _)| n == t).map(|(_, c)| *c);
        assert_eq!((count("proj"), count("proj/web"), count("proj/web/ui"), count("proj/ios")), (Some(2), Some(2), Some(1), Some(1)));
        let paths = |v: Vec<NotePath>| v.iter().map(|p| p.as_str().to_string()).collect::<Vec<_>>();
        assert_eq!(paths(ix.notes_with_tag("proj")), ["A.md", "B.md"], "every descendant, never a lookalike such as #project");
        assert_eq!(paths(ix.notes_with_tag("#proj/web")), ["A.md", "B.md"]);
        assert_eq!(paths(ix.notes_with_tag("proj/web/ui")), ["A.md"]);
        let found = |q: &str| ix.search(q, 10).iter().map(|h| h.path.as_str().to_string()).collect::<Vec<_>>();
        assert_eq!(found("#proj"), ["A.md", "B.md"]);
        assert_eq!(found("#proj/web/api"), ["A.md"]);
        assert_eq!(found("#proj/hidden"), Vec::<String>::new(), "a tag in code is not a tag");
    }

    #[test]
    fn graph_queries() {
        let ix = index();
        let bl = ix.backlinks(&NotePath::new("Rope Notes.md"));
        assert_eq!(bl.len(), 1);
        let g = ix.graph();
        assert_eq!(g.neighbors(&NotePath::new("Rope Notes.md"), 1, crate::graph::Direction::In), [(NotePath::new("Editors.md"), 1)]);
        assert_eq!(g.neighbors(&NotePath::new("Rope Notes.md"), 1, crate::graph::Direction::Out), []);
        assert_eq!(g.neighbors(&NotePath::new("Editors.md"), 3, crate::graph::Direction::Both).len(), 1);
        assert_eq!(ix.line_of(&NotePath::new("Editors.md"), 0), 1);
        assert_eq!(ix.line_of(&NotePath::new("Editors.md"), 12), 2);
        assert_eq!(ix.lines_of(&NotePath::new("Editors.md"), &(0..10)), (1, 1));
        assert_eq!(ix.lines_of(&NotePath::new("Editors.md"), &(0..12)), (1, 2));
        assert_eq!(bl[0].from.as_str(), "Editors.md");
        assert!(bl[0].context.contains("Zed uses a rope"));
        assert_eq!(ix.graph().unresolved()[0].0, "Missing Note");
        assert_eq!(ix.orphans(), vec![NotePath::new("Cooking.md"), NotePath::new("Lonely.md")]);
        let tags = ix.tags();
        assert!(tags.contains(&("cs".into(), 1)) && tags.contains(&("cs/data-structures".into(), 1)));
        assert_eq!(ix.tasks(false).len(), 1);
    }

    #[test]
    fn quick_open_prefers_names() {
        let ix = index();
        let hits = ix.quick_open("rpnt", 5);
        assert_eq!(hits[0].path.as_str(), "Rope Notes.md");
        assert_eq!(ix.quick_open("", 10).len(), 4);
    }

    #[test]
    fn accents_are_optional_everywhere() {
        let mut ix = Index::new();
        for (p, s) in [
            ("Łódź.md", "# Łódź\nA city with a café on every corner. Straße-like streets.\n"),
            ("Trip.md", "# Trip\nWent to [[Lodz]] and met Zoë. See [[łódź]] too.\n"),
            ("Ångström.md", "---\naliases: [Angstrom unit]\n---\nTiny length.\n"),
            ("Units.md", "Measured in [[angstrom unit]] and [[ANGSTRÖM]].\n"),
        ] {
            ix.insert_record(NoteRecord::from_source(NotePath::new(p), s), s.to_string());
        }
        ix.refresh();
        assert_eq!(ix.search("cafe", 5)[0].path.as_str(), "Łódź.md");
        assert_eq!(ix.search("CAFÉ strasse", 5).len(), 1);
        assert_eq!(ix.search("zoe", 5)[0].path.as_str(), "Trip.md");
        assert_eq!(ix.search("\"cafe on every\"", 5).len(), 1);
        let hit = &ix.search("lodz", 5)[0];
        assert!(hit.highlights.iter().any(|r| &hit.snippet[r.clone()] == "Łódź"), "{hit:?}");
        let lodz = NotePath::new("Łódź.md");
        assert_eq!(ix.resolve("Lodz", None), Some(lodz.clone()));
        assert_eq!(ix.backlinks(&lodz).len(), 2);
        assert_eq!(ix.resolve("angstrom", None), Some(NotePath::new("Ångström.md")));
        assert_eq!(ix.backlinks(&NotePath::new("Ångström.md")).len(), 2);
        assert_eq!(ix.graph().unresolved(), []);
        assert_eq!(ix.quick_open("lodz", 3)[0].path, lodz);
        assert_eq!(ix.quick_open("łódź", 3)[0].path, lodz);
    }

    #[test]
    fn removal_cleans_up() {
        let mut ix = index();
        ix.remove(&NotePath::new("Editors.md"));
        assert_eq!(ix.backlinks(&NotePath::new("Rope Notes.md")), []);
        assert_eq!(ix.search("helix", 10).len(), 0);
    }
}
