// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use quire_vault::NotePath;

use crate::Keep;
use crate::actor::IndexService;
use crate::chunk::parts_under;
use crate::emphasis::name_match;
use crate::fulltext::{DocId, Query, snippet};
use crate::index::Index;
use crate::plan::{Group, Plan};
use crate::scope::ScopeRead;
use crate::semantic::SemanticIndex;
use crate::tokenize::fold_str;
use crate::words::each_index_token;

const RRF_K: f32 = 60.0;
pub(crate) const MEANING_THRESHOLD: f32 = 0.2;
const KEYWORD_NOTES_PER_HIT: usize = 3;
const MIN_KEYWORD_NOTES: usize = 20;
const PASSAGE_CANDIDATES: usize = 80;
const SNIPPET_WIDTH: usize = 160;
const NAMED_PART: f32 = 0.5;
pub(crate) const MIN_TERMS_FOR_PARTIAL_MATCHES: usize = 3;
const TERM_SATURATION: f32 = 1.2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchKind {
    #[default]
    Notes,
    Attachments,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchFilters {
    pub folder: Option<String>,
    pub tags: Vec<String>,
    pub where_: Option<String>,
    pub modified_after: Option<i64>,
    pub modified_before: Option<i64>,
    pub kind: SearchKind,
}

impl SearchFilters {
    pub fn validate(&self) -> Result<(), String> {
        match &self.where_ {
            Some(w) if !w.trim().is_empty() => crate::views::parse_where(w).map(drop),
            _ => Ok(()),
        }
    }

    const fn notes_only(&self) -> bool {
        !self.tags.is_empty() || self.where_.is_some() || self.modified_after.is_some() || self.modified_before.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SectionHit {
    pub path: NotePath,
    pub heading: Option<String>,
    pub lines: (u32, u32),
    pub snippet: String,
    pub score: f32,
    pub by_meaning: bool,
    pub partial: bool,
    pub page: Option<u32>,
}

impl SectionHit {
    pub fn place(&self) -> String {
        match self.page {
            Some(p) => format!("{} p. {p}", self.path.file_name()),
            None => self.path.to_string(),
        }
    }
}

struct Candidate {
    path: NotePath,
    heading: Option<String>,
    range: Range<usize>,
    score: f32,
    keyword: bool,
    partial: bool,
}

fn order_with_partial_hits_after_full_ones(hits: &mut Vec<Candidate>) {
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)).then(a.range.start.cmp(&b.range.start)));
    let Some(last_full) = hits.iter().rposition(|c| c.keyword && !c.partial) else { return };
    let (early, rest): (Vec<Candidate>, Vec<Candidate>) = hits.drain(..=last_full).partition(|c| !c.partial);
    let tail = std::mem::take(hits);
    *hits = early.into_iter().chain(rest).chain(tail).collect();
}

fn folder_ok(path: &NotePath, folder: Option<&str>) -> bool {
    folder.is_none_or(|f| {
        let p = path.as_str().to_lowercase();
        p.strip_prefix(f).is_some_and(|rest| rest.starts_with('/'))
    })
}

fn trimmed(src: &str, range: &Range<usize>) -> Range<usize> {
    let body = &src[range.clone()];
    let keep = body.trim_end().len();
    range.start..range.start + keep
}

impl Index {
    fn allowed(&self, f: &SearchFilters, keep: Keep<'_>) -> Option<HashSet<NotePath>> {
        let folder = f.folder.as_deref().map(|x| x.trim_matches('/').to_lowercase()).filter(|x| !x.is_empty());
        let where_rows: Option<HashSet<NotePath>> = match f.where_.as_deref().map(str::trim).filter(|w| !w.is_empty()) {
            None => None,
            Some(w) => {
                let Ok(spec) = crate::views::parse_where(w) else { return Some(HashSet::new()) };
                let today = quire_base::dates::today_ymd();
                Some(crate::views::run_over(&spec, self, &today, None, keep).rows.into_iter().map(|r| r.path).collect())
            }
        };
        if folder.is_none() && f.tags.is_empty() && where_rows.is_none() && f.modified_after.is_none() && f.modified_before.is_none() {
            return None;
        }
        Some(
            self.records()
                .filter(|r| folder_ok(&r.path, folder.as_deref()))
                .filter(|r| f.tags.iter().all(|t| r.has_tag(t)))
                .filter(|r| where_rows.as_ref().is_none_or(|w| w.contains(&r.path)))
                .filter(|r| {
                    let m = self.modified(&r.path).unwrap_or(0);
                    f.modified_after.is_none_or(|a| m >= a) && f.modified_before.is_none_or(|b| m <= b)
                })
                .map(|r| r.path.clone())
                .collect(),
        )
    }

