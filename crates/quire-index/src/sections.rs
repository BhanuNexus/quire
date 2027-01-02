// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Section-level search for agents and the panel (`docs/design/0.9.md` §C.1).
//!
//! A hit is a *part* of a note (a heading's text up to the next heading,
//! split when long; [`crate::chunk::parts`]) with its line range, so a
//! caller can read just that part. Keyword hits rank the parts of the
//! notes BM25 finds by how much of the query each part covers; meaning hits
//! are the semantic index's passages, which share the same boundaries. The
//! two lists are fused by reciprocal rank, as note search does. Attachment
//! pages (PDF text, OCR) are a third list when asked for.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use quire_vault::NotePath;

use crate::Keep;
use crate::actor::IndexService;
use crate::chunk::parts_under;
use crate::fulltext::{DocId, Query, snippet};
use crate::index::Index;
use crate::scope::ScopeRead;
use crate::semantic::SemanticIndex;
use crate::tokenize::{fold_str, tokens};

/// RRF constant, as in note search.
const RRF_K: f32 = 60.0;
/// Minimum cosine for a passage found by meaning alone.
pub(crate) const MEANING_THRESHOLD: f32 = 0.2;
/// Notes whose parts are ranked for keywords, per hit asked for (at least 20).
const KEYWORD_NOTES_PER_HIT: usize = 3;
/// How many distinct words a query needs before notes with only some of
/// them are offered ([`Index::keyword_parts`]): with one or two, "some" is
/// too loose to mean much.
const FALLBACK_TERMS: usize = 3;
/// BM25's term-frequency saturation, used for parts too.
const K1: f32 = 1.2;

/// Which documents to search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchKind {
    #[default]
    Notes,
    Attachments,
    All,
}

/// Narrow a search. Empty fields don't filter.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchFilters {
    /// Folder prefix, e.g. `Projects/` (case-insensitive).
    pub folder: Option<String>,
    /// Every tag must be present (nested tags match their parent).
    pub tags: Vec<String>,
    /// A `quire-view` condition: `status != done and author.name = Ada`.
    pub where_: Option<String>,
    /// Unix ms bounds on the note's last change.
    pub modified_after: Option<i64>,
    pub modified_before: Option<i64>,
    pub kind: SearchKind,
}

impl SearchFilters {
    /// Whether `where_` reads; the message says what's wrong.
    pub fn validate(&self) -> Result<(), String> {
        match &self.where_ {
            Some(w) if !w.trim().is_empty() => crate::views::parse_where(w).map(drop),
            _ => Ok(()),
        }
    }

    /// Filters that only notes have (attachments can't match them).
    const fn notes_only(&self) -> bool {
        !self.tags.is_empty() || self.where_.is_some() || self.modified_after.is_some() || self.modified_before.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SectionHit {
    pub path: NotePath,
    /// The part's heading text, `None` before the first heading. For an
    /// attachment, "Page N".
    pub heading: Option<String>,
    /// 1-based inclusive line range of the part. For an attachment, the page twice.
    pub lines: (u32, u32),
    pub snippet: String,
    pub score: f32,
    pub by_meaning: bool,
    /// Found by keywords that match some of the query's words but not all:
    /// the fallback when too few notes have every word. Ranked below the
    /// hits that have them all.
    pub partial: bool,
    /// 1-based page of an attachment hit (`None` for notes).
    pub page: Option<u32>,
}

impl SectionHit {
    /// Where the hit is, for people: "paper.pdf p. 3" for a page of an
    /// attachment, the note's path otherwise.
    pub fn place(&self) -> String {
        match self.page {
            Some(p) => format!("{} p. {p}", self.path.file_name()),
            None => self.path.to_string(),
        }
    }
}

/// A candidate part while fusing.
struct Cand {
    path: NotePath,
    heading: Option<String>,
    range: Range<usize>,
    score: f32,
    keyword: bool,
    /// Found by some of the query's words, not all ([`Index::keyword_parts`]).
    partial: bool,
}

/// Fused hits in order: by score, best first, then path and place; but a
/// partial keyword hit (even one meaning adds to) never before a hit with
/// every word: those it would pass follow the last such hit, in order.
fn order_hits(hits: &mut Vec<Cand>) {
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)).then(a.range.start.cmp(&b.range.start)));
    let Some(last_full) = hits.iter().rposition(|c| c.keyword && !c.partial) else { return };
    let (early, rest): (Vec<Cand>, Vec<Cand>) = hits.drain(..=last_full).partition(|c| !c.partial);
    let tail = std::mem::take(hits);
    *hits = early.into_iter().chain(rest).chain(tail).collect();
}

