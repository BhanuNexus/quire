// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use crate::fulltext::{DocId, FullText};
use crate::index::Index;
use crate::plan::{Group, Plan};
use crate::record::NoteRecord;
use crate::tokenize::{fold_str, is_stopword, tokens};

const NAMED: f32 = 3.0;
const HEADED: f32 = 2.0;
const ADJACENT: f32 = 0.6;
const NAMED_POOL: usize = 200;
const ADJACENT_POOL: usize = 50;
const LONGEST_HEADING_LIST: usize = 200;
const LONGEST_SCANNED_TEXT: usize = 64 * 1024;
const WIDEST_GAP: usize = 3;

pub(crate) fn name_match(groups: &[&Group], name: &str) -> f32 {
    let mut words: Vec<String> = tokens(name).collect();
    if words.iter().any(|w| !is_stopword(w)) {
        words.retain(|w| !is_stopword(w));
    }
    if words.is_empty() || groups.is_empty() {
        return 0.0;
    }
    let matched: f32 = groups.iter().map(|g| words.iter().map(|w| g.weight_of(w)).fold(0.0, f32::max)).sum();
    2.0 * matched / (groups.len() + words.len()) as f32
}

fn follows(text: &str, next: &Group) -> bool {
    let rest = text.trim_start_matches(char::is_alphanumeric);
    let gap = rest.chars().take_while(|c| !c.is_alphanumeric()).count();
    gap <= WIDEST_GAP && next.starts(rest.trim_start_matches(|c: char| !c.is_alphanumeric()))
}

fn adjacent_pairs(groups: &[&Group], text: &str) -> usize {
    groups.windows(2).filter(|pair| pair[0].places_in(text).any(|end| follows(&text[end..], pair[1]))).count()
}

fn name_bonus(groups: &[&Group], rec: &NoteRecord) -> f32 {
    let names = [rec.name.as_str(), rec.title.as_str()].into_iter().chain(rec.aliases.iter().map(String::as_str));
    let named = names.map(|n| name_match(groups, n)).fold(0.0, f32::max);
    let headed = rec.headings.iter().take(LONGEST_HEADING_LIST).map(|h| name_match(groups, &h.text)).fold(0.0, f32::max);
    (NAMED * named * named).max(HEADED * headed * headed)
}

impl Index {
    pub(crate) fn emphasise(&self, ft: &FullText, plan: &Plan, mut ranked: Vec<(DocId, f32)>) -> Vec<(DocId, f32)> {
        let groups: Vec<&Group> = plan.required().collect();
        if groups.is_empty() {
            return ranked;
        }
        let pool = NAMED_POOL.min(ranked.len());
        if pool < ranked.len() {
            ranked.select_nth_unstable_by(pool, |a, b| ft.by_rank(*a, *b));
        }
        ranked[..pool].sort_by(|a, b| ft.by_rank(*a, *b));
        for (place, (id, score)) in ranked[..pool].iter_mut().enumerate() {
            let Some(rec) = ft.path_of(*id).and_then(|p| self.get(p)) else { continue };
            let mut bonus = name_bonus(&groups, rec);
            if groups.len() > 1 && place < ADJACENT_POOL {
                let prose = self.plain_start(&rec.path, LONGEST_SCANNED_TEXT);
                let start = &prose[..prose.floor_char_boundary(LONGEST_SCANNED_TEXT)];
                let pairs = adjacent_pairs(&groups, &fold_str(start));
                bonus += ADJACENT * pairs as f32 / (groups.len() - 1) as f32;
            }
            *score *= 1.0 + bonus;
        }
        ranked
    }
}
