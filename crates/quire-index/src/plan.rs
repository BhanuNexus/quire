// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use crate::fulltext::{BM25_B, BM25_K1, DocId, FullText, Query, idf_n};
use crate::scope::DocStats;
use crate::terms::TermId;
use crate::tokenize::is_stopword;
use crate::words::is_unspaced;

pub(crate) const MAX_PREFIX_COMPLETIONS: usize = 64;
const COMPLETION_WEIGHT: f32 = 0.8;
const INFLECTION_WEIGHT: f32 = 0.7;
const SUFFIX_WEIGHT: f32 = 0.5;
const JOINED_WEIGHT: f32 = 0.9;
const MISSPELLING_WEIGHT: f32 = 0.6;
const STOPWORD_WEIGHT: f32 = 0.25;
const UNKNOWN_WORD_SHARE: f32 = 0.5;

const SHORTEST_SUFFIXED: usize = 5;
const SHORTEST_SUFFIXED_HANGUL: usize = 2;
const LONGEST_SUFFIX: usize = 3;
const SHORTEST_MISSPELLED: usize = 4;
const SHORTEST_MISSPELLED_TWICE: usize = 7;
const CORRECTIONS: usize = 3;
const HIGHLIGHTS_PER_WORD: usize = 6;

const SHORTEST_QUESTION: usize = 3;
const QUESTION_WORDS: &[&str] = &["did", "doe", "many", "much", "must", "should"];

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Variant {
    pub(crate) term: String,
    pub(crate) weight: f32,
}

#[derive(Debug, Default)]
pub(crate) struct Group {
    pub(crate) variants: Vec<Variant>,
    pub(crate) idf: f32,
    pub(crate) required: bool,
    corrected: bool,
    docs: Vec<(DocId, f32)>,
}

impl Group {
    pub(crate) fn weight_of(&self, word: &str) -> f32 {
        self.variants.iter().filter(|v| v.term == word).map(|v| v.weight).fold(0.0, f32::max)
    }

    pub(crate) fn starts(&self, text: &str) -> bool {
        self.variants.iter().take(HIGHLIGHTS_PER_WORD).any(|v| text.starts_with(&v.term))
    }

    pub(crate) fn places_in<'a>(&'a self, text: &'a str) -> impl Iterator<Item = usize> + 'a {
        self.variants.iter().take(HIGHLIGHTS_PER_WORD).flat_map(move |v| {
            text.match_indices(v.term.as_str())
                .filter(move |(at, _)| !text[..*at].chars().next_back().is_some_and(char::is_alphanumeric))
                .map(|(at, found)| at + found.len())
        })
    }

