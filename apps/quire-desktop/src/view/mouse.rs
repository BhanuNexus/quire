// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::{Duration, Instant};

use egui::{CursorIcon, Rect, Response, Ui, Vec2};
use quire_app::text::{Buffer, EditKind, Selection, Transaction, motion};
use quire_app::{Workspace, nav};

use super::line_layout::{Cx, Placement};
use super::{Changes, DocView, DragMode, FastEditor};

const LONGEST_DOUBLE_CLICK: Duration = Duration::from_millis(420);
const DOUBLE_CLICK_REACH: f32 = 6.0;
const AUTO_SCROLL_EDGE: f32 = 8.0;

pub(super) fn figure_source_start(buf: &Buffer, first_line: usize, last_line: usize) -> usize {
    let inside_the_fence = if first_line == last_line { first_line } else { first_line + 1 };
    buf.line_to_char(inside_the_fence.min(buf.len_lines().saturating_sub(1)))
}

impl FastEditor {
    pub(super) fn mouse(
        &mut self,
        ui: &Ui,
        view: &mut DocView,
        ws: &mut Workspace,
        cx: &Cx<'_>,
        at: &Placement,
        resp: &Response,
    ) -> Changes {
        let mut changes = Changes::default();
        let (pressed, pointer, mods, primary_down) =
            ui.input(|i| (i.pointer.primary_pressed(), i.pointer.interact_pos(), i.modifiers, i.pointer.primary_down()));
        let over_view = pointer.is_some_and(|p| view.view_rects.iter().any(|r| r.contains(p)));
        if over_view && !primary_down {
            ui.ctx().set_cursor_icon(CursorIcon::Default);
        }
        if let Some(p) = pointer.filter(|_| !over_view || view.drag.is_some()) {
            let doc = ws.active_doc().expect("checked");
            let fold_hit = view.fold_toggles.iter().find(|(r, _)| r.contains(p)).map(|(_, l)| *l);
            let task_hit = view.task_boxes.iter().find(|(r, _, _)| r.contains(p)).copied();
            let figure_hit = view.figure_boxes.iter().find(|(r, _, _)| r.contains(p)).map(|(_, a, b)| (*a, *b));
            if figure_hit.is_some() && !primary_down {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if pressed
                && resp.contains_pointer()
                && !over_view
                && let Some((first, last)) = figure_hit
            {
                resp.request_focus();
                let source = figure_source_start(doc.buffer(), first, last);
                Self::set_selections(view, ws, vec![Selection::cursor(source)], source);
                changes.moved = true;
            } else if pressed
                && resp.contains_pointer()
                && let Some(line) = fold_hit
            {
                resp.request_focus();
                Self::toggle_fold(view, doc, line, cx.row_h());
                let caret_line = doc.buffer().char_to_line(doc.selection().head);
                if Self::is_hidden(view, doc, caret_line) {
                    let heading = doc.buffer().line_to_char(line);
                    Self::set_selections(view, ws, vec![Selection::cursor(heading)], heading);
                }
                changes.moved = true;
            } else if pressed && resp.contains_pointer() && !over_view && !mods.shift && !mods.alt && task_hit.is_some() {
                resp.request_focus();
                if let Some((_, mark, done)) = task_hit
                    && let Some(d) = ws.active_doc_mut()
                {
                    let sel = d.selection();
                    let tx = Transaction::replace(mark, mark + 1, if done { " " } else { "x" }).with_selection(sel);
                    let _ = d.apply(tx, EditKind::Other);
                }
                changes.edited = true;
            } else if pressed && resp.contains_pointer() && !over_view {
                resp.request_focus();
                let clicked = self.hit(ui, view, doc, cx, at, p);
                let now = Instant::now();
                let count = match view.last_click {
                    Some((t, lp, c)) if now.duration_since(t) < LONGEST_DOUBLE_CLICK && lp.distance(p) < DOUBLE_CLICK_REACH => c % 3 + 1,
                    _ => 1,
                };
                view.last_click = Some((now, p, count));
                let buf = doc.buffer();
                let cur = doc.selection();
                let extra = view.extra.clone();
                let (sels, mode): (Vec<Selection>, DragMode) = match count {
                    2 => {
                        let w = motion::word_at(buf, clicked);
                        (vec![Selection::new(w.start, w.end)], DragMode::Word(w.start, w.end))
                    }
                    3 => {
                        let l = motion::line_with_break(buf, clicked);
                        (vec![Selection::new(l.start, l.end)], DragMode::Line(l.start, l.end))
                    }
                    _ if mods.alt => {
                        let mut v = extra;
                        v.push(cur);
                        v.push(Selection::cursor(clicked));
                        (v, DragMode::Char(clicked))
                    }
                    _ if mods.shift => (vec![Selection::new(cur.anchor, clicked)], DragMode::Char(cur.anchor)),
                    _ => (vec![Selection::cursor(clicked)], DragMode::Char(clicked)),
                };
                view.drag = Some(mode);
                view.preferred_x = None;
                Self::set_selections(view, ws, sels, clicked);
                changes.moved = true;
                if mods.command && count == 1 {
                    let folder = ws.link_at_caret().map(|(t, _)| t).filter(|t| t.trim_end().ends_with('/'));
                    ws.features.nav.open_pinned = true;
                    let followed = match folder {
                        Some(t) => nav::folder_link(ws, &t).is_some(),
                        None => ws.follow_link_at_caret(),
                    };
                    if followed {
                        self.request_focus = true;
                        self.scroll_to_caret = true;
                    } else {
                        ws.features.nav.open_pinned = false;
                    }
                }
            } else if primary_down && view.drag.is_some() && resp.dragged() {
                let clicked = self.hit(ui, view, doc, cx, at, p);
                let buf = doc.buffer();
                let sel = match view.drag.expect("checked") {
                    DragMode::Char(a) => Selection::new(a, clicked),
                    DragMode::Word(s, e) => {
                        let w = motion::word_at(buf, clicked);
                        if clicked < s { Selection::new(e, w.start) } else { Selection::new(s, w.end.max(e)) }
                    }
                    DragMode::Line(s, e) => {
                        let l = motion::line_with_break(buf, clicked);
                        if clicked < s { Selection::new(e, l.start) } else { Selection::new(s, l.end.max(e)) }
                    }
                };
                if let Some(d) = ws.active_doc_mut() {
                    d.set_selection(sel);
                }
                view.extra.clear();
                let vis = at.visible_rect();
                if p.y < vis.top() + AUTO_SCROLL_EDGE || p.y > vis.bottom() - AUTO_SCROLL_EDGE {
                    ui.scroll_to_rect(Rect::from_center_size(p, Vec2::splat(24.0)), None);
                }
                changes.moved = true;
            }
        }
        if !primary_down {
            view.drag = None;
        }
        changes
    }
}