    fn keyword_parts(
        &self,
        q: &Query,
        plan: &Plan,
        allowed: Option<&HashSet<NotePath>>,
        keep: Keep<'_>,
        limit: usize,
        scope: ScopeRead<'_>,
    ) -> Vec<Candidate> {
        let ft = &self.fulltext;
        let wanted = (limit * KEYWORD_NOTES_PER_HIT).max(MIN_KEYWORD_NOTES);
        let accept = |id: DocId| {
            let Some(p) = ft.path_of(id) else { return false };
            let Some(rec) = self.get(p) else { return false };
            allowed.is_none_or(|a| a.contains(p))
                && q.tags.iter().all(|t| rec.has_tag(t))
                && (q.phrases.is_empty() || {
                    let folded = fold_str(&self.plain_of(rec));
                    q.phrases.iter().all(|ph| folded.contains(ph.as_str()))
                })
                && keep(p)
        };
        let named =
            |v: Vec<(DocId, f32)>| v.into_iter().filter_map(|(id, score)| Some((ft.path_of(id)?.clone(), score))).collect::<Vec<_>>();
        let notes = named(crate::fulltext::best(
            self.emphasise(ft, plan, ft.rank_all_words(plan, scope.notes())),
            wanted,
            |a, b| ft.by_rank(*a, *b),
            |(id, _)| accept(*id),
        ));
        let found = notes.len();
        let mut out = self.parts_of(notes, plan, false);
        let words = plan.required().count();
        if q.phrases.is_empty() && found < limit && words >= MIN_TERMS_FOR_PARTIAL_MATCHES {
            let had: HashSet<NotePath> = out.iter().map(|c| c.path.clone()).collect();
            let more = named(crate::fulltext::best(
                self.emphasise(ft, plan, ft.rank_some_words(plan)),
                wanted,
                |a, b| ft.by_rank(*a, *b),
                |(id, _)| accept(*id) && ft.path_of(*id).is_some_and(|p| !had.contains(p)),
            ));
            out.extend(self.parts_of(more, plan, true));
        }
        out
    }

