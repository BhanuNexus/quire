// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{Id, Pos2, Rect, Sense, Stroke, Vec2};
use quire_app::Workspace;
use quire_app::suggest::Suggestions;

use super::{DocView, FastEditor};
use crate::design::access::Access;
use crate::design::tokens::{font, inset, radius, stroke};
use crate::theme::Palette;

impl FastEditor {
    pub(super) fn current_suggestions(view: &mut DocView, ws: &Workspace) -> Option<Suggestions> {
        if !view.extra.is_empty() {
            return None;
        }
        let s = ws.suggestions();
        let key = s.as_ref().map(|s| (s.context.start, s.context.kind));
        if key != view.suggest_dismissed {
            view.suggest_dismissed = None;
        }
        let s = s.filter(|_| view.suggest_dismissed.is_none())?;
        let id = (s.context.start, s.context.kind, s.context.query.clone());
        if view.suggest_for.as_ref() != Some(&id) {
            view.suggest_for = Some(id);
            view.suggest_pick = 0;
        }
        view.suggest_pick = view.suggest_pick.min(s.items.len() - 1);
        Some(s)
    }

    pub(super) fn suggestion_popup(ctx: &egui::Context, id: Id, caret: Rect, s: &Suggestions, pick: usize, pal: &Palette) -> Option<usize> {
        let mut clicked = None;
        let screen = ctx.content_rect();
        let width = 320.0_f32.min(screen.width() - 16.0);
        let rows = s.items.len() as f32 * 26.0 + 12.0;
        let below = caret.bottom() + 4.0;
        let y = if below + rows > screen.bottom() { (caret.top() - 4.0 - rows).max(screen.top()) } else { below };
        let x = caret.left().min(screen.right() - width - 8.0).max(screen.left() + 8.0);
        egui::Area::new(id.with("suggest")).order(egui::Order::Foreground).fixed_pos(Pos2::new(x, y)).show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .fill(pal.panel)
                .stroke(Stroke::new(stroke::HAIRLINE, pal.border))
                .inner_margin(inset::MENU)
                .show(ui, |ui| {
                    ui.set_width(width);
                    for (i, item) in s.items.iter().enumerate() {
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::click());
                        if i == pick {
                            ui.painter().rect_filled(rect, radius::CHIP, pal.selection);
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, radius::CHIP, pal.selection.gamma_multiply(0.5));
                        }
                        let font = egui::FontId::proportional(font::BODY);
                        let label = ui.painter().layout_no_wrap(item.label.clone(), font, pal.strong);
                        let label_w = label.size().x;
                        ui.painter().galley(Pos2::new(rect.left() + 8.0, rect.center().y - label.size().y / 2.0), label, pal.strong);
                        if !item.detail.is_empty() {
                            let room = ((rect.width() - label_w - 28.0) / 6.5).max(4.0) as usize;
                            let n = item.detail.chars().count();
                            let detail = if n > room {
                                std::iter::once('…').chain(item.detail.chars().skip(n + 1 - room)).collect()
                            } else {
                                item.detail.clone()
                            };
                            let small = egui::FontId::proportional(font::SMALL);
                            ui.painter().text(
                                Pos2::new(rect.right() - 8.0, rect.center().y),
                                egui::Align2::RIGHT_CENTER,
                                detail,
                                small,
                                pal.muted,
                            );
                        }
                        if resp.choice(ui, &item.label, i == pick, pal).clicked() {
                            clicked = Some(i);
                        }
                    }
                });
        });
        clicked
    }
}
