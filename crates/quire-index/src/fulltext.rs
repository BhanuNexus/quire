// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;

use quire_markdown::word_indices;
use quire_vault::NotePath;

use crate::record::NoteRecord;
use crate::scope::DocStats;
use crate::terms::{TermId, Terms};
use crate::tokenize::{FastHash, Folded, fold_into, fold_str, is_content, stem_in_place};
use crate::words::{Compounds, each_index_token, each_word, query_tokens, split_joined};

const BM25_K1: f32 = 1.2;
const BM25_B: f32 = 0.75;
pub(crate) const MAX_PREFIX_COMPLETIONS: usize = 64;
const LONGER_COMPLETION_FACTOR: f32 = 0.8;
const TITLE_WEIGHT: f32 = 3.0;
const TAG_WEIGHT: f32 = 2.0;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub terms: Vec<String>,
    pub prefix: Option<String>,
    pub phrases: Vec<String>,
    pub tags: Vec<String>,
    pub exclude: Vec<String>,
}

impl Query {
    pub fn parse(q: &str) -> Self {
        let mut out = Self::default();
        let mut rest = q;
        while let Some(open) = rest.find('"') {
            let before = &rest[..open];
            out.push_words(before);
            match rest[open + 1..].find('"') {
                Some(close) => {
                    let phrase = fold_str(rest[open + 1..open + 1 + close].trim());
                    if !phrase.is_empty() {
                        out.terms.extend(query_tokens(&phrase));
                        out.phrases.push(phrase);
                    }
                    rest = &rest[open + close + 2..];
                }
                None => {
                    rest = &rest[open + 1..];
                }
            }
        }
        out.push_words(rest);
        if !q.ends_with(char::is_whitespace) && !q.ends_with('"') {
            let last_word = rest.split_whitespace().last().unwrap_or("");
            if !last_word.starts_with(['#', '-']) && !last_word.is_empty() {
                let last_tok = query_tokens(last_word).pop();
                if let Some(t) = last_tok
                    && out.terms.last() == Some(&t)
                {
                    out.terms.pop();
                    out.prefix = Some(t);
                }
            }
        }
        out
    }

    fn push_words(&mut self, s: &str) {
        for w in s.split_whitespace() {
            if let Some(tag) = w.strip_prefix('#').filter(|t| !t.is_empty()) {
                self.tags.push(tag.to_lowercase());
            } else if let Some(ex) = w.strip_prefix('-').filter(|t| !t.is_empty()) {
                self.exclude.extend(query_tokens(ex));
            } else {
                self.terms.extend(query_tokens(w));
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.prefix.is_none() && self.phrases.is_empty() && self.tags.is_empty()
    }

    pub fn highlight_terms(&self) -> Vec<String> {
        let mut v = self.terms.clone();
        v.extend(self.prefix.clone());
        v
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub path: NotePath,
    pub title: String,
    pub score: f32,
    pub snippet: String,
    pub highlights: Vec<std::ops::Range<usize>>,
}

pub(crate) fn search_terms(plain: &str, name: &str, title: &str, aliases: &[String], tags: &[String]) -> (Vec<(String, f32)>, f32) {
    let (terms, len) = note_terms(plain, name, title, aliases, tags);
    (terms.into_iter().map(|t| (t.text, t.weight)).collect(), len)
}

pub(crate) struct NoteTerm {
    pub(crate) text: String,
    pub(crate) weight: f32,
    pub(crate) content: u32,
}

fn bump(tf: &mut HashMap<String, (f32, u32), FastHash>, t: &str, by: f32, content: bool) {
    let found = match tf.get_mut(t) {
        Some(found) => found,
        None => tf.entry(t.to_string()).or_default(),
    };
    found.0 += by;
    found.1 += u32::from(content);
}

pub(crate) fn note_terms(plain: &str, name: &str, title: &str, aliases: &[String], tags: &[String]) -> (Vec<NoteTerm>, f32) {
    let mut tf = HashMap::with_capacity_and_hasher(plain.len() / 16, FastHash);
    let mut len = 0f32;
    let mut buf = String::new();
    for (text, weight) in [(plain, 1.0), (name, TITLE_WEIGHT)] {
        let mut compounds = Compounds::new(text);
        for (at, word) in word_indices(text) {
            split_joined(word, &mut |w| {
                fold_into(w, &mut buf);
                let content = is_content(&buf);
                stem_in_place(&mut buf);
                bump(&mut tf, &buf, weight, content);
                len += 1.0;
            });
            compounds.next_word(at, word, &mut |t| bump(&mut tf, t, weight, false));
        }
        compounds.finish(&mut |t| bump(&mut tf, t, weight, false));
    }
    for names in std::iter::once(title).chain(aliases.iter().map(String::as_str)) {
        each_index_token(names, |t| bump(&mut tf, t, TITLE_WEIGHT, false));
        each_word(names, |_| len += 1.0);
    }
    for tag in tags {
        each_index_token(tag, |t| bump(&mut tf, t, TAG_WEIGHT, false));
    }
    let mut terms: Vec<NoteTerm> = tf.into_iter().map(|(text, (weight, content))| NoteTerm { text, weight, content }).collect();
    terms.sort_unstable_by(|a, b| a.text.cmp(&b.text));
    (terms, len)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocId(pub u32);

impl DocId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Default)]
struct Postings(Vec<(DocId, f32)>);

impl Postings {
    fn find(&self, id: DocId) -> Result<usize, usize> {
        match self.0.last() {
            Some((last, _)) if *last < id => Err(self.0.len()),
            _ => self.0.binary_search_by_key(&id, |(d, _)| *d),
        }
    }

    fn set(&mut self, id: DocId, tf: f32) {
        match self.find(id) {
            Ok(i) => self.0[i].1 = tf,
            Err(i) => self.0.insert(i, (id, tf)),
        }
    }

    fn remove(&mut self, id: DocId) {
        if let Ok(i) = self.find(id) {
            self.0.remove(i);
        }
    }

    fn get(&self, id: DocId) -> Option<f32> {
        self.find(id).ok().map(|i| self.0[i].1)
    }

    const fn len(&self) -> usize {
        self.0.len()
    }

    const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Debug, Default)]
pub struct FullText {
    terms: Terms,
    postings: Vec<Postings>,
    doc_terms: Vec<Vec<TermId>>,
    doc_len: Vec<f32>,
    ids: HashMap<NotePath, DocId>,
    paths: Vec<Option<NotePath>>,
    reusable_ids: Vec<DocId>,
    reusable_after_this_batch: Vec<DocId>,
    total_len: f64,
}

impl FullText {
    pub(crate) fn upsert(&mut self, rec: &NoteRecord) {
        self.insert(&rec.path, &rec.search_terms.0, rec.search_terms.1);
    }