fn folder_ok(path: &NotePath, folder: Option<&str>) -> bool {
    folder.is_none_or(|f| {
        let p = path.as_str().to_lowercase();
        p.strip_prefix(f).is_some_and(|rest| rest.starts_with('/'))
    })
}

/// `range` without trailing blank lines and spaces.
fn trimmed(src: &str, range: &Range<usize>) -> Range<usize> {
    let body = &src[range.clone()];
    let keep = body.trim_end().len();
    range.start..range.start + keep
}

impl Index {
    /// Notes that pass the filters (`None`: every note does). The `where`
    /// condition is run over the notes `keep` accepts only.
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

    /// Parts of notes matching `query`'s keywords, best first.
    ///
    /// Notes with every word come first. When fewer than `limit` notes have
    /// them all and the query has [`FALLBACK_TERMS`] or more words (and no
    /// phrase), notes with some of the words follow
    /// (`FullText::rank_any_in`), marked `partial`: an
    /// agent's question rarely has a note with every word.
    fn keyword_parts(
        &self,
        q: &Query,
        allowed: Option<&HashSet<NotePath>>,
        keep: Keep<'_>,
        limit: usize,
        scope: ScopeRead<'_>,
    ) -> Vec<Cand> {
        let ft = &self.fulltext;
        let wanted = (limit * KEYWORD_NOTES_PER_HIT).max(20);
        // The filters, `keep` last (it can be costly: an agent's policy), run on the best only;
        // the others take no places all the same.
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
        let notes = named(crate::fulltext::best(ft.rank_in(q, scope.notes()), wanted, |a, b| ft.by_rank(*a, *b), |(id, _)| accept(*id)));
        let found = notes.len();
        let mut out = self.parts_of(notes, q, scope, false);
        // The prefix (the last word, when the query doesn't end in a space) is a word here.
        let words: HashSet<&str> = q.terms.iter().chain(q.prefix.iter()).map(String::as_str).collect();
        if found < limit && words.len() >= FALLBACK_TERMS && q.phrases.is_empty() {
            let any = Query { terms: q.terms.iter().chain(q.prefix.iter()).cloned().collect(), prefix: None, ..q.clone() };
            let had: HashSet<NotePath> = out.iter().map(|c| c.path.clone()).collect();
            let more = named(crate::fulltext::best(
                ft.rank_any_in(&any, scope.notes()),
                wanted,
                |a, b| ft.by_rank(*a, *b),
                |(id, _)| accept(*id) && ft.path_of(*id).is_some_and(|p| !had.contains(p)),
            ));
            out.extend(self.parts_of(more, &any, scope, true));
        }
        out
    }

