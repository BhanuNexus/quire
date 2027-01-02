// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::{Arc, Mutex};

use quire_vault::NotePath;

use crate::fulltext::{DocId, SearchHit};
use crate::index::Index;

pub type Visible = Arc<dyn Fn(&NotePath, &[String], bool) -> Option<bool> + Send + Sync>;

pub fn visible(f: impl Fn(&NotePath, &[String]) -> bool + Send + Sync + 'static) -> Visible {
    Arc::new(move |p: &NotePath, tags: &[String], _: bool| Some(f(p, tags)))
}

pub type ScopeKey = [u8; 32];

pub const MAX_SCOPES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Slot {
    #[default]
    Free,
    Hidden,
    Member,
}

#[derive(Debug, Clone, Default)]
pub struct DocStats {
    slots: Vec<Slot>,
    lens: Vec<f32>,
    n: usize,
    hidden: usize,
    total_len: f64,
}

impl DocStats {
    pub const fn n(&self) -> usize {
        self.n
    }

    pub const fn hidden(&self) -> usize {
        self.hidden
    }

    pub const fn total_len(&self) -> f64 {
        self.total_len
    }

    pub fn contains(&self, id: DocId) -> bool {
        self.slots.get(id.index()) == Some(&Slot::Member)
    }

    pub const fn heap_bytes(&self) -> usize {
        self.lens.capacity() * size_of::<f32>() + self.slots.capacity() * size_of::<Slot>()
    }

    fn set(&mut self, id: DocId, slot: Slot, len: f32) {
        let i = id.index();
        if i >= self.slots.len() {
            if slot == Slot::Free {
                return;
            }
            self.slots.resize(i + 1, Slot::Free);
            self.lens.resize(i + 1, 0.0);
        }
        match self.slots[i] {
            Slot::Member => {
                self.n -= 1;
                self.total_len -= f64::from(self.lens[i]);
            }
            Slot::Hidden => self.hidden -= 1,
            Slot::Free => {}
        }
        self.slots[i] = slot;
        self.lens[i] = if slot == Slot::Member { len } else { 0.0 };
        match slot {
            Slot::Member => {
                self.n += 1;
                self.total_len += f64::from(len);
            }
            Slot::Hidden => self.hidden += 1,
            Slot::Free => {}
        }
    }
}

#[derive(Clone)]
pub struct Scope {
    visible: Visible,
    build: u64,
    notes: DocStats,
    pages: DocStats,
    undecided_notes: Vec<DocId>,
    undecided_pages: bool,
    verdict: Verdict,
}

#[derive(Default)]
struct Verdict(Mutex<Option<(FitKey, bool)>>);

impl Clone for Verdict {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl Verdict {
    fn clear(&mut self) {
        *self.0.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FitKey {
    fitted: usize,
    build: u64,
    left_but_still_fitted: usize,
}

impl std::fmt::Debug for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scope")
            .field("build", &self.build)
            .field("notes", &self.notes.n)
            .field("pages", &self.pages.n)
            .finish_non_exhaustive()
    }
}

fn page_file(key: &NotePath) -> Option<NotePath> {
    key.as_str().rsplit_once("#page=").map(|(p, _)| NotePath::new(p))
}

impl Scope {
    pub fn build(ix: &Index, visible: Visible) -> Self {
        let mut s = Self {
            visible,
            build: ix.build(),
            notes: DocStats::default(),
            pages: DocStats::default(),
            undecided_notes: Vec::new(),
            undecided_pages: false,
            verdict: Verdict::default(),
        };
        let ids: Vec<DocId> = (0..ix.fulltext().doc_slots()).filter_map(|i| u32::try_from(i).ok().map(DocId)).collect();
        s.patch_notes(ix, &ids, true);
        s.rebuild_pages(ix, true);
        s
    }

    fn refresh(&mut self, ix: &Index, visible: Visible) {
        self.visible = visible;
        if self.undecided_notes.is_empty() && !self.undecided_pages {
            return;
        }
        let ids = std::mem::take(&mut self.undecided_notes);
        self.patch_notes(ix, &ids, true);
        if self.undecided_pages {
            self.rebuild_pages(ix, true);
        }
    }

