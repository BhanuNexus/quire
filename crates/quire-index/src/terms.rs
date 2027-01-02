// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::hash::BuildHasher as _;

use hashbrown::HashTable;
use hashbrown::hash_table::Entry;

use crate::codec::{Reader, Writer};
use crate::tokenize::FastHash;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TermId(pub u32);

impl TermId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

const CHEAPER_TO_INSERT_THAN_TO_SORT: usize = 256;

#[derive(Debug, Default)]
pub(crate) struct Terms {
    names: Names,
    ids: HashTable<TermId>,
    sorted: Vec<TermId>,
    fresh: Vec<TermId>,
}

#[derive(Debug, Default)]
struct Names {
    text: String,
    ends: Vec<usize>,
}

impl Names {
    fn push(&mut self, name: &str) {
        self.text.push_str(name);
        self.ends.push(self.text.len());
    }

    fn get(&self, id: TermId) -> &str {
        let start = id.index().checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.text[start..self.ends[id.index()]]
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TermSet(Box<[u8]>);

impl TermSet {
    pub(crate) fn of(mut ids: Vec<TermId>) -> Self {
        ids.sort_unstable();
        let mut gaps = Writer::default();
        let mut before = 0;
        for id in ids {
            gaps.u64(u64::from(id.0 - before));
            before = id.0;
        }
        Self(gaps.buf.into())
    }

    pub fn iter(&self) -> impl Iterator<Item = TermId> + '_ {
        let mut gaps = Reader::new(&self.0);
        let mut id = 0;
        std::iter::from_fn(move || {
            id += gaps.u32()?;
            Some(TermId(id))
        })
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct TermCounts(Box<[u8]>);

impl std::fmt::Debug for TermCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl TermCounts {
    pub(crate) fn of(mut counts: Vec<(TermId, u32)>) -> Self {
        counts.sort_unstable();
        let mut gaps = Writer::default();
        let mut before = 0;
        for (id, n) in counts {
            gaps.u64(u64::from(id.0 - before));
            gaps.u64(u64::from(n));
            before = id.0;
        }
        Self(gaps.buf.into())
    }

    pub fn iter(&self) -> impl Iterator<Item = (TermId, u32)> + '_ {
        let mut gaps = Reader::new(&self.0);
        let mut id = 0;
        std::iter::from_fn(move || {
            id += gaps.u32()?;
            Some((TermId(id), gaps.u32()?))
        })
    }

    pub fn count_of(&self, term: TermId) -> u32 {
        self.iter().take_while(|(id, _)| *id <= term).find(|(id, _)| *id == term).map_or(0, |(_, n)| n)
    }
}

fn hash(term: &str) -> u64 {
    FastHash.hash_one(term)
}

impl Terms {
    pub(crate) fn intern(&mut self, term: &str) -> TermId {
        let names = &self.names;
        match self.ids.entry(hash(term), |id| names.get(*id) == term, |id| hash(names.get(*id))) {
            Entry::Occupied(known) => *known.get(),
            Entry::Vacant(free) => {
                let id = TermId(u32::try_from(self.names.ends.len()).expect("fewer than 2^32 distinct terms"));
                free.insert(id);
                self.names.push(term);
                self.fresh.push(id);
                id
            }
        }
    }

    pub(crate) fn settle(&mut self) {
        if self.fresh.is_empty() {
            return;
        }
        let names = &self.names;
        self.sorted.reserve(self.fresh.len());
        if self.fresh.len() <= CHEAPER_TO_INSERT_THAN_TO_SORT {
            for id in self.fresh.drain(..) {
                let at = self.sorted.partition_point(|other| names.get(*other) < names.get(id));
                self.sorted.insert(at, id);
            }
        } else {
            self.sorted.append(&mut self.fresh);
            self.sorted.sort_by(|a, b| names.get(*a).cmp(names.get(*b)));
        }
    }

    pub(crate) fn get(&self, term: &str) -> Option<TermId> {
        self.ids.find(hash(term), |id| self.names.get(*id) == term).copied()
    }

    pub(crate) fn name(&self, id: TermId) -> &str {
        if id.index() < self.len() { self.names.get(id) } else { "" }
    }

    pub(crate) fn with_prefix<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, TermId)> + 'a {
        let mut fresh: Vec<(&str, TermId)> =
            self.fresh.iter().map(|id| (self.name(*id), *id)).filter(|(t, _)| t.starts_with(prefix)).collect();
        fresh.sort_unstable();
        let mut fresh = fresh.into_iter().peekable();
        let first = self.sorted.partition_point(|id| self.name(*id) < prefix);
        let mut settled =
            self.sorted[first..].iter().map(|id| (self.name(*id), *id)).take_while(move |(t, _)| t.starts_with(prefix)).peekable();
        std::iter::from_fn(move || match settled.peek() {
            Some(s) => fresh.next_if(|f| f < s).or_else(|| settled.next()),
            None => fresh.next(),
        })
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, TermId)> {
        (0..).map(TermId).take(self.len()).map(|id| (self.names.get(id), id))
    }

