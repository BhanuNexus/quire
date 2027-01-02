// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use quire_index::Backlink;
use quire_intel::{LinkSuggestion, RelatedNote, UnlinkedMention};
use quire_vault::NotePath;

use super::Workspace;
use crate::document::DocId;

#[derive(Debug, Clone, Default)]
pub struct Insights {
    pub backlinks: Vec<Backlink>,
    pub unlinked: Vec<UnlinkedMention>,
    pub related: Vec<RelatedNote>,
    pub link_suggestions: Vec<LinkSuggestion>,
    pub tag_suggestions: Vec<(String, f32)>,
    pub summary: Vec<String>,
}

type InsightsKey = (DocId, u64, u64, u64);
pub(super) type InsightsCache = RefCell<Option<(InsightsKey, Rc<Insights>)>>;
pub(super) type InsightsJob = RefCell<Option<(InsightsKey, Arc<std::sync::Mutex<Option<Insights>>>)>>;

const INSIGHTS_SYNC_BYTES: usize = 64 * 1024;

impl Workspace {
    pub fn insights(&self) -> Rc<Insights> {
        let Some(doc) = self.active_doc() else {
            return Rc::default();
        };
        let key = (doc.id, self.index.version(), self.index.semantic_version(), self.features.secure.locked_version);
        if let Some((k, v)) = &*self.insights_cache.borrow()
            && *k == key
        {
            return Rc::clone(v);
        }
        let text = doc.text();
        let path = doc.path.clone();
        let large = doc.large;
        let plain = doc.extracted().plain.clone();
        if text.len() <= INSIGHTS_SYNC_BYTES {
            let ix = self.index.read();
            let mut ins = compute_insights(&ix, self.index.semantic().as_deref(), path.as_ref(), &text, &plain, large);
            drop(ix);
            self.add_overlay_insights(&mut ins, path.as_ref());
            let rc = Rc::new(ins);
            *self.insights_cache.borrow_mut() = Some((key, Rc::clone(&rc)));
            return rc;
        }
        let mut job = self.insights_job.borrow_mut();
        let done = job.as_ref().filter(|(k, _)| *k == key).and_then(|(_, slot)| slot.lock().ok()?.take());
        if let Some(mut ins) = done {
            *job = None;
            self.add_overlay_insights(&mut ins, path.as_ref());
            let rc = Rc::new(ins);
            *self.insights_cache.borrow_mut() = Some((key, Rc::clone(&rc)));
            return rc;
        }
        if job.as_ref().is_none_or(|(k, _)| *k != key) {
            let slot = Arc::new(std::sync::Mutex::new(None));
            let (out, index, semantic, text) = (Arc::clone(&slot), self.index.shared(), self.index.semantic(), text.to_string());
            std::thread::Builder::new()
                .name("quire-similar".into())
                .spawn(move || {
                    quire_index::background::lower_priority();
                    let ix = index.read().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let ins = compute_insights(&ix, semantic.as_deref(), path.as_ref(), &text, &plain, large);
                    if let Ok(mut o) = out.lock() {
                        *o = Some(ins);
                    }
                })
                .expect("the system starts a thread");
            *job = Some((key, slot));
        }
        match &*self.insights_cache.borrow() {
            Some((k, v)) if k.0 == key.0 => Rc::clone(v),
            _ => Rc::default(),
        }
    }

    fn add_overlay_insights(&self, ins: &mut Insights, path: Option<&NotePath>) {
        if let Some(p) = path {
            ins.backlinks.extend(self.overlay_backlinks(p));
        }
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

fn compute_insights(
    ix: &quire_index::Index,
    semantic: Option<&quire_index::semantic::SemanticIndex>,
    path: Option<&NotePath>,
    text: &str,
    plain: &str,
    large: bool,
) -> Insights {
    let mut ins = Insights::default();
    if let Some(path) = path {
        ins.backlinks = ix.backlinks(path).to_vec();
        ins.unlinked = quire_intel::unlinked_mentions(ix, path);
        ins.related = quire_intel::related_notes_with(ix, semantic, path, 6);
        ins.tag_suggestions = quire_intel::suggest_tags(ix, path, 5);
    }
    if !large {
        ins.link_suggestions = quire_intel::suggest_links(text, ix, path).into_iter().take(20).collect();
        ins.summary = quire_intel::summarize(plain, 3);
    }
    ins
}
