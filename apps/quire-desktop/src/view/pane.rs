// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::text::CCursor;
use egui::{Align, Color32, CursorIcon, EventFilter, Id, Pos2, Rect, Sense, Stroke, Ui, UiBuilder, Vec2};
use quire_app::index::views as qviews;
use quire_app::markdown::blocks;
use quire_app::suggest::Suggestions;
use quire_app::text::Selection;
use quire_app::{Workspace, nav};

use super::line_layout::{Cx, Placement};
use super::line_paint::{LineEnd, LinePaint, WHOLE_TEXTURE};
use super::live_preview::{Block, Deco};
use super::mouse::figure_source_start;
use super::selections::all_selections;
use super::theme_colors::theme_cx;
use super::{BLINK, BOTTOM_MARGIN, DocView, FastEditor, TOP_MARGIN, a11y, editor_id};
use crate::design::access::{Access, keep_clicks_from_what_is_below};
use crate::design::tokens::{radius, stroke};
use crate::theme::{FontSupport, Palette};
use crate::view_ui::{self, ViewAction};

fn restored_scroll(area: egui::ScrollArea, offset: Option<f32>) -> egui::ScrollArea {
    match offset {
        Some(off) => area.vertical_scroll_offset(off),
        None => area,
    }
}

impl FastEditor {
    pub(crate) fn show(&mut self, ui: &mut Ui, ws: &mut Workspace, pal: &Palette, fonts: FontSupport) {
        self.show_pane(ui, ws, pal, fonts, true);
    }

