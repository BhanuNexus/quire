// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use quire_vault::NotePath;

use crate::record::NoteRecord;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickOpenHit {
    pub path: NotePath,
    pub title: String,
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
    let pattern = Pattern::parse(&crate::tokenize::fold_str(query), CaseMatching::Ignore, Normalization::Smart);
    let mut buf = Vec::new();
    let mut hits: Vec<QuickOpenHit> = Vec::new();
    for rec in records {
        if query.trim().is_empty() {
            hits.push(QuickOpenHit { path: rec.path.clone(), title: rec.title.clone(), score: 0, indices: vec![] });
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
                pattern.score(Utf32Str::new(s, &mut buf), &mut matcher).or_else(|| {
                    (!s.is_ascii())
                        .then(|| crate::tokenize::fold_str(s))
                        .and_then(|f| pattern.score(Utf32Str::new(&f, &mut buf), &mut matcher))
                })
            })
            .max()
            .map(above_a_folder_match);
        if let Some(score) = path_score.into_iter().chain(name_score).max() {
            indices.sort_unstable();
            indices.dedup();
            hits.push(QuickOpenHit { path: rec.path.clone(), title: rec.title.clone(), score, indices });
        }
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.as_str().len().cmp(&b.path.as_str().len())));
    hits.truncate(limit);
    hits
}