    fn parts_of(&self, notes: Vec<(NotePath, f32)>, plan: &Plan, partial: bool) -> Vec<Candidate> {
        let top = notes.first().map_or(1.0, |n| n.1.max(1e-6));
        let groups: Vec<&Group> = plan.required().collect();
        let idfs: Vec<f32> = plan.required().map(|g| g.idf.max(0.1)).collect();
        let total: f32 = idfs.iter().sum();
        let mut groups_of: HashMap<&str, Vec<(usize, f32)>> = HashMap::new();
        for (i, group) in plan.required().enumerate() {
            for v in &group.variants {
                groups_of.entry(&v.term).or_default().push((i, v.weight));
            }
        }
        let mut used = vec![0.0f32; idfs.len()];
        let mut out = Vec::new();
        for (path, note_score) in notes {
            let (Some(rec), Some(src)) = (self.get(&path), self.source(&path)) else { continue };
            let prior = note_score / top;
            let mut first_part: Option<Candidate> = None;
            let mut some_part_matches = false;
            for part in parts_under(src, &rec.headings) {
                let range = trimmed(src, &part.range);
                if range.is_empty() {
                    continue;
                }
                used.fill(0.0);
                let mut count = |t: &str| {
                    for &(group, weight) in groups_of.get(t).into_iter().flatten() {
                        used[group] += weight;
                    }
                };
                each_index_token(part.heading.as_deref().unwrap_or_default(), &mut count);
                each_index_token(&src[range.clone()], &mut count);
                let covered: f32 = idfs.iter().zip(&used).map(|(w, n)| w * n / (n + TERM_SATURATION)).sum();
                let coverage = if total > 0.0 { covered / total } else { 0.0 };
                let named = part.heading.as_deref().map_or(0.0, |h| name_match(&groups, h));
                let cand = Candidate {
                    path: path.clone(),
                    heading: part.heading,
                    range,
                    score: prior * (0.3 + coverage + NAMED_PART * named * named),
                    keyword: true,
                    partial,
                };
                if coverage > 0.0 {
                    some_part_matches = true;
                    out.push(cand);
                } else if first_part.is_none() {
                    first_part = Some(cand);
                }
            }
            if !some_part_matches && let Some(c) = first_part {
                out.push(c);
            }
        }
        out.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)).then(a.range.start.cmp(&b.range.start)));
        out
    }

    pub fn search_sections(&self, semantic: Option<&SemanticIndex>, query: &str, filters: &SearchFilters, limit: usize) -> Vec<SectionHit> {
        self.search_sections_where(semantic, query, filters, limit, &|_| true)
    }

    pub fn search_sections_where(
        &self,
        semantic: Option<&SemanticIndex>,
        query: &str,
        filters: &SearchFilters,
        limit: usize,
        keep: Keep<'_>,
    ) -> Vec<SectionHit> {
        self.search_sections_with(semantic, query, filters, limit, keep, ScopeRead::Full)
    }

    pub fn search_sections_in(
        &self,
        semantic: Option<&SemanticIndex>,
        query: &str,
        filters: &SearchFilters,
        limit: usize,
        scope: ScopeRead<'_>,
    ) -> Vec<SectionHit> {
        self.search_sections_with_allowed_model(semantic.filter(|_| scope.meaning()), query, filters, limit, scope)
    }

    pub(crate) fn search_sections_with_allowed_model(
        &self,
        semantic: Option<&SemanticIndex>,
        query: &str,
        filters: &SearchFilters,
        limit: usize,
        scope: ScopeRead<'_>,
    ) -> Vec<SectionHit> {
        let keep = |p: &NotePath| if self.contains(p) { scope.has_note(self, p) } else { scope.has_file(p) };
        self.search_sections_with(semantic, query, filters, limit, &keep, scope)
    }

    fn search_sections_with(
        &self,
        semantic: Option<&SemanticIndex>,
        query: &str,
        filters: &SearchFilters,
        limit: usize,
        keep: Keep<'_>,
        scope: ScopeRead<'_>,
    ) -> Vec<SectionHit> {
        let q = Query::parse(query);
        if q.is_empty() || limit == 0 {
            return Vec::new();
        }
        let allowed = self.allowed(filters, keep);
        let plan = self.fulltext.plan(&q, scope.notes());
        let mut fused: HashMap<(NotePath, usize), Candidate> = HashMap::new();
        if filters.kind != SearchKind::Attachments {
            for (rank, c) in self.keyword_parts(&q, &plan, allowed.as_ref(), keep, limit, scope).into_iter().enumerate() {
                let score = 1.0 / (RRF_K + rank as f32 + 1.0);
                fused.insert((c.path.clone(), c.range.start), Candidate { score, ..c });
            }
            if q.phrases.is_empty()
                && let Some(sem) = semantic
            {
                self.meaning_parts(sem, &q, allowed.as_ref(), keep, &mut fused);
            }
        }
        let mut hits: Vec<Candidate> = fused.into_values().collect();
        order_with_partial_hits_after_full_ones(&mut hits);
        hits.truncate(limit);
        let terms = plan.highlights();
        let mut out: Vec<SectionHit> = hits
            .into_iter()
            .filter_map(|c| {
                let src = self.source(&c.path)?;
                let plain = quire_markdown::prose(&src[c.range.clone()]);
                let (snip, _) = snippet(plain.trim(), &terms, SNIPPET_WIDTH);
                Some(SectionHit {
                    lines: self.lines_of(&c.path, &c.range),
                    heading: c.heading,
                    snippet: snip,
                    score: c.score,
                    by_meaning: !c.keyword,
                    partial: c.partial,
                    page: None,
                    path: c.path,
                })
            })
            .collect();
        if filters.kind != SearchKind::Notes && !filters.notes_only() {
            out = self.merge_pages(out, &q, filters, limit, keep, scope);
        }
        out
    }

    fn meaning_parts(
        &self,
        sem: &SemanticIndex,
        q: &Query,
        allowed: Option<&HashSet<NotePath>>,
        keep: Keep<'_>,
        fused: &mut HashMap<(NotePath, usize), Candidate>,
    ) {
        let text: String = q.terms.iter().chain(q.prefix.iter()).cloned().collect::<Vec<_>>().join(" ");
        let mut rank = 0usize;
        for (ci, sim) in sem.search_where(&text, PASSAGE_CANDIDATES, keep) {
            let Some(c) = sem.passage(ci) else { continue };
            let Some(rec) = self.get(&c.path) else { continue };
            let Some(src) = self.source(&c.path) else { continue };
            if allowed.is_some_and(|a| !a.contains(&c.path)) || !q.tags.iter().all(|t| rec.has_tag(t)) {
                continue;
            }
            let Some(text) = sem.passage_text(ci, self) else { continue };
            let folded = fold_str(&text);
            if q.exclude.iter().any(|x| folded.contains(x.as_str())) {
                continue;
            }
            if c.range.end > src.len() || !src.is_char_boundary(c.range.start) || !src.is_char_boundary(c.range.end) {
                continue;
            }
            let score = sem.fusion_weight() * sim.clamp(0.0, 1.0) / (RRF_K + rank as f32 + 1.0);
            rank += 1;
            match fused.get_mut(&(c.path.clone(), c.range.start)) {
                Some(hit) => hit.score += score,
                None if sim >= MEANING_THRESHOLD => {
                    let range = trimmed(src, &c.range);
                    fused.insert(
                        (c.path.clone(), c.range.start),
                        Candidate {
                            path: c.path.clone(),
                            heading: c.heading.as_deref().map(str::to_string),
                            range,
                            score,
                            keyword: false,
                            partial: false,
                        },
                    );
                }
                None => {}
            }
        }
    }

    fn merge_pages(
        &self,
        notes: Vec<SectionHit>,
        q: &Query,
        filters: &SearchFilters,
        limit: usize,
        keep: Keep<'_>,
        scope: ScopeRead<'_>,
    ) -> Vec<SectionHit> {
        let folder = filters.folder.as_deref().map(|x| x.trim_matches('/').to_lowercase()).filter(|x| !x.is_empty());
        let at = &self.attachment_text;
        let plan = at.plan(q, scope.pages());
        let ranked: Vec<(&str, usize, f32)> = at
            .rank_all_words(&plan, scope.pages())
            .into_iter()
            .filter_map(|(id, score)| {
                let (path, page) = at.path_of(id)?.as_str().rsplit_once("#page=")?;
                Some((path, page.parse().ok()?, score))
            })
            .collect();
        let pages = crate::fulltext::best(
            ranked,
            limit,
            |a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(b.0)).then(a.1.cmp(&b.1)),
            |(path, _, score)| {
                let path = NotePath::new(*path);
                *score > 0.0 && folder_ok(&path, folder.as_deref()) && keep(&path)
            },
        )
        .into_iter()
        .map(|(path, page, score)| (NotePath::new(path), page, score));
        let terms = plan.highlights();
        let page_hits = pages.into_iter().filter_map(|(path, page, _)| {
            let text = self.attachment(&path)?.pages.get(page - 1)?;
            let (snip, _) = snippet(text.trim(), &terms, SNIPPET_WIDTH);
            let n = u32::try_from(page).unwrap_or(u32::MAX);
            Some(SectionHit {
                path,
                heading: Some(format!("Page {n}")),
                lines: (n, n),
                snippet: snip,
                score: 0.0,
                by_meaning: false,
                partial: false,
                page: Some(n),
            })
        });
        let mut all: Vec<SectionHit> = notes
            .into_iter()
            .enumerate()
            .chain(page_hits.enumerate())
            .map(|(rank, mut h)| {
                h.score = 1.0 / (RRF_K + rank as f32 + 1.0) + if h.page.is_some() { 0.0 } else { 1e-6 };
                h
            })
            .collect();
        all.sort_by(|a, b| b.score.total_cmp(&a.score));
        all.truncate(limit);
        all
    }
}

