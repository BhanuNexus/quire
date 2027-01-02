// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use quire_vault::NotePath;

use crate::plan::{edits_allowed, within_edits};
use crate::record::NoteRecord;
use crate::tokenize::{fold_into, fold_str, is_stopword};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameMatch {
    NothingTyped,
    AsTyped,
    NearSpelling,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickOpenHit {
    pub path: NotePath,
    pub title: String,
    pub name_match: NameMatch,
    pub score: u32,
    pub indices: Vec<u32>,
}

const fn above_a_folder_match(name_score: u32) -> u32 {
    name_score + name_score / 2
}

pub(crate) fn quick_open<'a>(records: impl Iterator<Item = &'a NoteRecord>, query: &str, limit: usize) -> Vec<QuickOpenHit> {
    let mut config = Config::DEFAULT.match_paths();
    config.normalize = true;
    let mut matcher = Matcher::new(config);
    let pattern = Pattern::parse(&fold_str(query), CaseMatching::Ignore, Normalization::Smart);
    let mut buf = Vec::new();
    let mut hits: Vec<QuickOpenHit> = Vec::new();
    for rec in records {
        if query.trim().is_empty() {
            hits.push(QuickOpenHit {
                path: rec.path.clone(),
                title: rec.title.clone(),
                name_match: NameMatch::NothingTyped,
                score: 0,
                indices: vec![],
            });
            continue;
        }
        let mut indices = Vec::new();
        let mut path_score = pattern.indices(Utf32Str::new(rec.path.without_ext(), &mut buf), &mut matcher, &mut indices);
        if path_score.is_none() && !rec.path.without_ext().is_ascii() {
            let (folded, original_index) = crate::tokenize::fold(rec.path.without_ext());
            let mut folded_indices = Vec::new();
            path_score = pattern.indices(Utf32Str::new(&folded, &mut buf), &mut matcher, &mut folded_indices);
            indices = folded_indices.into_iter().filter_map(|i| original_index.get(i as usize).copied()).collect();
        }
        let name_score = std::iter::once(rec.name.as_str())
            .chain(rec.title.as_str().split('\n').take(1))
            .chain(rec.aliases.iter().map(String::as_str))
            .filter_map(|s| {
                pattern
                    .score(Utf32Str::new(s, &mut buf), &mut matcher)
                    .or_else(|| (!s.is_ascii()).then(|| fold_str(s)).and_then(|f| pattern.score(Utf32Str::new(&f, &mut buf), &mut matcher)))
            })
            .max()
            .map(above_a_folder_match);
        if let Some(score) = path_score.into_iter().chain(name_score).max() {
            indices.sort_unstable();
            indices.dedup();
            hits.push(QuickOpenHit { path: rec.path.clone(), title: rec.title.clone(), name_match: NameMatch::AsTyped, score, indices });
        }
    }
    hits.sort_by(|a, b| {
        b.score.cmp(&a.score).then_with(|| a.path.as_str().len().cmp(&b.path.as_str().len())).then_with(|| a.path.cmp(&b.path))
    });
    hits.truncate(limit);
    hits
}

fn words_of(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

struct Typed {
    words: Vec<Vec<char>>,
    unfinished: bool,
}

impl Typed {
    fn new(query: &str) -> Self {
        let folded = fold_str(query);
        let words = words_of(&folded).filter(|w| !is_stopword(w)).map(|w| w.chars().collect()).collect();
        Self { words, unfinished: folded.ends_with(char::is_alphanumeric) }
    }

    fn edits_to(&self, at: usize, name_word: &str) -> Option<usize> {
        let letters = &self.words[at];
        let most = edits_allowed(letters);
        let fewest =
            |word: &str| within_edits(letters, word, most).then(|| (0..most).find(|&n| within_edits(letters, word, n)).unwrap_or(most));
        let whole = fewest(name_word);
        let typing_it = self.unfinished && at + 1 == self.words.len() && name_word.starts_with(letters[0]);
        if whole == Some(0) || !typing_it {
            return whole;
        }
        let starts =
            (letters.len() - most..=letters.len() + most).filter_map(|n| name_word.char_indices().nth(n).map(|(end, _)| &name_word[..end]));
        starts.filter_map(fewest).chain(whole).min()
    }

    fn edits_to_name(&self, name: &str, word: &mut String) -> Option<usize> {
        let mut best: Vec<Option<usize>> = vec![None; self.words.len()];
        for name_word in words_of(name) {
            fold_into(name_word, word);
            for (at, best) in best.iter_mut().enumerate() {
                *best = best.iter().copied().chain(self.edits_to(at, word)).min();
            }
        }
        best.into_iter().sum()
    }
}

pub(crate) fn misspelled<'a>(records: impl Iterator<Item = &'a NoteRecord>, query: &str, limit: usize) -> Vec<QuickOpenHit> {
    let typed = Typed::new(query);
    if typed.words.is_empty() {
        return Vec::new();
    }
    let mut word = String::new();
    let mut near: Vec<(usize, &NoteRecord)> = Vec::new();
    for rec in records {
        let title = Some(rec.title.as_str()).filter(|title| *title != rec.name);
        let names = std::iter::once(rec.name.as_str()).chain(title).chain(rec.aliases.iter().map(String::as_str));
        if let Some(edits) = names.filter_map(|name| typed.edits_to_name(name, &mut word)).min() {
            near.push((edits, rec));
        }
    }
    near.sort_by_key(|(edits, rec)| (*edits, rec.path.as_str().len(), &rec.path));
    let hit = |rec: &NoteRecord| QuickOpenHit {
        path: rec.path.clone(),
        title: rec.title.clone(),
        name_match: NameMatch::NearSpelling,
        score: 0,
        indices: Vec::new(),
    };
    near.into_iter().take(limit).map(|(_, rec)| hit(rec)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(query: &str) -> Vec<String> {
        let notes = [
            ("Kubernetes cluster.md", ""),
            ("Work/Budget.md", ""),
            ("Work/Budget archive.md", ""),
            ("Łódź weekend.md", ""),
            ("Rota.md", "---\naliases: [Pager duty]\n---\n"),
            ("Cat.md", ""),
        ];
        let records: Vec<NoteRecord> = notes.iter().map(|(p, t)| NoteRecord::from_source(NotePath::new(*p), t)).collect();
        misspelled(records.iter(), query, 10).into_iter().map(|h| h.path.to_string()).collect()
    }

    #[test]
    fn misspelled_names_are_found_nearest_first() {
        assert_eq!(found("kubrenetes"), ["Kubernetes cluster.md"]);
        assert_eq!(found("bugdet"), ["Work/Budget.md", "Work/Budget archive.md"]);
        assert_eq!(found("budget archvie"), ["Work/Budget archive.md"]);
        assert_eq!(found("lodz wekend"), ["Łódź weekend.md"]);
        assert_eq!(found("pagre dutty"), ["Rota.md"]);
    }

    #[test]
    fn a_misspelled_name_is_found_while_it_is_typed() {
        assert_eq!(found("kubrene"), ["Kubernetes cluster.md"]);
        assert_eq!(found("kubrene "), [] as [&str; 0]);
    }

    #[test]
    fn short_and_unrelated_words_find_nothing() {
        for query in ["cta", "cst", "zeppelin", "the", "budget zeppelin", ""] {
            assert_eq!(found(query), [] as [&str; 0], "{query}");
        }
    }
}
