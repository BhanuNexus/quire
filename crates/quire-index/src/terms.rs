// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, HashMap};
use std::ops::Bound;
use std::sync::Arc;

use crate::tokenize::FastHash;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TermId(pub u32);

impl TermId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Default)]
pub(crate) struct Terms {
    by_id: Vec<Arc<str>>,
    ids: HashMap<Arc<str>, TermId, FastHash>,
    sorted: BTreeMap<Arc<str>, TermId>,
    fresh: Vec<TermId>,
}

impl Terms {
    pub(crate) fn intern(&mut self, term: &str) -> TermId {
        if let Some(&id) = self.ids.get(term) {
            return id;
        }
        let id = TermId(u32::try_from(self.by_id.len()).expect("fewer than 2^32 distinct terms"));
        let key: Arc<str> = Arc::from(term);
        self.by_id.push(Arc::clone(&key));
        self.ids.insert(key, id);
        self.fresh.push(id);
        id
    }

    pub(crate) fn settle(&mut self) {
        let fresh = std::mem::take(&mut self.fresh).into_iter().map(|id| (Arc::clone(&self.by_id[id.index()]), id));
        if self.sorted.is_empty() {
            self.sorted = fresh.collect();
        } else {
            self.sorted.extend(fresh);
        }
    }

    pub(crate) fn get(&self, term: &str) -> Option<TermId> {
        self.ids.get(term).copied()
    }

    pub(crate) fn name(&self, id: TermId) -> &str {
        self.by_id.get(id.index()).map_or("", |s| s)
    }

    pub(crate) fn with_prefix<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, TermId)> + 'a {
        let mut fresh: Vec<(&str, TermId)> =
            self.fresh.iter().map(|id| (self.name(*id), *id)).filter(|(t, _)| t.starts_with(prefix)).collect();
        fresh.sort_unstable();
        let mut fresh = fresh.into_iter().peekable();
        let mut settled = self
            .sorted
            .range::<str, _>((Bound::Included(prefix), Bound::Unbounded))
            .take_while(move |(t, _)| t.starts_with(prefix))
            .map(|(t, id)| (&**t, *id))
            .peekable();
        std::iter::from_fn(move || match settled.peek() {
            Some(s) => fresh.next_if(|f| f < s).or_else(|| settled.next()),
            None => fresh.next(),
        })
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, TermId)> {
        self.by_id.iter().zip(0..).map(|(term, id)| (&**term, TermId(id)))
    }

    pub(crate) fn len(&self) -> usize {
        self.by_id.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