impl crate::actor::Scoped<'_> {
    pub fn search_sections(&self, query: &str, filters: &SearchFilters, limit: usize) -> Vec<SectionHit> {
        self.index().search_sections_with_allowed_model(self.semantic(), query, filters, limit, self.scope())
    }
}

impl IndexService {
    pub fn search_sections(&self, query: &str, filters: &SearchFilters, limit: usize) -> Vec<SectionHit> {
        self.search_sections_where(query, filters, limit, &|_| true)
    }

    pub fn search_sections_where(&self, query: &str, filters: &SearchFilters, limit: usize, keep: Keep<'_>) -> Vec<SectionHit> {
        let sem = self.semantic();
        self.read().search_sections_where(sem.as_deref(), query, filters, limit, keep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attach::{AttachmentKind, AttachmentText, TextSource};

    fn svc(notes: &[(&str, &str)]) -> IndexService {
        let svc = IndexService::spawn();
        svc.load(quire_vault::Vault::in_memory(notes));
        svc.flush_semantic();
        svc
    }

    const ROPES: &[(&str, &str)] = &[
        ("Rope Notes.md", "# Rope Notes\n\nRopes make undo cheap because unchanged subtrees are shared between versions.\n"),
        ("Editors.md", "# Editors\n\nZed and Helix store text in ropes; VS Code uses a piece table.\n"),
        ("Bread.md", "# Bread\n\nSourdough needs a slow rise and a hot oven.\n"),
    ];

    fn keyword_hits(hits: &[SectionHit]) -> Vec<(String, bool)> {
        hits.iter().filter(|h| !h.by_meaning).map(|h| (h.path.to_string(), h.partial)).collect()
    }

    #[test]
    fn notes_with_every_word_come_first_and_unmarked() {
        let s = svc(ROPES);
        s.set_meaning(false);
        let f = SearchFilters::default();
        assert_eq!(keyword_hits(&s.search_sections("ropes undo cheap ", &f, 1)), [("Rope Notes.md".into(), false)]);
        assert_eq!(
            keyword_hits(&s.search_sections("ropes undo cheap ", &f, 10)),
            [("Rope Notes.md".into(), false)],
            "one common word is not enough"
        );
        assert_eq!(s.search_sections("undo oven ", &f, 10), [], "two words: no partial matches");
    }

    #[test]
    fn a_question_with_no_note_of_every_word_finds_partial_matches() {
        let s = svc(ROPES);
        s.set_meaning(false);
        let f = SearchFilters::default();
        let q = "why does a rope make undo so cheap in vim?";
        assert_eq!(s.read().search(q, 10)[0].path.as_str(), "Rope Notes.md");
        let hits = keyword_hits(&s.search_sections(q, &f, 10));
        assert_eq!(hits.first(), Some(&("Rope Notes.md".into(), true)), "{hits:?}");
        assert!(hits.iter().all(|(p, partial)| *partial && p != "Bread.md"), "{hits:?}");
        assert_eq!(keyword_hits(&s.search_sections("why does a rope make undo so cheap in vim -subtrees", &f, 10)), []);
        assert_eq!(s.search_sections("\"cheap rope\" undo versions", &f, 10), [], "a phrase asks for exact wording");
    }

    #[test]
    fn a_partial_hit_found_by_meaning_too_stays_below_full_ones() {
        let cand = |path: &str, score: f32, keyword: bool, partial: bool| Candidate {
            path: NotePath::new(path),
            heading: None,
            range: 0..1,
            score,
            keyword,
            partial,
        };
        let mut hits = vec![
            cand("Partial.md", 1.0 / 62.0 + 0.9 / 61.0, true, true),
            cand("Meaning.md", 1.5 / 61.0, false, false),
            cand("Full.md", 1.0 / 61.0, true, false),
            cand("Partial 2.md", 1.0 / 64.0, true, true),
            cand("Meaning 2.md", 0.5 / 63.0, false, false),
        ];
        order_with_partial_hits_after_full_ones(&mut hits);
        let order: Vec<&str> = hits.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(
            order,
            ["Meaning.md", "Full.md", "Partial.md", "Partial 2.md", "Meaning 2.md"],
            "hits by meaning alone keep their place"
        );
        let s = svc(&[
            ROPES[0],
            ROPES[1],
            ("Undo.md", "# Undo\n\nUndo is cheap when old versions share their unchanged parts; cheap undo, shared versions.\n"),
        ]);
        let hits = s.search_sections("ropes undo cheap versions", &SearchFilters::default(), 10);
        let first_partial = hits.iter().position(|h| h.partial).unwrap_or(hits.len());
        assert!(hits[first_partial..].iter().all(|h| h.partial || h.by_meaning), "{hits:?}");
    }

    #[test]
    fn partial_matches_through_a_view_ignore_hidden_notes() {
        let mut all: Vec<(String, String)> = ROPES.iter().map(|(p, t)| ((*p).to_string(), (*t).to_string())).collect();
        for i in 0..8 {
            all.push((format!("Private/p{i}.md"), "# Secret\n\nundo undo cheap cheap secretzq\n".into()));
        }
        let refs: Vec<(&str, &str)> = all.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
        let full = svc(&refs);
        let mine = svc(ROPES);
        mine.set_meaning(false);
        let f = SearchFilters::default();
        let sc = full.scoped([7; 32], crate::scope::visible(|p: &NotePath, _: &[String]| !p.as_str().starts_with("Private/")));
        assert!(sc.semantic().is_none());
        let shape = |v: Vec<SectionHit>| -> Vec<String> {
            v.iter().map(|h| format!("{} {} {} {:?}", h.path, h.partial, h.score.to_bits(), h.lines)).collect()
        };
        for q in ["why does a rope make undo so cheap?", "cheap undo secretzq ropes", "ropes undo cheap "] {
            let got = shape(sc.search_sections(q, &f, 10));
            assert!(got.iter().all(|h| !h.starts_with("Private/")), "{q}: {got:?}");
            assert_eq!(got, shape(mine.search_sections(q, &f, 10)), "{q}");
        }
    }

    #[test]
    fn notes_the_caller_may_not_see_take_no_places() {
        let s = svc(&[("A.md", "# A\n\nrocket rocket rocket\n"), ("B.md", "# B\n\nrocket\n"), ("C.md", "# C\n\nrocket fuel\n")]);
        let all = s.search_sections("rocket", &SearchFilters::default(), 1);
        assert_eq!(all.len(), 1);
        let top = all[0].path.clone();
        let keep = |p: &NotePath| *p != top;
        let kept = s.search_sections_where("rocket", &SearchFilters::default(), 1, &keep);
        assert!(kept.len() == 1 && kept[0].path != top, "{kept:?}");
        let words = s.read().search_where("rocket", 1, &keep);
        assert!(words.len() == 1 && words[0].path != top);
        let hybrid = s.hybrid_search_where("rocket", 1, &keep);
        assert!(hybrid.len() == 1 && hybrid[0].path != top);
    }

    #[test]
    fn the_where_filter_sees_only_what_keep_accepts() {
        let s = svc(&[("Ideas.md", "---\nsalary: 50\n---\n# Ideas\n\npay\n"), ("HR/Bob.md", "---\nsalary: 900\n---\n# Bob\n\npay\n")]);
        let keep = |p: &NotePath| !p.as_str().starts_with("HR/");
        let paths = |w: &str| -> Vec<String> {
            let f = SearchFilters { where_: Some(w.to_string()), ..SearchFilters::default() };
            s.search_sections_where("pay", &f, 10, &keep).into_iter().map(|h| h.path.to_string()).collect()
        };
        assert_eq!(paths("salary > 10"), ["Ideas.md"]);
        let injected = SearchFilters { where_: Some("salary > 10\nsort: path\nlimit: 1".into()), ..SearchFilters::default() };
        assert!(injected.validate().is_err());
        assert_eq!(paths("salary > 10\nsort: path\nlimit: 1"), Vec::<String>::new());
    }

    #[test]
    fn hits_are_the_matching_section_with_lines() {
        let s = svc(&[(
            "Rope Notes.md",
            "# Rope Notes\nIntro about data structures.\n\n## Undo\nRopes make undo cheap because subtrees are shared.\n\n## Lines\nEach node stores line counts.\n",
        )]);
        let hits = s.search_sections("undo subtrees", &SearchFilters::default(), 5);
        assert_eq!(hits[0].heading.as_deref(), Some("Undo"));
        assert_eq!(hits[0].lines, (4, 5));
        assert!(hits[0].snippet.contains("subtrees"), "{:?}", hits[0]);
        assert!(!hits[0].by_meaning);
        let hits = s.search_sections("line counts", &SearchFilters::default(), 5);
        assert_eq!((hits[0].heading.as_deref(), hits[0].lines), (Some("Lines"), (7, 8)));
        assert_eq!(s.search_sections("", &SearchFilters::default(), 5), []);
    }

    #[test]
    fn filters_by_folder_tag_where_and_time() {
        let s = svc(&[
            ("Projects/Rope.md", "---\nstatus: active\nauthor:\n  name: Ada\n---\n# Rope\nropes make undo cheap #cs\n"),
            ("Projects/Old.md", "---\nstatus: done\n---\n# Old\nropes from before\n"),
            ("Other/Rope two.md", "# Rope two\nropes everywhere\n"),
        ]);
        let paths = |f: &SearchFilters| -> Vec<String> {
            let mut v: Vec<String> = s.search_sections("ropes", f, 10).into_iter().map(|h| h.path.to_string()).collect();
            v.sort();
            v.dedup();
            v
        };
        assert_eq!(paths(&SearchFilters::default()).len(), 3);
        let f = SearchFilters { folder: Some("projects/".into()), ..Default::default() };
        assert_eq!(paths(&f), ["Projects/Old.md", "Projects/Rope.md"]);
        let f = SearchFilters { tags: vec!["cs".into()], ..Default::default() };
        assert_eq!(paths(&f), ["Projects/Rope.md"]);
        let f = SearchFilters { where_: Some("status != done".into()), ..Default::default() };
        assert_eq!(paths(&f), ["Other/Rope two.md", "Projects/Rope.md"]);
        let f = SearchFilters { where_: Some("author.name = Ada".into()), ..Default::default() };
        assert_eq!(paths(&f), ["Projects/Rope.md"]);
        let bad = SearchFilters { where_: Some("status ~~ x".into()), ..Default::default() };
        assert!(bad.validate().is_err());
        assert_eq!(paths(&bad), Vec::<String>::new());
        assert!(f.validate().is_ok());
        let p = NotePath::new("Projects/Old.md");
        s.handle().write().unwrap().set_modified(&p, 1_000);
        let f = SearchFilters { modified_before: Some(2_000), ..Default::default() };
        assert_eq!(paths(&f), ["Projects/Old.md"]);
        let f = SearchFilters { modified_after: Some(2_000), ..Default::default() };
        assert_eq!(paths(&f).len(), 2);
        let f = SearchFilters { kind: SearchKind::Attachments, ..Default::default() };
        assert_eq!(paths(&f), Vec::<String>::new());
    }

    #[test]
    fn attachment_pages_are_searched_when_asked() {
        let s = svc(&[("Notes.md", "# Notes\nropes are trees\n")]);
        s.upsert_attachment(AttachmentText {
            path: NotePath::new("papers/Ropes.pdf"),
            kind: AttachmentKind::Pdf,
            pages: vec!["Introduction to strings.".into(), "Ropes: an alternative to strings, by Boehm.".into()],
            source_hash: "ab".into(),
            by: TextSource::Embedded,
        });
        s.flush();
        let only = SearchFilters { kind: SearchKind::Attachments, ..Default::default() };
        let hits = s.search_sections("boehm", &only, 5);
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].path.as_str(), hits[0].page, hits[0].heading.as_deref()), ("papers/Ropes.pdf", Some(2), Some("Page 2")));
        assert!(s.search_sections("boehm", &SearchFilters::default(), 5).is_empty(), "notes only by default");
        let all = SearchFilters { kind: SearchKind::All, ..Default::default() };
        let hits = s.search_sections("ropes", &all, 5);
        assert_eq!(hits.len(), 3, "the note, page 2, and page 1 by the file's name");
        assert_eq!(hits[0].path.as_str(), "Notes.md", "notes win ties");
        assert!(hits.iter().any(|h| h.page == Some(2)));
        let tagged = SearchFilters { kind: SearchKind::All, tags: vec!["x".into()], ..Default::default() };
        assert_eq!(s.search_sections("boehm", &tagged, 5), []);
        s.remove_attachment(NotePath::new("papers/Ropes.pdf"));
        s.flush();
        assert_eq!(s.search_sections("boehm", &only, 5), []);
    }

    #[test]
    fn hidden_attachment_pages_are_not_ranked() {
        let s = svc(&[("Notes.md", "# Notes\nsalary notes\n")]);
        for p in ["Private/salary.pdf", "papers/salary.pdf"] {
            s.upsert_attachment(AttachmentText {
                path: NotePath::new(p),
                kind: AttachmentKind::Pdf,
                pages: vec!["confidential salary review".into()],
                source_hash: "ab".into(),
                by: TextSource::Embedded,
            });
        }
        s.flush();
        let keep = |p: &NotePath| !p.as_str().starts_with("Private/");
        for kind in [SearchKind::Attachments, SearchKind::All] {
            let f = SearchFilters { kind, ..Default::default() };
            let hits = s.search_sections_where("salary", &f, 1 + usize::from(kind == SearchKind::All), &keep);
            assert!(hits.iter().all(|h| keep(&h.path)), "{kind:?}: {hits:?}");
            assert!(hits.iter().any(|h| h.path.as_str() == "papers/salary.pdf"), "{kind:?}: {hits:?}");
        }
    }

    #[test]
    #[ignore = "a benchmark: `cargo test -p quire-index --release -- --ignored section_search_speed --nocapture`, at most 15 ms (docs/design/0.9.md §9)"]
    fn section_search_speed() {
        let words = ["rope", "tree", "undo", "buffer", "editor", "café", "line", "node", "piece", "table", "gap", "cursor"];
        let notes: Vec<(String, String)> = (0..2_000)
            .map(|i| {
                let body = (0..12).fold(String::new(), |mut b, j| {
                    use std::fmt::Write as _;
                    let _ = write!(
                        b,
                        "## Part {j}\n{} {} {} and more text about {}.\n\n",
                        words[(i + j) % 12],
                        words[(i * 7 + j) % 12],
                        words[(i * 3 + j * 5) % 12],
                        words[j % 12]
                    );
                    b
                });
                (format!("Folder {}/Note {i}.md", i % 20), format!("# Note {i}\n{body}"))
            })
            .collect();
        let files: Vec<(&str, &str)> = notes.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
        let s = svc(&files);
        let mut times = Vec::new();
        for q in ["rope undo", "cafe", "editor buffer", "gap cursor", "piece table", "line node"] {
            for _ in 0..5 {
                let t = std::time::Instant::now();
                let hits = s.search_sections(q, &SearchFilters::default(), 10);
                times.push(t.elapsed());
                assert!(!hits.is_empty(), "{hits:?}");
            }
        }
        times.sort();
        eprintln!("section search, 2,000 notes: p50 {:?}, p95 {:?}", times[times.len() / 2], times[times.len() * 95 / 100]);
        let ix = s.read();
        let t = std::time::Instant::now();
        for q in ["rope undo", "cafe", "editor buffer", "gap cursor", "piece table", "line node"] {
            let _ = ix.search_sections(None, q, &SearchFilters::default(), 10);
        }
        eprintln!("keywords only: {:?} per query", t.elapsed() / 6);
        let sem = s.semantic().unwrap();
        let t = std::time::Instant::now();
        for q in ["rope undo", "cafe", "editor buffer", "gap cursor", "piece table", "line node"] {
            let _ = sem.search(q, 80);
        }
        eprintln!("semantic search alone ({} passages): {:?} per query", sem.len(), t.elapsed() / 6);
        let t = std::time::Instant::now();
        for q in ["rope undo", "cafe", "editor buffer", "gap cursor", "piece table", "line node"] {
            let _ = ix.search(q, 10);
        }
        eprintln!("note search (BM25): {:?} per query", t.elapsed() / 6);
    }

    #[test]
    fn meaning_hits_fill_in() {
        let s = svc(&[
            ("Cars.md", "# Cars\nThe car engine needs oil. A vehicle with a strong engine drives fast on the road."),
            ("Autos.md", "# Autos\nMy automobile is a vehicle with a loud engine; the road trip was long."),
            ("Bread.md", "# Bread\nSourdough bread needs flour, water and a slow rise in a warm oven."),
            ("Baking.md", "# Baking\nBaking cakes needs flour, sugar and an oven at the right heat."),
            ("Trucks.md", "# Trucks\nA truck is a heavy vehicle; its diesel engine hauls loads by road."),
        ]);
        let hits = s.search_sections("automobile", &SearchFilters::default(), 5);
        assert_eq!(hits[0].path.as_str(), "Autos.md");
        assert!(!hits[0].by_meaning);
        assert!(hits.iter().any(|h| h.by_meaning), "{hits:#?}");
        assert!(hits.iter().all(|h| h.path.as_str() != "Bread.md"));
    }

    #[test]
    fn a_view_that_hides_a_note_finds_nothing_by_meaning() {
        let s = svc(&[
            ("Cars.md", "# Cars\nThe car engine needs oil. A vehicle with a strong engine drives fast on the road."),
            ("Autos.md", "# Autos\nMy automobile is a vehicle with a loud engine; the road trip was long."),
            ("Bread.md", "# Bread\nSourdough bread needs flour, water and a slow rise in a warm oven."),
            ("Baking.md", "# Baking\nBaking cakes needs flour, sugar and an oven at the right heat."),
            ("Trucks.md", "# Trucks\nA truck is a heavy vehicle; its diesel engine hauls loads by road."),
        ]);
        assert!(s.semantic().is_some());
        let f = SearchFilters::default();
        let everything = s.scoped([1; 32], crate::scope::visible(|_: &NotePath, _: &[String]| true));
        assert!(everything.search_sections("automobile", &f, 5).iter().any(|h| h.by_meaning));
        drop(everything);
        let no_bread = s.scoped([2; 32], crate::scope::visible(|p: &NotePath, _: &[String]| p.as_str() != "Bread.md"));
        let hits = no_bread.search_sections("automobile", &f, 5);
        assert_eq!(hits[0].path.as_str(), "Autos.md");
        assert!(hits.iter().all(|h| !h.by_meaning), "{hits:#?}");
        assert_eq!(hits, no_bread.index().search_sections_in(None, "automobile", &f, 5, no_bread.scope()));
    }
}