    fn share_of_query(&self) -> f32 {
        let is_pair = self.variants.first().is_some_and(|v| v.term.chars().next().is_some_and(is_unspaced));
        match (self.docs.is_empty(), is_pair) {
            (false, _) => self.idf,
            (true, false) => UNKNOWN_WORD_SHARE * self.idf,
            (true, true) => 0.0,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Plan {
    pub(crate) groups: Vec<Group>,
    exclude: Vec<String>,
    average_len: f32,
}

impl Plan {
    pub(crate) fn required(&self) -> impl Iterator<Item = &Group> {
        self.groups.iter().filter(|g| g.required)
    }

    pub(crate) fn corrected(&self) -> impl Iterator<Item = (&str, impl Iterator<Item = &str>)> {
        self.groups.iter().filter(|g| g.corrected).filter_map(|g| {
            let (written, read_as) = g.variants.split_first()?;
            Some((written.term.as_str(), read_as.iter().map(|v| v.term.as_str())))
        })
    }

    pub(crate) fn highlights(&self) -> Vec<String> {
        let mut out = Vec::new();
        for variants in self.required().map(|g| &g.variants) {
            let Some(written) = variants.first() else { continue };
            let others = variants.iter().filter(|v| !v.term.starts_with(&written.term)).take(HIGHLIGHTS_PER_WORD);
            out.extend(std::iter::once(written).chain(others).map(|v| v.term.clone()));
        }
        out
    }
}

struct Merge {
    frequency: Vec<f32>,
    touched: Vec<DocId>,
}

impl Merge {
    fn new(slots: usize) -> Self {
        Self { frequency: vec![0.0; slots], touched: Vec::new() }
    }

    fn add(&mut self, docs: &[(DocId, f32)], weight: f32) {
        for &(id, frequency) in docs {
            let sum = &mut self.frequency[id.index()];
            if *sum == 0.0 {
                self.touched.push(id);
            }
            *sum += frequency * weight;
        }
    }

    fn take(&mut self) -> Vec<(DocId, f32)> {
        let frequency = &mut self.frequency;
        self.touched.drain(..).map(|id| (id, std::mem::take(&mut frequency[id.index()]))).collect()
    }
}

struct Planner<'a> {
    index: &'a FullText,
    stats: Option<&'a DocStats>,
    merge: Merge,
    members: Vec<(DocId, f32)>,
}

impl Planner<'_> {
    fn include(&mut self, variants: &mut Vec<Variant>, term: &str, id: TermId, weight: f32) -> usize {
        if variants.iter().any(|v| v.term == term) {
            return 0;
        }
        self.index.members(id, self.stats, &mut self.members);
        if self.members.is_empty() {
            return 0;
        }
        self.merge.add(&self.members, weight);
        variants.push(Variant { term: term.to_string(), weight });
        self.members.len()
    }

    fn include_known(&mut self, variants: &mut Vec<Variant>, term: &str, weight: f32) -> usize {
        self.index.term_id(term).map_or(0, |id| self.include(variants, term, id, weight))
    }

    fn group(&mut self, term: &str, is_prefix: bool, joined: &[String], widen: bool) -> Group {
        let index = self.index;
        let mut variants = Vec::new();
        let mut corrected = false;
        let exact = self.include_known(&mut variants, term, 1.0);
        if exact == 0 {
            variants.push(Variant { term: term.to_string(), weight: 1.0 });
        }
        if is_prefix {
            let mut taken = 0;
            for (completion, id) in index.terms_with_prefix(term) {
                if taken == MAX_PREFIX_COMPLETIONS {
                    break;
                }
                taken += usize::from(self.include(&mut variants, completion, id, COMPLETION_WEIGHT) > 0);
            }
        }
        if widen {
            for (root, accepts, weight) in inflections(term) {
                for (form, id) in index.terms_with_prefix(&root) {
                    if accepts.allows(term, form) {
                        self.include(&mut variants, form, id, weight);
                    }
                }
            }
            for whole in joined {
                self.include_known(&mut variants, whole, JOINED_WEIGHT);
            }
            if self.merge.touched.is_empty() {
                for (correction, id) in self.corrections(term) {
                    self.include(&mut variants, &correction, id, MISSPELLING_WEIGHT);
                    corrected = true;
                }
            }
        }
        let docs = self.merge.take();
        let df = if exact > 0 { exact } else { docs.len() };
        let n = self.stats.map_or_else(|| index.doc_count(), DocStats::n);
        Group { variants, idf: idf_n(n, df), required: true, corrected, docs }
    }

    fn corrections(&mut self, term: &str) -> Vec<(String, TermId)> {
        let letters: Vec<char> = term.chars().collect();
        let most = edits_allowed(&letters);
        if most == 0 {
            return Vec::new();
        }
        let bytes_per_letter = if term.is_ascii() { 1 } else { 4 };
        let sizes = letters.len() - most..=(letters.len() + most) * bytes_per_letter;
        let any_first_letter = letters.len() > SHORTEST_MISSPELLED;
        let index = self.index;
        let (mut once, mut twice) = (Vec::new(), Vec::new());
        for (candidate, id) in index.all_terms().filter(|(t, _)| sizes.contains(&t.len())) {
            let same_first = candidate.starts_with(letters[0]);
            if (same_first || any_first_letter) && within_edits(&letters, candidate, 1) {
                once.push((candidate, id));
            } else if same_first && most > 1 && within_edits(&letters, candidate, most) {
                twice.push((candidate, id));
            }
        }
        for near in [once, twice] {
            let mut used: Vec<(usize, &str, TermId)> = Vec::new();
            for (candidate, id) in near {
                index.members(id, self.stats, &mut self.members);
                if !self.members.is_empty() {
                    used.push((self.members.len(), candidate, id));
                }
            }
            if !used.is_empty() {
                used.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
                return used.into_iter().take(CORRECTIONS).map(|(_, t, id)| (t.to_string(), id)).collect();
            }
        }
        Vec::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Accepts {
    SameRoot,
    Suffix(usize),
}

impl Accepts {
    fn allows(self, term: &str, form: &str) -> bool {
        match self {
            Self::SameRoot => form.is_ascii() && root(term) == root(form),
            Self::Suffix(most) => {
                let (have, want) = (form.chars().count(), term.chars().count());
                have <= want + most && form.chars().all(char::is_alphabetic)
            }
        }
    }
}

const fn is_hangul(c: char) -> bool {
    matches!(c as u32, 0xAC00..=0xD7AF)
}

fn inflections(term: &str) -> Vec<(String, Accepts, f32)> {
    if !term.chars().all(char::is_alphabetic) {
        return Vec::new();
    }
    let letters = term.chars().count();
    let mut out = Vec::new();
    if term.is_ascii() {
        let root = root(term);
        if root.len() >= 3 {
            out.push((root.strip_suffix(['e', 'y']).unwrap_or(&root).to_string(), Accepts::SameRoot, INFLECTION_WEIGHT));
        }
        if letters >= SHORTEST_SUFFIXED {
            out.push((term.to_string(), Accepts::Suffix(LONGEST_SUFFIX), SUFFIX_WEIGHT));
        }
        return out;
    }
    let hangul = term.chars().all(is_hangul);
    if letters >= if hangul { SHORTEST_SUFFIXED_HANGUL } else { SHORTEST_SUFFIXED } {
        let keep = if hangul { letters } else { letters - 1 };
        let start: String = term.chars().take(keep).collect();
        out.push((start, Accepts::Suffix(LONGEST_SUFFIX), SUFFIX_WEIGHT));
    }
    out
}

fn root(word: &str) -> String {
    let has_vowel = |s: &str| s.bytes().any(|b| matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'y'));
    let usable = |s: &str| s.len() >= 3 && has_vowel(s);
    let vowel = |b: u8| matches!(b, b'a' | b'e' | b'i' | b'o' | b'u');
    if let Some(stem) = word.strip_suffix("ied").filter(|s| s.len() >= 2) {
        return format!("{stem}y");
    }
    let verb = word.strip_suffix("ing").or_else(|| word.strip_suffix("ed").filter(|s| !s.ends_with('e'))).filter(|s| usable(s));
    if let Some(stem) = verb {
        let b = stem.as_bytes();
        let last = b[b.len() - 1];
        if b.len() > 3 && last == b[b.len() - 2] && !vowel(last) && !matches!(last, b'l' | b's' | b'z') {
            return stem[..stem.len() - 1].to_string();
        }
        let closed = b.len() == 3 && !vowel(b[0]) && vowel(b[1]) && !vowel(last) && !matches!(last, b'w'..=b'y');
        return if closed { format!("{stem}e") } else { stem.to_string() };
    }
    for (suffix, shortest) in [("ion", 5), ("ly", 4), ("al", 5)] {
        if let Some(stem) = word.strip_suffix(suffix).filter(|s| s.len() >= shortest && has_vowel(s)) {
            return stem.to_string();
        }
    }
    if word.len() >= 5 { word.strip_suffix('e').unwrap_or(word).to_string() } else { word.to_string() }
}

pub(crate) fn edits_allowed(letters: &[char]) -> usize {
    if letters.len() < SHORTEST_MISSPELLED || !letters.iter().all(|c| c.is_alphabetic()) || is_hangul(letters[0]) {
        0
    } else if letters.len() < SHORTEST_MISSPELLED_TWICE {
        1
    } else {
        2
    }
}

pub(crate) fn within_edits(letters: &[char], candidate: &str, most: usize) -> bool {
    if candidate.len() + most < letters.len() {
        return false;
    }
    let mut other = [' '; 32];
    let mut count = 0;
    for c in candidate.chars() {
        if count == other.len() {
            return false;
        }
        other[count] = c;
        count += 1;
    }
    if count.abs_diff(letters.len()) > most {
        return false;
    }
    let (mut a, mut b) = (letters, &other[..count]);
    while let ([x, rest_a @ ..], [y, rest_b @ ..]) = (a, b)
        && x == y
    {
        (a, b) = (rest_a, rest_b);
    }
    while let ([rest_a @ .., x], [rest_b @ .., y]) = (a, b)
        && x == y
    {
        (a, b) = (rest_a, rest_b);
    }
    edits_at_most(a, b, most)
}

fn edits_at_most(a: &[char], b: &[char], most: usize) -> bool {
    match (a, b) {
        ([], rest) | (rest, []) => rest.len() <= most,
        _ if most == 0 => a == b,
        ([x, rest_a @ ..], [y, rest_b @ ..]) => {
            if x == y {
                return edits_at_most(rest_a, rest_b, most);
            }
            edits_at_most(rest_a, rest_b, most - 1)
                || edits_at_most(rest_a, b, most - 1)
                || edits_at_most(a, rest_b, most - 1)
                || matches!((a, b), ([x1, x2, ta @ ..], [y1, y2, tb @ ..]) if x1 == y2 && x2 == y1 && edits_at_most(ta, tb, most - 1))
        }
    }
}

struct Scores {
    score: Vec<f32>,
    weight: Vec<f32>,
    matched: Vec<u32>,
    touched: Vec<DocId>,
}

impl FullText {
    pub(crate) fn plan(&self, q: &Query, stats: Option<&DocStats>) -> Plan {
        let stats = self.stats(stats);
        let (n, total) = stats.map_or_else(|| (self.doc_count(), self.total_len()), |s| (s.n(), s.total_len()));
        if n == 0 {
            return Plan::default();
        }
        let words: Vec<(&str, bool)> =
            q.terms.iter().map(|t| (t.as_str(), false)).chain(q.prefix.iter().map(|p| (p.as_str(), true))).collect();
        let may_be_a_question = words.len() >= SHORTEST_QUESTION;
        let common = |t: &str| is_stopword(t) || (may_be_a_question && QUESTION_WORDS.contains(&t));
        let any_rare = words.iter().any(|(t, _)| !common(t));
        let widen = q.phrases.is_empty();
        let mut planner = Planner { index: self, stats, merge: Merge::new(self.doc_slots()), members: Vec::new() };
        let mut groups: Vec<Group> = Vec::with_capacity(words.len());
        for (i, &(term, is_prefix)) in words.iter().enumerate() {
            if words[..i].contains(&(term, is_prefix)) {
                continue;
            }
            let optional = widen && any_rare && common(term);
            let before = i.checked_sub(1).and_then(|j| words.get(j)).map(|w| format!("{}{term}", w.0));
            let after = words.get(i + 1).map(|w| format!("{term}{}", w.0));
            let joined: Vec<String> = before.into_iter().chain(after).collect();
            let mut group = planner.group(term, is_prefix, &joined, widen && !optional);
            group.required = !optional;
            groups.push(group);
        }
        Plan { groups, exclude: q.exclude.clone(), average_len: (total / n as f64) as f32 }
    }

    fn scores(&self, plan: &Plan) -> Scores {
        let slots = self.doc_slots();
        let mut out = Scores { score: vec![0.0; slots], weight: vec![0.0; slots], matched: vec![0; slots], touched: Vec::new() };
        let bm25 = |id: DocId, frequency: f32, idf: f32| {
            let len = self.doc_len(id).unwrap_or(1.0);
            idf * (frequency * (BM25_K1 + 1.0)) / (frequency + BM25_K1 * (1.0 - BM25_B + BM25_B * len / plan.average_len))
        };
        for group in plan.required() {
            for &(id, frequency) in &group.docs {
                let i = id.index();
                if out.matched[i] == 0 {
                    out.touched.push(id);
                }
                out.matched[i] += 1;
                out.weight[i] += group.idf;
                out.score[i] += bm25(id, frequency, group.idf);
            }
        }
        for group in plan.groups.iter().filter(|g| !g.required) {
            for &(id, frequency) in &group.docs {
                if out.matched[id.index()] > 0 {
                    out.score[id.index()] += STOPWORD_WEIGHT * bm25(id, frequency, group.idf);
                }
            }
        }
        out
    }

    fn without_excluded(&self, plan: &Plan, mut hits: Vec<(DocId, f32)>) -> Vec<(DocId, f32)> {
        for id in plan.exclude.iter().filter_map(|term| self.term_id(term)) {
            hits.retain(|(doc, _)| self.weight(id, *doc).is_none());
        }
        hits
    }

    pub(crate) fn rank_all_words(&self, plan: &Plan, stats: Option<&DocStats>) -> Vec<(DocId, f32)> {
        let words = plan.required().count();
        let hits = if words == 0 {
            (0..self.doc_slots())
                .filter_map(|i| u32::try_from(i).ok().map(DocId))
                .filter(|id| self.path_of(*id).is_some() && stats.is_none_or(|s| s.contains(*id)))
                .map(|id| (id, 0.0))
                .collect()
        } else if plan.required().any(|g| g.docs.is_empty()) {
            Vec::new()
        } else {
            let scores = self.scores(plan);
            let full = |id: &&DocId| scores.matched[id.index()] as usize == words;
            scores.touched.iter().filter(full).map(|id| (*id, scores.score[id.index()])).collect()
        };
        self.without_excluded(plan, hits)
    }

    pub(crate) fn rank_some_words(&self, plan: &Plan) -> Vec<(DocId, f32)> {
        let words = plan.required().count();
        let total: f32 = plan.required().map(Group::share_of_query).sum();
        let scores = self.scores(plan);
        let enough = |id: &&DocId| {
            let i = id.index();
            (scores.matched[i] as usize) < words && scores.weight[i] * 2.0 >= total
        };
        let hits = scores.touched.iter().filter(enough).map(|id| (*id, scores.score[id.index()])).collect();
        self.without_excluded(plan, hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NoteRecord;
    use quire_vault::NotePath;

    fn index(notes: &[(&str, &str)]) -> FullText {
        let mut index = FullText::default();
        for (path, text) in notes {
            index.upsert(&NoteRecord::from_source(NotePath::new(*path), text));
        }
        index
    }

    fn variants(index: &FullText, query: &str) -> Vec<Vec<String>> {
        index.plan(&Query::parse(query), None).groups.iter().map(|g| g.variants.iter().map(|v| v.term.clone()).collect()).collect()
    }

    fn restricted_edit_distance(a: &[char], b: &[char]) -> usize {
        let mut d = vec![vec![0; b.len() + 1]; a.len() + 1];
        for i in 0..=a.len() {
            for j in 0..=b.len() {
                d[i][j] = if i == 0 || j == 0 {
                    i + j
                } else {
                    let replaced = d[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
                    let shifted = d[i - 1][j].min(d[i][j - 1]) + 1;
                    let swapped = i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1];
                    let best = replaced.min(shifted);
                    if swapped { best.min(d[i - 2][j - 2] + 1) } else { best }
                };
            }
        }
        d[a.len()][b.len()]
    }

    #[test]
    fn forms_of_one_verb_share_a_root() {
        for forms in [
            &["bake", "baked", "baking"][..],
            &["run", "running"],
            &["try", "tried", "trying"],
            &["measure", "measured", "measuring"],
            &["rotate", "rotating", "rotation"],
            &["renew", "renewed", "renewal"],
            &["quick", "quickly"],
            &["need", "needed", "needing"],
            &["add", "added", "adding"],
        ] {
            assert!(forms.iter().all(|f| root(f) == root(forms[0])), "{:?}", forms.iter().map(|f| root(f)).collect::<Vec<_>>());
        }
        for (a, b) in
            [("station", "state"), ("thing", "the"), ("bring", "bra"), ("speed", "spe"), ("contract", "contrast"), ("rate", "rat")]
        {
            assert_ne!(root(a), root(b), "{a} {b}");
        }
    }

    #[test]
    fn within_edits_agrees_with_the_distance_table() {
        let mut seed = 0x9e37_79b9_u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..4000 {
            let mut word = || -> Vec<char> { (0..next(8)).map(|_| ['a', 'b', 'ł'][usize::try_from(next(3)).unwrap()]).collect() };
            let (a, b) = (word(), word());
            let text: String = b.iter().collect();
            for most in [1, 2] {
                assert_eq!(within_edits(&a, &text, most), restricted_edit_distance(&a, &b) <= most, "{a:?} {b:?} {most}");
            }
        }
    }

    #[test]
    fn a_word_the_notes_use_is_never_corrected() {
        let index = index(&[("A.md", "the cord is here"), ("B.md", "the chord is there, kubernetes too")]);
        assert_eq!(variants(&index, "cord "), [["cord"]]);
        assert_eq!(variants(&index, "chordd "), [["chordd", "chord"]]);
        assert_eq!(variants(&index, "kubrentes "), [["kubrente", "kubernete"]]);
        assert_eq!(variants(&index, "crd "), [["crd"]]);
        assert_eq!(variants(&index, "\"chordd\""), [["chordd"]]);
    }

    #[test]
    fn two_words_are_not_a_question_so_both_are_required() {
        let index = index(&[("A.md", "the pressure should stay low"), ("B.md", "pressure")]);
        let required = |q: &str| index.plan(&Query::parse(q), None).required().count();
        assert_eq!(required("pressure should "), 2);
        assert_eq!(required("how low should pressure be "), 2);
    }

    #[test]
    fn stopwords_add_to_a_score_but_are_not_required() {
        let index = index(&[("A.md", "undo is cheap"), ("B.md", "the undo"), ("C.md", "the who")]);
        let required = |q: &str| index.plan(&Query::parse(q), None).required().count();
        assert_eq!(required("why does the undo "), 1);
        assert_eq!(required("the who "), 2);
        assert_eq!(required("\"the undo\""), 2);
        let plan = index.plan(&Query::parse("the undo "), None);
        let ranked = index.rank_all_words(&plan, None);
        assert_eq!(ranked.len(), 2);
    }
}
