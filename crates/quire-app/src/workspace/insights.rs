// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use quire_index::Backlink;
use quire_intel::{LinkSuggestion, RelatedNote, UnlinkedMention};
use quire_vault::NotePath;

use super::Workspace;
use crate::document::{DocId, Document};

#[derive(Debug, Clone, Default)]
pub struct Insights {
    pub backlinks: Vec<Backlink>,
    pub unlinked: Vec<UnlinkedMention>,
    pub related: Vec<RelatedNote>,
    pub link_suggestions: Vec<LinkSuggestion>,
    pub tag_suggestions: Vec<(String, f32)>,
    pub summary: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct InsightsKey {
    doc: DocId,
    index_version: u64,
    semantic_version: u64,
    locked_notes_version: u64,
}

pub(super) type InsightsCache = RefCell<Option<(InsightsKey, Rc<Insights>)>>;

#[derive(Debug)]
pub(super) struct InsightsJob {
    key: InsightsKey,
    finished: Arc<Mutex<Option<Insights>>>,
}

const MAX_BYTES_ON_THE_UI_THREAD: usize = 64 * 1024;
const MAX_RELATED_NOTES: usize = 6;
const MAX_TAG_SUGGESTIONS: usize = 5;
const MAX_LINK_SUGGESTIONS: usize = 20;
const SUMMARY_SENTENCES: usize = 3;

impl Workspace {
    pub fn insights(&self) -> Rc<Insights> {
        let Some(doc) = self.active_doc() else {
            return Rc::default();
        };
        let key = InsightsKey {
            doc: doc.id,
            index_version: self.index.version(),
            semantic_version: self.index.semantic_version(),
            locked_notes_version: self.features.secure.locked_version,
        };
        if let Some((cached_key, insights)) = &*self.insights_cache.borrow()
            && *cached_key == key
        {
            return Rc::clone(insights);
        }
        if doc.text().len() <= MAX_BYTES_ON_THE_UI_THREAD {
            let insights = InsightsInput::of(doc).compute(&self.index.read(), self.index.semantic().as_deref());
            return self.cache_insights(key, insights, doc.path.as_ref());
        }
        let mut job = self.insights_job.borrow_mut();
        let finished = job.as_ref().filter(|job| job.key == key).and_then(|job| job.finished.lock().ok()?.take());
        if let Some(insights) = finished {
            *job = None;
            return self.cache_insights(key, insights, doc.path.as_ref());
        }
        if job.as_ref().is_none_or(|job| job.key != key) {
            *job = Some(self.start_insights_job(key, InsightsInput::of(doc)));
        }
        match &*self.insights_cache.borrow() {
            Some((shown, insights)) if shown.doc == key.doc => Rc::clone(insights),
            _ => Rc::default(),
        }
    }

    fn cache_insights(&self, key: InsightsKey, mut insights: Insights, path: Option<&NotePath>) -> Rc<Insights> {
        if let Some(path) = path {
            insights.backlinks.extend(self.overlay_backlinks(path));
        }
        let insights = Rc::new(insights);
        *self.insights_cache.borrow_mut() = Some((key, Rc::clone(&insights)));
        insights
    }

    fn start_insights_job(&self, key: InsightsKey, input: InsightsInput) -> InsightsJob {
        let finished = Arc::new(Mutex::new(None));
        let (out, index, semantic) = (Arc::clone(&finished), self.index.shared(), self.index.semantic());
        std::thread::Builder::new()
            .name("quire-similar".into())
            .spawn(move || {
                quire_index::background::lower_priority();
                let ix = index.read().unwrap_or_else(PoisonError::into_inner);
                let insights = input.compute(&ix, semantic.as_deref());
                if let Ok(mut out) = out.lock() {
                    *out = Some(insights);
                }
            })
            .expect("the system starts a thread");
        InsightsJob { key, finished }
    }

    pub fn insights_pending(&self) -> bool {
        self.insights_job.borrow().is_some()
    }

    pub(crate) fn clear_note_caches(&self) {
        *self.insights_cache.borrow_mut() = None;
        self.view_cache.clear();
        self.features.tasks.agenda.borrow_mut().take();
    }
}

struct InsightsInput {
    path: Option<NotePath>,
    text: String,
    plain: String,
    is_large: bool,
}

impl InsightsInput {
    fn of(doc: &Document) -> Self {
        Self { path: doc.path.clone(), text: doc.text().to_string(), plain: doc.extracted().plain.clone(), is_large: doc.large }
    }

    fn compute(&self, ix: &quire_index::Index, semantic: Option<&quire_index::semantic::SemanticIndex>) -> Insights {
        let mut insights = Insights::default();
        if let Some(path) = &self.path {
            insights.backlinks = ix.backlinks(path).to_vec();
            insights.unlinked = quire_intel::unlinked_mentions(ix, path);
            insights.related = quire_intel::related_notes_with(ix, semantic, path, MAX_RELATED_NOTES);
            insights.tag_suggestions = quire_intel::suggest_tags(ix, path, MAX_TAG_SUGGESTIONS);
        }
        if !self.is_large {
            let links = quire_intel::suggest_links(&self.text, ix, self.path.as_ref());
            insights.link_suggestions = links.into_iter().take(MAX_LINK_SUGGESTIONS).collect();
            insights.summary = quire_intel::summarize(&self.plain, SUMMARY_SENTENCES);
        }
        insights
    }
}