    /// The parts of `notes` (ranked, best first) with their keyword scores,
    /// best first: each part that uses one of the query's words, or a note's
    /// first part when only its title or tags match.
    fn parts_of(&self, notes: Vec<(NotePath, f32)>, q: &Query, scope: ScopeRead<'_>, partial: bool) -> Vec<Cand> {
        let top = notes.first().map_or(1.0, |n| n.1.max(1e-6));
        let idf = |t: &str| self.fulltext.term_idf_in(t, scope.notes()).unwrap_or(0.0);
        let weights: Vec<(&str, f32)> = q.terms.iter().map(|t| (t.as_str(), idf(t).max(0.1))).collect();
        let prefix = q.prefix.as_deref().map(|p| (p, idf(p).max(0.5)));
        let total: f32 = weights.iter().map(|w| w.1).sum::<f32>() + prefix.map_or(0.0, |p| p.1);
        let mut out = Vec::new();
        for (path, note_score) in notes {
            let (Some(rec), Some(src)) = (self.get(&path), self.source(&path)) else { continue };
            let prior = note_score / top;
            let mut best_empty: Option<Cand> = None;
            let mut any = false;
            for part in parts_under(src, &rec.headings) {
                let range = trimmed(src, &part.range);
                if range.is_empty() {
                    continue;
                }
                let mut tf: HashMap<String, f32> = HashMap::new();
                for t in tokens(part.heading.as_deref().unwrap_or_default()).chain(tokens(&src[range.clone()])) {
                    *tf.entry(t).or_default() += 1.0;
                }
                let sat = |n: f32| n / (n + K1);
                let mut covered: f32 = weights.iter().map(|(t, w)| w * sat(tf.get(*t).copied().unwrap_or(0.0))).sum();
                if let Some((p, w)) = prefix {
                    let n: f32 = tf.iter().filter(|(t, _)| t.starts_with(p)).map(|(_, n)| n).sum();
                    covered += w * sat(n);
                }
                let coverage = if total > 0.0 { covered / total } else { 0.0 };
                let cand =
                    Cand { path: path.clone(), heading: part.heading, range, score: prior * (0.3 + coverage), keyword: true, partial };
                if coverage > 0.0 {
                    any = true;
                    out.push(cand);
                } else if best_empty.is_none() {
                    best_empty = Some(cand);
                }
            }
            // A note that matches only by its title or tags: its first part.
            if !any && let Some(c) = best_empty {
                out.push(c);
            }
        }
        out.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)).then(a.range.start.cmp(&b.range.start)));
        out
    }

    /// Search by section: keyword parts and meaning passages
    /// fused, then attachment pages when `filters.kind` asks for them.
    pub fn search_sections(&self, semantic: Option<&SemanticIndex>, query: &str, filters: &SearchFilters, limit: usize) -> Vec<SectionHit> {
        self.search_sections_where(semantic, query, filters, limit, &|_| true)
    }

    /// [`Self::search_sections`] over the notes `keep` accepts: the `limit`
    /// best of those, so other notes take no places.
    ///
    /// Not for agents: the ranking's statistics count every note. An agent
    /// searches through its view ([`Self::search_sections_in`]).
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

    /// Search by section through a view (`docs/design/0.14-agent-index.md` §3.7):
    /// what an index holding only the view's notes and pages gives, keyword
    /// scores included. Given a view, a meaning model is used only if the
    /// view holds every note ([`crate::Scoped::search_sections`] applies the
    /// exact rule instead).
    pub fn search_sections_in(
        &self,
        semantic: Option<&SemanticIndex>,
        query: &str,
        filters: &SearchFilters,
        limit: usize,
        scope: ScopeRead<'_>,
    ) -> Vec<SectionHit> {
        self.search_sections_checked(semantic.filter(|_| scope.meaning()), query, filters, limit, scope)
    }

    /// [`Self::search_sections_in`] with `semantic` already allowed for `scope`.
    pub(crate) fn search_sections_checked(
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
        let mut fused: HashMap<(NotePath, usize), Cand> = HashMap::new();
        if filters.kind != SearchKind::Attachments {
            for (rank, c) in self.keyword_parts(&q, allowed.as_ref(), keep, limit, scope).into_iter().enumerate() {
                let score = 1.0 / (RRF_K + rank as f32 + 1.0);
                fused.insert((c.path.clone(), c.range.start), Cand { score, ..c });
            }
            // Phrases ask for exact wording: no meaning hits.
            if q.phrases.is_empty()
                && let Some(sem) = semantic
            {
                self.meaning_parts(sem, &q, allowed.as_ref(), keep, &mut fused);
            }
        }
        let mut hits: Vec<Cand> = fused.into_values().collect();
        order_hits(&mut hits);
        hits.truncate(limit);
        let terms = q.highlight_terms();
        let mut out: Vec<SectionHit> = hits
            .into_iter()
            .filter_map(|c| {
                let src = self.source(&c.path)?;
                let plain = quire_markdown::prose(&src[c.range.clone()]);
                let (snip, _) = snippet(plain.trim(), &terms, 160);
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

    /// Fuse meaning passages into `fused` (best passage per part).
    fn meaning_parts(
        &self,
        sem: &SemanticIndex,
        q: &Query,
        allowed: Option<&HashSet<NotePath>>,
        keep: Keep<'_>,
        fused: &mut HashMap<(NotePath, usize), Cand>,
    ) {
        let text: String = q.terms.iter().chain(q.prefix.iter()).cloned().collect::<Vec<_>>().join(" ");
        let mut rank = 0usize;
        for (ci, sim) in sem.search_where(&text, 80, keep) {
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
            // The index may be a moment behind the note: skip passages past its end.
            if c.range.end > src.len() || !src.is_char_boundary(c.range.start) || !src.is_char_boundary(c.range.end) {
                continue;
            }
            let score = sim.clamp(0.0, 1.0) / (RRF_K + rank as f32 + 1.0);
            rank += 1;
            match fused.get_mut(&(c.path.clone(), c.range.start)) {
                Some(hit) => hit.score += score,
                None if sim >= MEANING_THRESHOLD => {
                    let range = trimmed(src, &c.range);
                    fused.insert(
                        (c.path.clone(), c.range.start),
                        Cand {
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

    /// Attachment pages matching `q`, fused with the note hits by rank.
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
        // (file, page, score), the file borrowed from the index.
        let ranked: Vec<(&str, usize, f32)> = at
            .rank_in(q, scope.pages())
            .into_iter()
            .filter_map(|(id, score)| {
                let (path, page) = at.path_of(id)?.as_str().rsplit_once("#page=")?;
                Some((path, page.parse().ok()?, score))
            })
            .collect();
        // The best pages; `keep` on those only.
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
        let terms = q.highlight_terms();
        let page_hits = pages.into_iter().filter_map(|(path, page, _)| {
            let text = self.attachment(&path)?.pages.get(page - 1)?;
            let (snip, _) = snippet(text.trim(), &terms, 160);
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
    /// [`Index::search_sections_in`] through this view, with the meaning
    /// model only when the view may use it ([`Self::semantic`]).
    pub fn search_sections(&self, query: &str, filters: &SearchFilters, limit: usize) -> Vec<SectionHit> {
        self.index().search_sections_checked(self.semantic(), query, filters, limit, self.scope())
    }
}

impl IndexService {
    /// Search, returning the matching section of each hit.
    pub fn search_sections(&self, query: &str, filters: &SearchFilters, limit: usize) -> Vec<SectionHit> {
        self.search_sections_where(query, filters, limit, &|_| true)
    }

    /// [`Self::search_sections`] over the notes `keep` accepts.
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

    /// A query whose words are all in a note finds it as before, and while
    /// that fills `limit`, nothing else; below `limit`, notes with enough of
    /// the rarer words follow, marked partial (one common word is not enough).
    #[test]
    fn notes_with_every_word_come_first_and_unmarked() {
        let s = svc(ROPES);
        s.set_meaning(false);
        let f = SearchFilters::default();
        assert_eq!(keyword_hits(&s.search_sections("ropes undo cheap ", &f, 1)), [("Rope Notes.md".into(), false)]);
        // "ropes" alone is in two of three notes: Editors.md has too little of the query.
        assert_eq!(keyword_hits(&s.search_sections("ropes undo cheap ", &f, 10)), [("Rope Notes.md".into(), false)]);
        // Two words: no fallback.
        assert_eq!(s.search_sections("undo oven ", &f, 10), []);
    }

    /// A question in plain words has no note with every word; the notes
    /// with its rarer words come back marked partial, best first, and an
    /// exclusion still holds.
    #[test]
    fn a_question_with_no_note_of_every_word_finds_partial_matches() {
        let s = svc(ROPES);
        s.set_meaning(false);
        let f = SearchFilters::default();
        let q = "why does a rope make undo so cheap?";
        assert!(s.read().search(q, 10).is_empty(), "no note has every word");
        let hits = keyword_hits(&s.search_sections(q, &f, 10));
        assert_eq!(hits.first(), Some(&("Rope Notes.md".into(), true)), "{hits:?}");
        assert!(hits.iter().all(|(p, partial)| *partial && p != "Bread.md"), "{hits:?}");
        assert_eq!(keyword_hits(&s.search_sections("why does a rope make undo so cheap -subtrees", &f, 10)), []);
        // A phrase asks for exact wording: no fallback.
        assert_eq!(s.search_sections("\"cheap rope\" undo versions", &f, 10), []);
    }

    /// A partial hit that meaning also finds stays below the hits with every
    /// word, whatever its fused score.
    #[test]
    fn a_partial_hit_found_by_meaning_too_stays_below_full_ones() {
        let cand = |path: &str, score: f32, keyword: bool, partial: bool| Cand {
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
        order_hits(&mut hits);
        let order: Vec<&str> = hits.iter().map(|c| c.path.as_str()).collect();
        // Meaning-only hits keep their place; partial ones wait for the full one.
        assert_eq!(order, ["Meaning.md", "Full.md", "Partial.md", "Partial 2.md", "Meaning 2.md"]);
        // Through a search with meaning on: no partial hit before one with every word.
        let s = svc(&[
            ROPES[0],
            ROPES[1],
            ("Undo.md", "# Undo\n\nUndo is cheap when old versions share their unchanged parts; cheap undo, shared versions.\n"),
        ]);
        let hits = s.search_sections("ropes undo cheap versions", &SearchFilters::default(), 10);
        let first_partial = hits.iter().position(|h| h.partial).unwrap_or(hits.len());
        assert!(hits[first_partial..].iter().all(|h| h.partial || h.by_meaning), "{hits:?}");
    }

    /// Through an agent's view, the fallback is what an index of only the
    /// view's notes gives: hidden notes neither appear nor move the ranking.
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

    /// A note the caller may not see (an agent's deny zone) takes no place
    /// in the results: the next note gets it.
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

    /// The `where` filter runs over the notes `keep` accepts, and a
    /// condition with a line break (an added `limit:`) matches nothing.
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

    /// Attachment pages a caller may not see take no places: `keep` applies
    /// to pages as it does to notes (an agent's deny zone).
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

    /// Timing on 2,000 notes (`docs/design/0.9.md` §9: ≤ 15 ms in release). Run with
    /// `cargo test -p quire-index --release -- --ignored section_search_speed --nocapture`.
    #[test]
    #[ignore = "a benchmark"]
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

    /// `docs/design/0.14-agent-index.md` §4: in 0.14.0 a view that hides a note
    /// searches by keyword only, and says nothing about it; one that hides
    /// nothing keeps meaning search.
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
