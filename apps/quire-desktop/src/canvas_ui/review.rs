// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::{Duration, Instant};

use egui::RichText;
use quire_app::Workspace;
use quire_app::agent::{ProposalFilter, ProposalStatus};
use quire_app::vault::NotePath;
use quire_app::workspace::UiRequest;
use quire_canvas::ops;

use crate::design::tokens::font;
use crate::panels::PanelOut;
use crate::registry::FeatureUi;
use crate::theme::Palette;

struct Suggestion {
    title: String,
    changes_in_words: Vec<String>,
}

struct SuggestionsShown {
    path: NotePath,
    revision: u64,
    worked_out_at: Instant,
    suggestions: Vec<Suggestion>,
}

const WORKED_OUT_AGAIN_AFTER: Duration = Duration::from_secs(2);
const SUGGESTIONS_SHOWN: usize = 3;
const CHANGES_SHOWN: usize = 8;

#[derive(Default)]
pub(crate) struct CanvasUi {
    review: Option<SuggestionsShown>,
}

fn is_canvas(p: &NotePath) -> bool {
    p.as_str().to_ascii_lowercase().ends_with(".canvas")
}

pub(crate) fn banner_available(ws: &Workspace) -> bool {
    ws.active_doc().and_then(|d| d.path.as_ref()).is_some_and(is_canvas)
}

fn suggestions(ws: &Workspace, path: &NotePath, current: &str) -> Vec<Suggestion> {
    let Some(store) = ws.agent_store() else { return Vec::new() };
    let filter = ProposalFilter { status: Some(ProposalStatus::Pending), path: Some(path.clone()), ..ProposalFilter::default() };
    let before = quire_canvas::parse(current).unwrap_or_default();
    store
        .proposals(&filter)
        .into_iter()
        .filter_map(|s| {
            let p = store.proposal(&s.id)?;
            let new_text = p
                .changes
                .iter()
                .find(|c| c.path.as_ref() == Some(path) && c.state.is_none())
                .and_then(|c| c.new_text.clone().or_else(|| c.text.clone()))?;
            let after = quire_canvas::parse(&new_text).ok()?;
            let changes_in_words = ops::diff(&before, &after).iter().map(ops::Change::describe).collect();
            Some(Suggestion { title: format!("{} · {}", p.actor.label, p.title), changes_in_words })
        })
        .collect()
}

pub(crate) fn banner(ui: &mut egui::Ui, ws: &mut Workspace, st: &mut FeatureUi, pal: &Palette) -> PanelOut {
    let out = PanelOut::default();
    let Some(doc) = ws.active_doc() else { return out };
    let Some(path) = doc.path.clone() else { return out };
    let revision = doc.revision();
    let is_current = |s: &SuggestionsShown| s.path == path && s.revision == revision && s.worked_out_at.elapsed() < WORKED_OUT_AGAIN_AFTER;
    if !st.canvas.review.as_ref().is_some_and(is_current) {
        let suggestions = suggestions(ws, &path, &doc.text());
        st.canvas.review = Some(SuggestionsShown { path: path.clone(), revision, worked_out_at: Instant::now(), suggestions });
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Canvas shown as text").color(pal.strong));
        ui.label(RichText::new("· each line is one card or connection, so suggestions are reviewed card by card.").color(pal.muted));
        if ui.button("Open the canvas").clicked() {
            ws.request_ui(UiRequest::OpenFile(path.clone()));
        }
    });
    for Suggestion { title, changes_in_words } in st.canvas.review.iter().flat_map(|r| &r.suggestions).take(SUGGESTIONS_SHOWN) {
        ui.label(RichText::new(title).size(font::SMALL).color(pal.text));
        for w in changes_in_words.iter().take(CHANGES_SHOWN) {
            ui.label(RichText::new(format!("   • {w}")).size(font::SMALL).color(pal.muted));
        }
        if changes_in_words.len() > CHANGES_SHOWN {
            ui.label(RichText::new(format!("   and {} more", changes_in_words.len() - CHANGES_SHOWN)).size(font::SMALL).color(pal.muted));
        }
    }
    out
}