    pub(crate) fn show_pane(&mut self, ui: &mut Ui, ws: &mut Workspace, pal: &Palette, fonts: FontSupport, primary: bool) {
        crate::theme::sync(ui.ctx(), ws);
        let main_pane = primary;
        if main_pane {
            self.selection_rect = None;
        }
        let Some(doc) = ws.active_doc() else { return };
        let doc_id = doc.id;
        let id = editor_id(doc_id);
        let size = ws.settings.font_size;
        let max_w = ws.settings.line_width as f32 * size * 0.56;
        let inline_images = ws.settings.inline_images;
        let (find_matches, _) = ws.find_matches();
        let find_current = ws.find_current();

        let mut view = self.views.remove(&doc_id).unwrap_or_else(DocView::new);
        let restore_line = if view.restored {
            None
        } else {
            view.restored = true;
            nav::restore_position(ws, doc_id)
        };
        self.forget_layouts();
        let ctx = ui.ctx().clone();
        let scroll_to_caret = primary && std::mem::take(&mut self.scroll_to_caret);
        let request_focus = primary && std::mem::take(&mut self.request_focus);

        let avail_w = ui.available_width();
        let wrap = (avail_w - 96.0).min(max_w).max(120.0);
        let live = ws.settings.live_preview.then(|| {
            let doc = ws.active_doc().expect("checked");
            let buf = doc.buffer();
            all_selections(doc.selection(), &view.extra)
                .iter()
                .map(|s| buf.char_to_line(s.start())..buf.char_to_line(s.end()) + 1)
                .collect::<Vec<_>>()
        });
        let cx = Cx { pal, fonts, size, wrap, live, theme: theme_cx(ws, pal) };
        self.spell = (ws.settings.spell_check && !ws.active_doc().expect("checked").large)
            .then(|| crate::spell_ui::speller(&ws.settings.spell_language, &ctx))
            .flatten();
        Self::sync(&mut view, ws.active_doc().expect("checked"), &cx, inline_images);
        let restore_offset = restore_line.map(|l| view.heights.top((l.max(0.0) as usize).min(view.heights.len().saturating_sub(1))));
        let total = view.heights.total() + TOP_MARGIN + BOTTOM_MARGIN;
        let mut view_action: Option<ViewAction> = None;
        let mut open_drawing: Option<quire_app::vault::NotePath> = None;
        let mut decor_clicks: Vec<quire_app::decor::DecorationEvent> = Vec::new();
        let mut origin_act = None;
        let mut clicked_suggestion: Option<(Suggestions, usize)> = None;
        let mut suggesting = false;

        let scroll_key =
            ws.active_doc().and_then(|d| d.path.as_ref()).map_or_else(|| format!("doc-{}", doc_id.0), |p| p.as_str().to_string());
        if let Some(old) = view.scroll_key.replace(scroll_key.clone())
            && old != scroll_key
        {
            let id_of = |k: &str| ui.make_persistent_id(egui::IdSalt::new(("quire-fast-scroll", k.to_string())));
            if let Some(state) = egui::scroll_area::State::load(&ctx, id_of(&old)) {
                state.store(&ctx, id_of(&scroll_key));
            }
        }
        let vim_on = ws.settings.editing.vim;
        let mut embed_open: Option<quire_app::vault::NotePath> = None;
        let mut embeds_drawn: Vec<(usize, crate::embed_edit::Embed, Rect)> = Vec::new();
        let mut top_line = None;
        restored_scroll(
            egui::ScrollArea::vertical().id_salt(("quire-fast-scroll", scroll_key)).auto_shrink([false, false]),
            restore_offset,
        )
        .show_viewport(ui, |ui, viewport| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), total.max(viewport.height())), Sense::hover());
            let resp = ui.interact(rect, id, Sense::click_and_drag());
            let origin = rect.min;
            let x0 = rect.min.x + ((rect.width() - wrap) / 2.0).max(0.0);
            let at = Placement { origin, text_left: x0, viewport };
            if request_focus {
                resp.request_focus();
            }
            if resp.hovered() {
                ctx.set_cursor_icon(CursorIcon::Text);
            }
            if resp.hovered()
                && let Some(p) = ui.input(|i| (!i.pointer.any_down() && i.pointer.is_still()).then(|| i.pointer.hover_pos()).flatten())
            {
                let doc = ws.active_doc().expect("checked");
                let hovered = self.hit(ui, &mut view, doc, &cx, &at, p);
                let buf = doc.buffer();
                let line = buf.char_to_line(hovered);
                let text = buf.line(line);
                let text = text.trim_end_matches(['\n', '\r']);
                let byte = buf.char_to_byte(hovered) - buf.char_to_byte(buf.line_to_char(line));
                if let Some(tip) = crate::registry::hover_tip(ws, text, byte.min(text.len())) {
                    resp.clone().on_hover_text_at_pointer(tip);
                } else if let Some(link) = quire_app::link_preview::link_under(text, byte) {
                    crate::link_preview_ui::preview_on_hover(&resp, ws, &link, pal);
                } else {
                    crate::sentence_origin_ui::origin_on_hover(&resp, ws, buf.char_to_byte(hovered), pal);
                }
            }
            {
                let doc = ws.active_doc().expect("checked");
                let buf = doc.buffer();
                let head = doc.selection().head;
                let line_no = buf.char_to_line(head);
                let line_text = buf.line(line_no);
                let col = head - buf.line_to_char(line_no);
                let title = doc.title();
                resp.widget_info(|| egui::WidgetInfo::text_edit(true, &line_text, &line_text, ""));
                ctx.accesskit_node_builder(id, |node| {
                    node.set_role(egui::accesskit::Role::MultilineTextInput);
                    node.set_label(format!("{title}, line {}", line_no + 1));
                    node.set_value(line_text.trim_end_matches('\n').to_string());
                    node.set_description(format!("Line {} of {}, column {}", line_no + 1, buf.len_lines(), col + 1));
                });
            }
            let focused = resp.has_focus();
            if vim_on && focused {
                Self::vim_observe(ws);
            }
            let typing = !vim_on || ws.features.nav.vim.typing();
            let mut sugg = if focused && typing { Self::current_suggestions(&mut view, ws) } else { None };
            if focused {
                let escape = sugg.is_some() || vim_on;
                ui.memory_mut(|m| {
                    m.set_focus_lock_filter(id, EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape });
                });
            }
            self.spelling_menu(ui, &mut view, ws, pal, &cx, &at, &resp);
            let mut changes = self.mouse(ui, &mut view, ws, &cx, &at, &resp);
            if focused {
                changes.add(self.keyboard(ui, &mut view, ws, &cx, &at, &mut sugg));
            }

            let Some(doc) = ws.active_doc() else { return };
            if changes.any() || scroll_to_caret {
                let line = doc.buffer().char_to_line(doc.selection().head);
                Self::reveal_line(&mut view, doc, line, cx.row_h());
            }
            if changes.edited {
                Self::sync(&mut view, doc, &cx, inline_images);
                view.preferred_x = None;
            }
            if changes.any() {
                view.blink_start = Instant::now();
            }

            let buf = doc.buffer();
            let vis_top = (viewport.min.y - TOP_MARGIN).max(0.0);
            let vis_bot = viewport.max.y - TOP_MARGIN;
            let first = view.heights.line_at(vis_top);
            let last = view.heights.line_at(vis_bot.max(0.0)).min(buf.len_lines().saturating_sub(1));
            let _ = Self::runs_for(&mut view, doc, first..last + 1);

            let view_blocks = match &view.view_blocks {
                Some((r, b)) if *r == doc.revision() => Rc::clone(b),
                _ => {
                    let b = Rc::new(if doc.large { Vec::new() } else { qviews::find_blocks(&doc.text()) });
                    view.view_blocks = Some((doc.revision(), Rc::clone(&b)));
                    b
                }
            };
            let figures = Self::figures_of(&mut view, doc);
            let embeds = Self::embeds_of(&mut view, doc);
            let vim_block = (vim_on && focused && !ws.features.nav.vim.typing()).then(|| {
                let replace = ws.features.nav.vim.mode() == quire_app::text::vim::Mode::Replace;
                (ws.features.nav.vim.cursor_pos(doc.buffer(), doc.selection()), replace)
            });
            let picture_at = |line: usize| -> Option<blocks::Figure> {
                if !crate::typeset_ui::AVAILABLE {
                    return None;
                }
                let f = figures.iter().find(|f| f.first_line <= line && line <= f.last_line)?;
                let revealed = cx.live.as_ref().is_none_or(|rv| rv.iter().any(|r| r.start <= f.last_line && f.first_line < r.end));
                (!revealed).then(|| f.clone())
            };
            let mut figure_clicks: Vec<(Rect, usize, usize)> = Vec::new();
            let mut open_figure: Option<(usize, usize)> = None;
            let preedit_chars = view.preedit.as_ref().map_or(0, |p| p.chars().count());
            let mut new_view_rects = Vec::new();
            let all = all_selections(doc.selection(), &view.extra);
            let primary = doc.selection();
            let painter = ui.painter_at(at.visible_rect().expand(2.0));
            let find_color = pal.mark_bg.gamma_multiply(0.7);
            let find_current_color = pal.mark_bg;
            let mut anchor_shift = 0.0;
            let mut caret_rect_primary = None;
            let mut task_boxes = Vec::new();
            let now = Instant::now();
            let window_focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
            let blink_on =
                focused && (!window_focused || (now.duration_since(view.blink_start).as_millis() / BLINK.as_millis()).is_multiple_of(2));

            let hidden = Self::hidden(&mut view, doc);
            let feature_decos = ws.decorations(doc_id);
            let headings = if doc.large { Rc::default() } else { Self::headings_of(&mut view, doc) };
            let mut fold_toggles = Vec::new();
            let pointer = ui.input(|i| i.pointer.hover_pos());
            for line in first..=last {
                if hidden.iter().any(|r| r.contains(&line)) {
                    view.heights.set(line, 0.0);
                    continue;
                }
                let figure = picture_at(line).map(|f| {
                    let job = match f.kind {
                        blocks::FigureKind::Math => crate::typeset_ui::Job::Math {
                            latex: f.source.clone(),
                            display: true,
                            size: (cx.size * 1.1).round() as u32,
                            color: crate::typeset_ui::rgba(pal.text),
                        },
                        blocks::FigureKind::Diagram => crate::typeset_ui::Job::Diagram { source: f.source.clone(), dark: pal.dark },
                    };
                    let out = crate::typeset_ui::request(&ctx, &job);
                    (f, out)
                });
                let shown_as_picture = figure.as_ref().is_some_and(|(_, out)| !matches!(out, crate::typeset_ui::Out::Failed(_)));
                if shown_as_picture && figure.as_ref().is_some_and(|(f, _)| line < f.last_line) {
                    view.heights.set(line, 0.0);
                    continue;
                }
                let g = self.galley(ui, &mut view, doc, line, &cx);
                let top = at.line_top(&mut view, line);
                let pos = Pos2::new(x0, top);
                let paint = LinePaint { painter: &painter, galley: &g, cx: &cx, pos };
                if headings.iter().any(|(l, _)| *l == line) {
                    let folded = view.folded.contains(&line);
                    fold_toggles.extend(paint.fold_arrow(&ctx, folded, pointer).map(|r| (r, line)));
                    if folded {
                        fold_toggles.push((paint.folded_pill(), line));
                    }
                }
                let lr = buf.line_range(line);
                let (ls, le) = (lr.start, lr.end);
                if let Some(tone) = crate::decor::tint(&feature_decos, line) {
                    painter.rect_filled(Rect::from_min_size(pos, Vec2::new(cx.wrap, g.size().y)), 2.0, crate::decor::tone_color(tone, pal));
                }

                let columns = |from: usize, to: usize| from.max(ls) - ls..to.min(le) - ls;
                let mi = find_matches.partition_point(|r| r.end <= ls);
                for (k, r) in find_matches[mi..].iter().enumerate().take_while(|(_, r)| r.start <= le) {
                    let color = if find_current == Some(mi + k) { find_current_color } else { find_color };
                    paint.highlight(columns(r.start, r.end), color, LineEnd::Left);
                }
                for s in all.iter().filter(|s| !s.is_empty() && s.end() >= ls && s.start() <= le) {
                    paint.highlight(
                        columns(s.start(), s.end()),
                        pal.selection,
                        if s.end() > le { LineEnd::Included } else { LineEnd::Left },
                    );
                }

                let block = if shown_as_picture { Block::None } else { Self::block_of(&mut view, doc, line) };
                if block != Block::None {
                    let joined_above = line > 0 && Self::block_of(&mut view, doc, line - 1) == block;
                    let joined_below = Self::block_of(&mut view, doc, line + 1) == block;
                    let bottom = if joined_below { at.line_top(&mut view, line + 1) } else { top + g.size().y.max(cx.row_h() * 0.9) };
                    paint.block(block, joined_above, joined_below, bottom);
                }

                if !shown_as_picture {
                    painter.galley(pos, Arc::clone(&g), pal.text);
                    if crate::decor::struck(&feature_decos, line) {
                        crate::decor::paint_strike(&painter, &g, pos, pal);
                    }
                    let on_screen = crate::sentence_origin_ui::LineOnScreen { number: line, galley: &g, at: pos, width: cx.wrap };
                    if let Some(mark) = crate::sentence_origin_ui::mark_line(ui, ws, doc, &on_screen, pal) {
                        new_view_rects.push(mark.area);
                        origin_act = mark.act.or_else(|| origin_act.take());
                    }
                    for d in self.decos.get(&line).map_or_default(Vec::as_slice) {
                        if let Some(checkbox) = paint.decoration(ui, *d) {
                            task_boxes.push((checkbox.click_area, ls + checkbox.mark_column, checkbox.done));
                        }
                    }
                }
                let thin = self.decos.get(&line).is_some_and(|d| d.iter().any(|d| matches!(d, Deco::TableLine { strong: true, .. })));
                let mut h = if thin { g.size().y } else { g.size().y.max(cx.row_h() * 0.9) };
                if let Some((f, out)) = &figure
                    && line == f.last_line
                {
                    let base = if shown_as_picture { top } else { top + h };
                    match out {
                        crate::typeset_ui::Out::Ready(p) => {
                            let scale = (cx.wrap / p.size.x).min(1.0);
                            let size = p.size * scale;
                            let x = if f.kind == blocks::FigureKind::Math { x0 + (cx.wrap - size.x) / 2.0 } else { x0 };
                            let r = Rect::from_min_size(Pos2::new(x, base + 8.0), size);
                            if f.kind == blocks::FigureKind::Diagram {
                                new_view_rects.push(r);
                                if crate::diagram_ui::show(ui, r, p, &f.source, pal, true) == Some(crate::diagram_ui::Asked::Edit) {
                                    open_figure = Some((f.first_line, f.last_line));
                                }
                            } else {
                                painter.image(p.texture.id(), r, WHOLE_TEXTURE, Color32::WHITE);
                                figure_clicks.push((r, f.first_line, f.last_line));
                            }
                            h = if shown_as_picture { size.y + 16.0 } else { h + size.y + 16.0 };
                        }
                        crate::typeset_ui::Out::Pending => {
                            if shown_as_picture {
                                painter.text(
                                    Pos2::new(x0, base + cx.row_h() / 2.0),
                                    egui::Align2::LEFT_CENTER,
                                    if f.kind == blocks::FigureKind::Math { "Rendering math…" } else { "Drawing diagram…" },
                                    egui::FontId::proportional(cx.size * 0.85),
                                    pal.faint,
                                );
                                h = cx.row_h() * 1.2;
                            }
                        }
                        crate::typeset_ui::Out::Failed(e) => {
                            let what = if f.kind == blocks::FigureKind::Math { "Math" } else { "Diagram" };
                            painter.text(
                                Pos2::new(x0, top + h + 4.0),
                                egui::Align2::LEFT_TOP,
                                format!("{what} not drawn: {e}"),
                                egui::FontId::proportional(cx.size * 0.8),
                                pal.danger,
                            );
                            h += cx.size * 1.4;
                        }
                    }
                }

                if let Some(uri) = Self::line_image(ui.ctx(), ws, doc, line)
                    && let Some(size) = Self::image_size(ui, &uri, cx.wrap)
                {
                    let r = Rect::from_min_size(Pos2::new(x0, top + h + 4.0), size);
                    egui::Image::new(uri).corner_radius(radius::CHIP).paint_at(ui, r);
                    if let Some(target) = quire_app::attach::image_embed(&doc.buffer().line(line))
                        && let Some(p) = crate::drawing_edit::embed_target(ws, target)
                    {
                        new_view_rects.push(r);
                        let resp = ui
                            .interact(r, Id::unique(("quire-drawing-embed", doc_id.0, line)), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .pressable(ui, "Edit the drawing", pal)
                            .on_hover_text("Click to edit the drawing");
                        if resp.clicked() {
                            open_drawing = Some(p);
                        }
                    }
                    h += size.y + 10.0;
                }

                if !shown_as_picture && let Some(target) = crate::audio_ui::audio_embed(&doc.buffer().line(line)) {
                    let r = Rect::from_min_size(Pos2::new(x0, top + h + 4.0), Vec2::new(cx.wrap.min(560.0), cx.row_h().max(26.0)));
                    let key = Id::unique(("quire-audio", doc_id.0, line));
                    new_view_rects.push(r);
                    h += crate::audio_ui::row(ui, ws, target, r, pal, key) + 10.0;
                }

                if let Some(vb) = view_blocks.iter().find(|b| b.close_line == line) {
                    let key = Id::unique(("quire-view", doc_id.0, vb.open_line));
                    let prev_h = ui.data(|d| d.get_temp::<f32>(key)).unwrap_or(80.0);
                    let r = Rect::from_min_size(Pos2::new(x0, top + h + 6.0), Vec2::new(cx.wrap, prev_h));
                    keep_clicks_from_what_is_below(ui, r, key.with("cover"));
                    let mut child = ui.new_child(
                        UiBuilder::new()
                            .id_salt(key)
                            .max_rect(Rect::from_min_size(r.min, Vec2::new(cx.wrap, 4000.0)))
                            .layout(egui::Layout::top_down(Align::Min)),
                    );
                    if let Some(a) = view_ui::show(&mut child, ws, pal, &vb.spec, doc.path.as_ref(), key) {
                        view_action = Some(a);
                    }
                    let used = child.min_rect().height();
                    new_view_rects.push(Rect::from_min_size(r.min, Vec2::new(cx.wrap, used)));
                    ui.data_mut(|d| d.insert_temp(key, used));
                    if (used - prev_h).abs() > 0.5 {
                        ctx.request_repaint();
                    }
                    h += used + 14.0;
                }

                if let Some((_, e)) = embeds.iter().find(|(l, _)| *l == line) {
                    let key = Id::unique(("quire-embed-height", doc_id.0, line));
                    let prev_h = ui.data(|d| d.get_temp::<f32>(key)).unwrap_or(96.0);
                    let r = Rect::from_min_size(Pos2::new(x0, top + h + 4.0), Vec2::new(cx.wrap, prev_h));
                    keep_clicks_from_what_is_below(ui, r, key.with("cover"));
                    new_view_rects.push(r);
                    embeds_drawn.push((line, e.clone(), r));
                    h += prev_h + 12.0;
                }

                let (extra, action) = crate::decor::paint_after(
                    ui,
                    ws,
                    &feature_decos,
                    line,
                    crate::decor::Place { x0, top: top + h, width: cx.wrap, size: cx.size },
                    pal,
                );
                h += extra;
                if let Some(action) = action {
                    decor_clicks.push(quire_app::decor::DecorationEvent { doc: doc_id, action, line });
                }

                let d = view.heights.set(line, h);
                if line < first + 1 && top < viewport.min.y + origin.y {
                    anchor_shift += d;
                }

                if let Some((at_char, replace)) = vim_block.filter(|(c, _)| *c >= ls && *c <= le) {
                    let col = at_char - ls;
                    let r = paint.character(col, at_char < le);
                    caret_rect_primary = Some(r);
                    if blink_on || !window_focused {
                        if replace {
                            painter.rect_filled(Rect::from_min_max(Pos2::new(r.left(), r.bottom() - 2.5), r.max), 0.0, pal.accent);
                        } else {
                            painter.rect_filled(r, radius::MARK, pal.accent.gamma_multiply(0.45));
                        }
                    }
                }
                for s in all.iter().filter(|s| s.head >= ls && s.head <= le && (vim_block.is_none() || s.head != primary.head)) {
                    let is_primary_head = s.head == primary.head;
                    let col = s.head - ls + if is_primary_head { preedit_chars } else { 0 };
                    let r = g.pos_from_cursor(CCursor::new(col)).translate(pos.to_vec2());
                    let is_primary = s.head == primary.head;
                    if is_primary {
                        caret_rect_primary = Some(r);
                    }
                    if blink_on {
                        let c = if is_primary { pal.accent } else { pal.accent.gamma_multiply(0.7) };
                        painter
                            .line_segment([Pos2::new(r.left(), r.top()), Pos2::new(r.left(), r.bottom())], Stroke::new(stroke::STRONG, c));
                    }
                }
            }

            view.view_rects = new_view_rects;
            view.task_boxes = task_boxes;
            view.figure_boxes = figure_clicks;
            view.fold_toggles = fold_toggles;
            if ctx.has_accesskit_node(id) {
                let lines: Vec<a11y::Line> = (first..=last)
                    .filter(|l| !hidden.iter().any(|r| r.contains(l)))
                    .map(|l| {
                        let top = at.line_top(&mut view, l);
                        let bottom = at.line_top(&mut view, l + 1);
                        a11y::Line {
                            number: l,
                            text: buf.line(l),
                            rect: Rect::from_min_max(Pos2::new(x0, top), Pos2::new(x0 + cx.wrap, bottom.max(top + 1.0))),
                        }
                    })
                    .collect();
                let line_and_column = |c: usize| {
                    let l = buf.char_to_line(c);
                    (l, c - buf.line_to_char(l))
                };
                a11y::publish(ui, id, &lines, line_and_column(primary.anchor), line_and_column(primary.head));
            }
            if doc.auto_name && buf.len_chars() == 0 && view.preedit.is_none() {
                painter.text(
                    Pos2::new(x0 + 4.0, origin.y + TOP_MARGIN),
                    egui::Align2::LEFT_TOP,
                    "Start with a title — the first line names the note",
                    egui::FontId::proportional(cx.size),
                    pal.faint,
                );
            }
            top_line = Some((doc.selection().head, view.heights.line_at(vis_top)));
            if main_pane && focused && !primary.is_empty() {
                let shown = at.visible_rect();
                let r = self.caret_rect(ui, &mut view, doc, &cx, &at, primary.start());
                let top = r.top().clamp(shown.top(), shown.bottom());
                self.selection_rect = Some(Rect::from_min_size(Pos2::new(r.left(), top), r.size()));
            }
            if focused && vim_block.is_none() {
                let cr = caret_rect_primary.unwrap_or_else(|| Rect::from_min_size(origin, Vec2::new(2.0, cx.row_h())));
                ctx.output_mut(|o| {
                    o.ime = Some(egui::output::IMEOutput {
                        purpose: egui::viewport::IMEPurpose::default(),
                        rect: at.visible_rect(),
                        cursor_rect: cr,
                        should_interrupt_composition: false,
                    });
                });
            }
            if focused {
                if window_focused {
                    let phase = now.duration_since(view.blink_start).as_millis() % BLINK.as_millis();
                    ctx.request_repaint_after(Duration::from_millis((BLINK.as_millis() - phase) as u64 + 5));
                }
                if let (Some(s), Some(caret)) = (&sugg, caret_rect_primary) {
                    suggesting = true;
                    if let Some(i) = Self::suggestion_popup(&ctx, id, caret, s, view.suggest_pick, pal) {
                        clicked_suggestion = Some((s.clone(), i));
                    }
                }
            }

            if anchor_shift.abs() > 0.5 {
                ui.scroll_with_delta(Vec2::new(0.0, -anchor_shift));
            }
            if scroll_to_caret || changes.any() {
                let r = match caret_rect_primary {
                    Some(r) => r,
                    None => self.caret_rect(ui, &mut view, doc, &cx, &at, doc.selection().head),
                };
                let align = (scroll_to_caret && caret_rect_primary.is_none()).then_some(Align::Center);
                ui.scroll_to_rect(r.expand2(Vec2::new(0.0, cx.row_h())), align);
                if scroll_to_caret && caret_rect_primary.is_none() {
                    self.scroll_to_caret = true;
                }
            }
            if (view.heights.total() + TOP_MARGIN + BOTTOM_MARGIN - total).abs() > 0.5 {
                ctx.request_repaint();
            }
            if let Some((first, last)) = open_figure
                && let Some(doc) = ws.active_doc()
            {
                let source = figure_source_start(doc.buffer(), first, last);
                Self::set_selections(&mut view, ws, vec![Selection::cursor(source)], source);
                resp.request_focus();
            }
            let host_path = ws.active_doc().and_then(|d| d.path.clone());
            for (line, e, r) in std::mem::take(&mut embeds_drawn) {
                let mut child = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("quire-embed", doc_id.0, line))
                        .max_rect(Rect::from_min_size(r.min, Vec2::new(cx.wrap, 4000.0)))
                        .layout(egui::Layout::top_down(Align::Min)),
                );
                let place = crate::embed_edit::Place { host: doc_id, host_path: host_path.clone(), line, width: cx.wrap, size: cx.size };
                let out = self.embeds.show(&mut child, ws, &e, &place, pal, fonts);
                let key = Id::unique(("quire-embed-height", doc_id.0, line));
                if (out.height - r.height()).abs() > 0.5 {
                    ui.data_mut(|d| d.insert_temp(key, out.height));
                    ctx.request_repaint();
                }
                if let Some(p) = out.open {
                    embed_open = Some(p);
                }
                if out.leave {
                    self.request_focus = true;
                }
            }
        });
        if let Some((caret, line)) = top_line {
            nav::remember_position(ws, doc_id, caret, line as f32);
        }
        self.views.insert(doc_id, view);
        if let Some(ex) = self.vim.take_ex() {
            nav::vim_ex(ws, &ex);
        }
        if let Some(p) = embed_open {
            ws.open_note(&p);
            self.request_focus = true;
        }
        if let Some(act) = origin_act.take() {
            crate::sentence_origin_ui::apply(act, ws);
        }
        for ev in decor_clicks {
            ws.decoration_event(&ev);
        }
        if primary || suggesting {
            self.suggesting = suggesting;
        }
        if let Some((s, i)) = clicked_suggestion
            && ws.accept_suggestion(&s, i)
        {
            self.request_focus = true;
            ctx.request_repaint();
        }
        if let Some(p) = open_drawing {
            ws.request_ui(quire_app::workspace::UiRequest::OpenFile(p));
        }
        if let Some(action) = view_action {
            self.carry_out(ws, action);
        }
    }

    fn carry_out(&mut self, ws: &mut Workspace, action: ViewAction) {
        match action {
            ViewAction::Open(p) => {
                if ws.open_note(&p).is_some() {
                    self.request_focus = true;
                }
            }
            ViewAction::Move { path, field, value }
                if ws.set_note_property(&path, &field, &quire_app::markdown::Value::Str(value.clone())) =>
            {
                ws.notify(quire_app::workspace::NoticeLevel::Info, format!("{} → {field}: {value}", path.stem()));
            }
            ViewAction::Edit { path, field, text } => {
                let was_list = ws
                    .index()
                    .read()
                    .get(&path)
                    .and_then(|r| {
                        r.properties
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case(&field))
                            .map(|(_, v)| matches!(v, quire_app::markdown::Value::List(_)))
                    })
                    .unwrap_or(false);
                let value = quire_app::properties::parse_input(&text, was_list);
                if !ws.set_note_property(&path, &field, &value) {
                    ws.notify(quire_app::workspace::NoticeLevel::Warn, format!("Couldn't change {field} in “{}”", path.stem()));
                }
            }
            ViewAction::Move { .. } => {}
        }
    }
}