    pub(crate) fn upsert_terms(&mut self, path: &NotePath, tf: &[(String, f32)], len: f32) {
        self.insert(path, tf, len);
    }

    pub(crate) fn term_idf(&self, term: &str) -> f32 {
        self.live(term).map_or(0.0, |p| self.idf(p.len()))
    }

    pub(crate) fn has_term(&self, term: &str) -> bool {
        self.live(term).is_some()
    }

    fn live(&self, term: &str) -> Option<&Postings> {
        self.terms.get(term).map(|id| &self.postings[id.index()]).filter(|p| !p.is_empty())
    }

    pub fn term_id(&self, term: &str) -> Option<TermId> {
        self.terms.get(term)
    }

    pub fn term(&self, id: TermId) -> &str {
        self.terms.name(id)
    }

    pub(crate) fn intern(&mut self, term: &str) -> TermId {
        let id = self.terms.intern(term);
        if self.postings.len() < self.terms.len() {
            self.postings.resize_with(self.terms.len(), Postings::default);
        }
        id
    }

    pub fn doc_id(&self, path: &NotePath) -> Option<DocId> {
        self.ids.get(path).copied()
    }

    pub fn path_of(&self, id: DocId) -> Option<&NotePath> {
        self.paths.get(id.index()).and_then(Option::as_ref)
    }

    pub fn doc_terms(&self, id: DocId) -> &[TermId] {
        self.doc_terms.get(id.index()).map_or(&[], Vec::as_slice)
    }

    pub fn doc_len(&self, id: DocId) -> Option<f32> {
        self.path_of(id).and_then(|_| self.doc_len.get(id.index()).copied())
    }

    pub fn weight(&self, term: TermId, doc: DocId) -> Option<f32> {
        self.postings.get(term.index()).and_then(|p| p.get(doc))
    }

    pub fn doc_freq(&self, term: TermId) -> usize {
        self.postings.get(term.index()).map_or(0, Postings::len)
    }

    pub fn doc_count(&self) -> usize {
        self.ids.len()
    }

    pub fn doc_slots(&self) -> usize {
        self.paths.len()
    }

    pub const fn total_len(&self) -> f64 {
        self.total_len
    }

    pub fn end_batch(&mut self) {
        self.reusable_ids.append(&mut self.reusable_after_this_batch);
        self.terms.settle();
    }

