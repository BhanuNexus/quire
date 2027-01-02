// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{Pos2, Rect};
use quire_app::Workspace;
use quire_app::vault::NotePath;
use quire_app::workspace::UiRequest;
use quire_canvas::NodeKind;
use quire_canvas::geom;

use super::{CARD_CONTENT_ZOOM, CanvasSurface, Editing};

impl CanvasSurface {
    pub(super) fn open_card(&self, ws: &mut Workspace, ctx: &egui::Context, id: &str) -> bool {
        let Some(n) = self.canvas.node(id) else { return false };
        match n.node_kind() {
            NodeKind::File => {
                let Some(f) = n.file.as_deref() else { return false };
                let p = NotePath::new(f);
                if p.is_markdown() {
                    if ws.open_note(&p).is_some() {
                        if let Some(h) = n.subpath.as_deref().map(|s| s.trim_start_matches('#')).filter(|s| !s.is_empty()) {
                            ws.jump_to_heading(h);
                        }
                        return true;
                    }
                } else {
                    ws.request_ui(UiRequest::OpenFile(p));
                }
                false
            }
            NodeKind::Link => {
                if let Some(u) = n.url.as_deref().filter(|u| u.starts_with("http://") || u.starts_with("https://")) {
                    ctx.open_url(egui::OpenUrl::new_tab(u));
                }
                false
            }
            _ => false,
        }
    }

    pub(super) fn link_at(&self, rect: Rect, p: Pos2) -> Option<String> {
        if self.zoom < CARD_CONTENT_ZOOM {
            return None;
        }
        let cp = self.to_canvas(rect, p);
        let i = geom::node_at(&self.canvas, cp, false)?;
        let n = &self.canvas.nodes[i];
        if n.node_kind() != NodeKind::Text || matches!(&self.editing, Some(Editing::Text { id, .. }) if *id == n.id) {
            return None;
        }
        let r = self.screen_rect(rect, n.rect());
        let inner = r.shrink((12.0 * self.zoom).clamp(3.0, 14.0));
        let (_, pic) = self.galleys.get(&n.id)?;
        pic.links.iter().find(|l| l.rect.translate(inner.min.to_vec2()).expand(2.0).contains(p)).map(|l| l.url.clone())
    }

    pub(super) fn follow_link(ws: &mut Workspace, ctx: &egui::Context, url: &str) -> bool {
        if let Some((target, heading)) = quire_app::markdown::render::parse_note_url(url) {
            return ws.open_link(&target, heading.as_deref()).is_some();
        }
        if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:") {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
        false
    }
}