    pub const fn undecided(&self) -> bool {
        !self.undecided_notes.is_empty() || self.undecided_pages
    }

    pub(crate) fn may_use(&self, fit: &FitSet) -> bool {
        let key = fit.key();
        let mut cached = self.verdict.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((k, yes)) = *cached
            && k == key
        {
            return yes;
        }
        let yes = fit.still_indexed.iter().all(|id| self.notes.contains(*id))
            && fit.left_but_still_fitted.iter().all(|p| (self.visible)(p, &[], true).unwrap_or(false));
        *cached = Some((key, yes));
        yes
    }

    fn note_slot(&self, ix: &Index, id: DocId, may_read_vault: bool) -> Option<(Slot, f32)> {
        let ft = ix.fulltext();
        let (Some(path), Some(len)) = (ft.path_of(id), ft.doc_len(id)) else { return Some((Slot::Free, 0.0)) };
        let tags = ix.get(path).map_or(&[][..], |r| r.tags.as_slice());
        Some(if (self.visible)(path, tags, may_read_vault)? { (Slot::Member, len) } else { (Slot::Hidden, 0.0) })
    }

    pub(crate) fn patch_notes(&mut self, ix: &Index, ids: &[DocId], may_read_vault: bool) {
        self.verdict.clear();
        for id in ids {
            self.undecided_notes.retain(|u| u != id);
            if let Some((slot, len)) = self.note_slot(ix, *id, may_read_vault) {
                self.notes.set(*id, slot, len);
            } else {
                self.notes.set(*id, Slot::Hidden, 0.0);
                self.undecided_notes.push(*id);
            }
        }
    }

    pub(crate) fn rebuild_pages(&mut self, ix: &Index, may_read_vault: bool) {
        self.verdict.clear();
        let at = ix.attachment_fulltext();
        let mut pages = DocStats::default();
        self.undecided_pages = false;
        for i in 0..at.doc_slots() {
            let id = DocId(u32::try_from(i).unwrap_or(u32::MAX));
            let (Some(file), Some(len)) = (at.path_of(id).and_then(page_file), at.doc_len(id)) else { continue };
            match (self.visible)(&file, &[], may_read_vault) {
                Some(true) => pages.set(id, Slot::Member, len),
                Some(false) => pages.set(id, Slot::Hidden, 0.0),
                None => {
                    pages.set(id, Slot::Hidden, 0.0);
                    self.undecided_pages = true;
                }
            }
        }
        self.pages = pages;
    }

    pub const fn build_of(&self) -> u64 {
        self.build
    }

    pub const fn notes(&self) -> &DocStats {
        &self.notes
    }

    pub const fn pages(&self) -> &DocStats {
        &self.pages
    }

    pub const fn hides_nothing(&self) -> bool {
        self.notes.hidden == 0 && self.pages.hidden == 0
    }

    pub const fn heap_bytes(&self) -> usize {
        self.notes.heap_bytes() + self.pages.heap_bytes()
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ScopeRead<'a> {
    Full,
    View(&'a Scope),
}

impl<'a> ScopeRead<'a> {
    pub(crate) const fn notes(self) -> Option<&'a DocStats> {
        match self {
            Self::Full => None,
            Self::View(s) => Some(&s.notes),
        }
    }

    pub(crate) const fn pages(self) -> Option<&'a DocStats> {
        match self {
            Self::Full => None,
            Self::View(s) => Some(&s.pages),
        }
    }

    pub fn has_note(self, ix: &Index, p: &NotePath) -> bool {
        match self {
            Self::Full => true,
            Self::View(s) => ix.doc_id(p).is_some_and(|id| s.notes.contains(id)),
        }
    }

    pub fn has_file(self, p: &NotePath) -> bool {
        match self {
            Self::Full => true,
            Self::View(s) => (s.visible)(p, &[], true).unwrap_or(false),
        }
    }

    pub const fn meaning(self) -> bool {
        match self {
            Self::Full => true,
            Self::View(s) => s.hides_nothing(),
        }
    }
}

impl Index {
    pub fn search_in(&self, query: &str, limit: usize, scope: ScopeRead<'_>) -> Vec<SearchHit> {
        self.search_ranked(query, limit, scope.notes(), &|p| scope.has_note(self, p))
    }