    pub(crate) fn recount_len(&mut self) {
        self.terms.settle();
        for p in &mut self.postings {
            p.0.shrink_to_fit();
        }
        self.total_len = self.paths.iter().zip(&self.doc_len).filter(|(p, _)| p.is_some()).map(|(_, l)| f64::from(*l)).sum();
    }

    fn insert(&mut self, path: &NotePath, tf: &[(String, f32)], len: f32) {
        let ids: Vec<(TermId, f32)> = tf.iter().map(|(t, f)| (self.intern(t), *f)).collect();
        self.upsert_ids(path, &ids, len);
    }

    pub(crate) fn upsert_ids(&mut self, path: &NotePath, tf: &[(TermId, f32)], len: f32) {
        let id = if let Some(&id) = self.ids.get(path) {
            self.unlink(id);
            id
        } else {
            let id = self.reusable_ids.pop().unwrap_or_else(|| {
                let id = DocId(u32::try_from(self.paths.len()).expect("fewer than 2^32 documents"));
                self.paths.push(None);
                self.doc_terms.push(Vec::new());
                self.doc_len.push(0.0);
                id
            });
            self.ids.insert(path.clone(), id);
            self.paths[id.index()] = Some(path.clone());
            id
        };
        let mut terms = Vec::with_capacity(tf.len());
        for &(tid, f) in tf {
            self.postings[tid.index()].set(id, f);
            terms.push(tid);
        }
        self.doc_terms[id.index()] = terms;
        self.doc_len[id.index()] = len.max(1.0);
        self.total_len += f64::from(len.max(1.0));
    }

    fn unlink(&mut self, id: DocId) {
        let i = id.index();
        self.total_len -= f64::from(std::mem::take(&mut self.doc_len[i]));
        for t in std::mem::take(&mut self.doc_terms[i]) {
            let p = &mut self.postings[t.index()];
            p.remove(id);
            if p.is_empty() {
                *p = Postings::default();
            }
        }
    }

    pub(crate) fn remove(&mut self, path: &NotePath) {
        let Some(id) = self.ids.remove(path) else {
            return;
        };
        self.unlink(id);
        self.paths[id.index()] = None;
        self.reusable_after_this_batch.push(id);
    }

    fn idf(&self, df: usize) -> f32 {
        idf_n(self.ids.len(), df)
    }