    pub(crate) fn len(&self) -> usize {
        self.names.ends.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_terms_come_back_sorted_with_their_counts() {
        let counts = [(u32::MAX, 1), (0, u32::MAX), (7, 300), (200_000, 2)].map(|(id, n)| (TermId(id), n));
        let mut sorted = counts;
        sorted.sort_unstable();
        let packed = TermCounts::of(counts.to_vec());
        assert_eq!(packed.iter().collect::<Vec<_>>(), sorted);
        assert_eq!(TermSet::of(counts.map(|(id, _)| id).to_vec()).iter().collect::<Vec<_>>(), sorted.map(|(id, _)| id));
        assert_eq!([0, 7, 8, u32::MAX].map(|id| packed.count_of(TermId(id))), [u32::MAX, 300, 0, 1]);
        assert_eq!(TermSet::default().iter().next(), None);
    }

    #[test]
    fn words_settle_in_order_in_small_and_large_batches() {
        let mut terms = Terms::default();
        let mut want = std::collections::BTreeSet::new();
        for batch in [1, CHEAPER_TO_INSERT_THAN_TO_SORT + 1, CHEAPER_TO_INSERT_THAN_TO_SORT, 3] {
            for i in 0..batch {
                let word = format!("{}-{batch}", i * 7919 % 1000);
                terms.intern(&word);
                want.insert(word);
            }
            terms.settle();
            assert!(terms.with_prefix("").map(|(word, _)| word).eq(want.iter().map(String::as_str)), "after {batch} words");
        }
    }

    #[test]
    fn ids_are_stable_and_prefixes_sorted() {
        let mut t = Terms::default();
        let rope = t.intern("rope");
        assert_eq!(t.intern("ropes"), TermId(1));
        assert_eq!(t.intern("rope"), rope);
        t.intern("apple");
        assert_eq!(t.get("rope"), Some(rope));
        assert_eq!(t.get("pear"), None);
        assert_eq!(t.name(rope), "rope");
        let p: Vec<&str> = t.with_prefix("rop").map(|(s, _)| s).collect();
        assert_eq!(p, ["rope", "ropes"]);
        t.settle();
        for w in ["rop", "ropa", "roper", "ropez", "sail"] {
            t.intern(w);
        }
        let half: Vec<(String, TermId)> = t.with_prefix("rop").map(|(s, id)| (s.to_string(), id)).collect();
        assert_eq!(half.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["rop", "ropa", "rope", "roper", "ropes", "ropez"]);
        t.settle();
        assert_eq!(t.with_prefix("rop").map(|(s, id)| (s.to_string(), id)).collect::<Vec<_>>(), half);
        assert_eq!(t.len(), 8);
    }
}