    pub fn idf_in(&self, term: &str, scope: ScopeRead<'_>) -> Option<f32> {
        self.fulltext.term_idf_in(term, scope.notes())
    }

    pub fn len_in(&self, scope: ScopeRead<'_>) -> usize {
        scope.notes().map_or_else(|| self.len(), DocStats::n)
    }
}

#[derive(Debug)]
pub(crate) struct FitSet {
    fitted: Arc<[NotePath]>,
    build: u64,
    still_indexed: Vec<DocId>,
    left_but_still_fitted: Vec<NotePath>,
}

impl FitSet {
    pub(crate) fn of(model: &Arc<crate::semantic::SemanticIndex>, ix: &Index) -> Self {
        let (mut ids, mut left_but_still_fitted) = (Vec::new(), Vec::new());
        for p in model.fitted() {
            match ix.doc_id(p) {
                Some(id) => ids.push(id),
                None => left_but_still_fitted.push(p.clone()),
            }
        }
        ids.sort_unstable();
        Self { fitted: model.fitted_arc(), build: ix.build(), still_indexed: ids, left_but_still_fitted }
    }

    pub(crate) fn is_for(&self, model: &Arc<crate::semantic::SemanticIndex>, ix: &Index) -> bool {
        self.build == ix.build() && Arc::ptr_eq(&self.fitted, &model.fitted_arc())
    }

    fn key(&self) -> FitKey {
        FitKey {
            fitted: Arc::as_ptr(&self.fitted).cast::<NotePath>() as usize,
            build: self.build,
            left_but_still_fitted: self.left_but_still_fitted.len(),
        }
    }

    pub(crate) fn removed(&mut self, build: u64, id: DocId, path: &NotePath) {
        if self.build == build
            && let Ok(i) = self.still_indexed.binary_search(&id)
        {
            self.still_indexed.remove(i);
            self.left_but_still_fitted.push(path.clone());
        }
    }
}

struct Entry {
    key: ScopeKey,
    scope: Arc<Scope>,
    used: u64,
}

#[derive(Default)]
pub(crate) struct Scopes {
    list: Vec<Entry>,
    clock: u64,
    pub(crate) fit: Option<FitSet>,
}

impl Scopes {
    pub(crate) fn get(&mut self, key: &ScopeKey, ix: &Index, visible: &Visible) -> Option<Arc<Scope>> {
        self.clock += 1;
        let clock = self.clock;
        let e = self.list.iter_mut().find(|e| e.key == *key && e.scope.build == ix.build())?;
        e.used = clock;
        Arc::make_mut(&mut e.scope).refresh(ix, Arc::clone(visible));
        Some(Arc::clone(&e.scope))
    }

    pub(crate) fn insert(&mut self, key: ScopeKey, scope: Arc<Scope>) -> Arc<Scope> {
        self.clock += 1;
        let clock = self.clock;
        if let Some(e) = self.list.iter_mut().find(|e| e.key == key) {
            if e.scope.build != scope.build {
                e.scope = scope;
            }
            e.used = clock;
            return Arc::clone(&e.scope);
        }
        if self.list.len() >= MAX_SCOPES
            && let Some(i) = self.list.iter().enumerate().min_by_key(|(_, e)| e.used).map(|(i, _)| i)
        {
            self.list.swap_remove(i);
        }
        self.list.push(Entry { key, scope: Arc::clone(&scope), used: clock });
        scope
    }

    pub(crate) fn patch(&mut self, ix: &Index, ids: &[DocId], pages: bool) {
        for e in &mut self.list {
            if e.scope.build != ix.build() {
                continue;
            }
            let s = Arc::make_mut(&mut e.scope);
            s.patch_notes(ix, ids, false);
            if pages {
                s.rebuild_pages(ix, false);
            }
        }
    }

    pub(crate) const fn len(&self) -> usize {
        self.list.len()
    }
}

#[cfg(test)]
#[path = "scope_tests.rs"]
mod tests;