    fn stats<'a>(&self, stats: Option<&'a DocStats>) -> Option<&'a DocStats> {
        stats.filter(|s| s.n() != self.ids.len())
    }

    fn doc_freq_in(postings: &Postings, stats: Option<&DocStats>) -> usize {
        stats.map_or(postings.len(), |s| postings.0.iter().filter(|(id, _)| s.contains(*id)).count())
    }

    pub(crate) fn term_idf_in(&self, term: &str, stats: Option<&DocStats>) -> Option<f32> {
        let stats = self.stats(stats);
        let n = stats.map_or(self.ids.len(), DocStats::n);
        let df = Self::doc_freq_in(self.live(term)?, stats);
        (df > 0).then(|| idf_n(n, df))
    }

    fn members_of(postings: &Postings, stats: Option<&DocStats>, buf: &mut Vec<(DocId, f32)>) {
        buf.clear();
        match stats {
            None => buf.extend_from_slice(&postings.0),
            Some(s) => buf.extend(postings.0.iter().filter(|(id, _)| s.contains(*id))),
        }
    }

    fn add_term(&self, buf: &[(DocId, f32)], acc: &mut Scores, avg: f32, idf: f32, factor: Option<f32>, group: u32) {
        for &(id, tf) in buf {
            let dl = self.doc_len.get(id.index()).copied().unwrap_or(1.0);
            let s = idf * (tf * (BM25_K1 + 1.0)) / (tf + BM25_K1 * (1.0 - BM25_B + BM25_B * dl / avg));
            acc.add(id, factor.map_or(s, |f| s * f), group);
        }
    }

    pub(crate) fn rank_in(&self, q: &Query, stats: Option<&DocStats>) -> Vec<(DocId, f32)> {
        let stats = self.stats(stats);
        let (n, total) = stats.map_or((self.ids.len(), self.total_len), |s| (s.n(), s.total_len()));
        if n == 0 {
            return Vec::new();
        }
        let member = |id: DocId| stats.is_none_or(|s| s.contains(id));
        let avg = (total / n as f64) as f32;
        let mut acc = Scores::new(self.paths.len());
        let mut buf = Vec::new();
        let mut groups = 0u32;
        for term in &q.terms {
            let Some(p) = self.live(term) else { return Vec::new() };
            Self::members_of(p, stats, &mut buf);
            if buf.is_empty() {
                return Vec::new();
            }
            groups += 1;
            self.add_term(&buf, &mut acc, avg, idf_n(n, buf.len()), None, groups);
        }
        if let Some(prefix) = &q.prefix {
            groups += 1;
            let mut taken = 0;
            for (term, id) in self.terms.with_prefix(prefix) {
                if taken == MAX_PREFIX_COMPLETIONS {
                    break;
                }
                Self::members_of(&self.postings[id.index()], stats, &mut buf);
                if buf.is_empty() {
                    continue;
                }
                taken += 1;
                let factor = if term == prefix.as_str() { 1.0 } else { LONGER_COMPLETION_FACTOR };
                self.add_term(&buf, &mut acc, avg, idf_n(n, buf.len()), Some(factor), groups);
            }
        }
        let mut out: Vec<(DocId, f32)> = if groups > 0 {
            acc.touched.iter().filter(|id| acc.groups_found[id.index()] == groups).map(|id| (*id, acc.score[id.index()])).collect()
        } else {
            (0..self.paths.len())
                .filter_map(|i| u32::try_from(i).ok().map(DocId))
                .filter(|id| self.paths[id.index()].is_some() && member(*id))
                .map(|id| (id, 0.0))
                .collect()
        };
        for term in &q.exclude {
            if let Some(p) = self.live(term) {
                out.retain(|(id, _)| p.find(*id).is_err());
            }
        }
        out
    }

    pub(crate) fn rank_any_in(&self, q: &Query, stats: Option<&DocStats>) -> Vec<(DocId, f32)> {
        let stats = self.stats(stats);
        let (n, total) = stats.map_or((self.ids.len(), self.total_len), |s| (s.n(), s.total_len()));
        if n == 0 {
            return Vec::new();
        }
        let avg = (total / n as f64) as f32;
        let mut acc = Scores::new(self.paths.len());
        let mut idf_of = vec![0.0f32; self.paths.len()];
        let mut buf = Vec::new();
        let (mut groups, mut idf_total) = (0u32, 0.0f32);
        let mut seen = std::collections::HashSet::new();
        for term in q.terms.iter().filter(|t| seen.insert(t.as_str())) {
            groups += 1;
            let Some(p) = self.live(term) else { continue };
            Self::members_of(p, stats, &mut buf);
            if buf.is_empty() {
                continue;
            }
            let idf = idf_n(n, buf.len());
            idf_total += idf;
            for &(id, _) in &buf {
                idf_of[id.index()] += idf;
            }
            self.add_term(&buf, &mut acc, avg, idf, None, groups);
        }
        let mut out: Vec<(DocId, f32)> = acc
            .touched
            .iter()
            .filter(|id| acc.groups_found[id.index()] < groups && carries_half_the_idf(idf_of[id.index()], idf_total))
            .map(|id| (*id, acc.score[id.index()]))
            .collect();
        for term in &q.exclude {
            if let Some(p) = self.live(term) {
                out.retain(|(id, _)| p.find(*id).is_err());
            }
        }
        out
    }

    pub(crate) fn by_rank(&self, a: (DocId, f32), b: (DocId, f32)) -> std::cmp::Ordering {
        b.1.total_cmp(&a.1).then_with(|| self.path_of(a.0).cmp(&self.path_of(b.0)))
    }
}

const fn carries_half_the_idf(matched: f32, all: f32) -> bool {
    matched * 2.0 >= all
}

struct Scores {
    score: Vec<f32>,
    groups_found: Vec<u32>,
    last_group: Vec<u32>,
    touched: Vec<DocId>,
}

impl Scores {
    fn new(slots: usize) -> Self {
        Self { score: vec![0.0; slots], groups_found: vec![0; slots], last_group: vec![0; slots], touched: Vec::new() }
    }

    fn add(&mut self, id: DocId, s: f32, group: u32) {
        let i = id.index();
        self.score[i] += s;
        if self.last_group[i] != group {
            if self.last_group[i] == 0 {
                self.touched.push(id);
            }
            self.last_group[i] = group;
            self.groups_found[i] += 1;
        }
    }
}

pub(crate) fn best<T: Copy>(
    mut v: Vec<T>,
    k: usize,
    order: impl Fn(&T, &T) -> std::cmp::Ordering,
    mut keep: impl FnMut(&T) -> bool,
) -> Vec<T> {
    let mut out = Vec::with_capacity(k.min(v.len()));
    let mut rest = v.as_mut_slice();
    while out.len() < k && !rest.is_empty() {
        let m = ((k - out.len()) * 2).max(16).min(rest.len());
        if m < rest.len() {
            rest.select_nth_unstable_by(m - 1, &order);
        }
        let (head, tail) = rest.split_at_mut(m);
        head.sort_by(&order);
        for x in head.iter() {
            if out.len() == k {
                break;
            }
            if keep(x) {
                out.push(*x);
            }
        }
        rest = tail;
    }
    out
}

fn idf_n(n: usize, df: usize) -> f32 {
    let n = n as f32;
    ((n - df as f32 + 0.5) / (df as f32 + 0.5)).ln_1p()
}

pub(crate) fn snippet(plain: &str, terms: &[String], width: usize) -> (String, Vec<std::ops::Range<usize>>) {
    let folded = Folded::new(plain);
    let mut found: Vec<std::ops::Range<usize>> = terms.iter().flat_map(|t| folded.find_all(t)).collect();
    found.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    let center = found.first().map_or(0, |r| r.start);
    let floor = |mut i: usize| {
        while !plain.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let start = floor(center.saturating_sub(width / 3));
    let end = floor((start + width).min(plain.len()));
    let mut text = String::with_capacity(end - start + 8);
    let offset = if start > 0 {
        text.push('…');
        '…'.len_utf8()
    } else {
        0
    };
    let same_length_on_one_line = plain[start..end].replace('\n', " ");
    text.push_str(&same_length_on_one_line);
    if end < plain.len() {
        text.push('…');
    }
    let mut hl: Vec<std::ops::Range<usize>> = Vec::new();
    for r in found {
        if r.start < start || r.end > end || hl.last().is_some_and(|l| r.start < l.end) {
            continue;
        }
        hl.push(offset + r.start - start..offset + r.end - start);
    }
    (text, hl)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postings_match_a_sorted_map() {
        let mut p = Postings::default();
        let mut want = std::collections::BTreeMap::new();
        let mut x = 0x9e37_79b9_u64;
        for step in 0..5_000_u32 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let id = DocId(u32::try_from(x % 300).expect("small"));
            if x.is_multiple_of(3) {
                p.remove(id);
                want.remove(&id);
            } else {
                p.set(id, step as f32);
                want.insert(id, step as f32);
            }
            assert_eq!(p.get(id), want.get(&id).copied());
            assert_eq!(p.len(), want.len());
        }
        assert_eq!(p.0, want.into_iter().collect::<Vec<_>>());
    }

    #[test]
    fn parses_queries() {
        let q = Query::parse(r#"rope "undo tree" #rust -draft edi"#);
        assert_eq!(q.terms, vec!["rope", "undo", "tree"]);
        assert_eq!(q.phrases, vec!["undo tree"]);
        assert_eq!(q.tags, vec!["rust"]);
        assert_eq!(q.exclude, vec!["draft"]);
        assert_eq!(q.prefix.as_deref(), Some("edi"));
        assert_eq!(Query::parse("rope ").prefix, None);
    }

    #[test]
    fn snippets_fold_accents() {
        let (s, hl) = snippet("Notes from the café in Łódź about Straße names.", &["cafe".into(), "lodz".into(), "strasse".into()], 200);
        let words: Vec<&str> = hl.iter().map(|r| &s[r.clone()]).collect();
        assert_eq!(words, ["café", "Łódź", "Straße"]);
        let long = format!("{} Ångström {}", "x ".repeat(200), "y ".repeat(200));
        let (s, hl) = snippet(&long, &["angstrom".into()], 60);
        assert!(s.starts_with('…') && s.ends_with('…'));
        assert_eq!(&s[hl[0].clone()], "Ångström");
    }

    #[test]
    fn snippet_highlights() {
        let (s, hl) = snippet("A long intro. Then the rope appears here, rope again.", &["rope".into()], 30);
        assert!(s.contains("rope"));
        for r in &hl {
            assert_eq!(&s[r.clone()], "rope");
        }
    }

    #[test]
    fn best_is_sort_filter_take() {
        let mut x = 0x9e37_79b9_u64;
        let mut next = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        for round in 0..200 {
            let len = usize::try_from(next(300)).unwrap_or(0);
            let v: Vec<(u32, f32)> = (0..len).map(|i| (u32::try_from(i).unwrap_or(0), next(20) as f32)).collect();
            let order = |a: &(u32, f32), b: &(u32, f32)| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0));
            let keep = |e: &(u32, f32)| !(e.0 + round).is_multiple_of(3);
            for k in [0, 1, 5, 20, 64, 400] {
                let mut all = v.clone();
                all.sort_by(order);
                let want: Vec<_> = all.into_iter().filter(|e| keep(e)).take(k).collect();
                assert_eq!(best(v.clone(), k, order, keep), want, "round {round} k {k}");
            }
        }
    }
}
