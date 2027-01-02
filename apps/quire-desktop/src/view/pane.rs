// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::text::{CCursor, CharIndex};
use egui::{Align, Color32, CursorIcon, Event, EventFilter, Id, ImeEvent, Key, Pos2, Rect, RichText, Sense, Stroke, Ui, UiBuilder, Vec2};
use quire_app::document::Document;
use quire_app::index::views as qviews;
use quire_app::markdown::blocks;
use quire_app::suggest::Suggestions;
use quire_app::text::{EditKind, Selection, Transaction, motion, multi};
use quire_app::{Workspace, nav};

use super::line_layout::Cx;
use super::live_preview::{Block, Deco, callout_color, callout_icon_width};
use super::selections::{all_selections, primary_index};
use super::theme_colors::theme_cx;
use super::{BLINK, BOTTOM_MARGIN, DocView, DragMode, FastEditor, SpellMenu, TOP_MARGIN, a11y, editor_id};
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
        let indent = ws.settings.indent_unit.clone();
        let (find_matches, _) = ws.find_matches();
        let find_current = ws.find_current();

        let mut view = self.views.remove(&doc_id).unwrap_or_else(DocView::new);
        let restore_line = if view.restored {
            None
        } else {
            view.restored = true;
            nav::restore_position(ws, doc_id)
        };
        self.galleys.clear();
        self.decos.clear();
        self.tables.clear();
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
                let at = self.hit(ui, &mut view, doc, &cx, origin, x0, p);
                let buf = doc.buffer();
                let line = buf.char_to_line(at);
                let text = buf.line(line);
                let text = text.trim_end_matches(['\n', '\r']);
                let byte = buf.char_to_byte(at) - buf.char_to_byte(buf.line_to_char(line));
                if let Some(tip) = crate::registry::hover_tip(ws, text, byte.min(text.len())) {
                    resp.clone().on_hover_text_at_pointer(tip);
                } else if let Some(link) = quire_app::link_preview::link_under(text, byte) {
                    crate::link_preview_ui::preview_on_hover(&resp, ws, &link, pal);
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
            let mut moved = false;
            let mut edited = false;

            if resp.secondary_clicked() {
                view.spell_menu = None;
                if let (Some(p), Some(sp)) = (resp.interact_pointer_pos(), self.spell.clone()) {
                    let doc = ws.active_doc().expect("checked");
                    let at = self.hit(ui, &mut view, doc, &cx, origin, x0, p);
                    let buf = doc.buffer();
                    let line = buf.char_to_line(at);
                    let lr = buf.line_range(line);
                    let col = at - lr.start;
                    let flagged = self.decos.get(&line).and_then(|ds| {
                        ds.iter().find_map(|d| match *d {
                            Deco::Misspelled { start, end } if col >= start && col <= end => Some((start, end)),
                            _ => None,
                        })
                    });
                    if let Some((a, b)) = flagged {
                        let word = buf.slice(lr.start + a..lr.start + b);
                        view.spell_menu = Some(SpellMenu { range: lr.start + a..lr.start + b, suggestions: sp.suggest(&word, 6), word });
                    }
                }
            }
            let mut spell_pick: Option<(Range<usize>, String)> = None;
            let menu = view.spell_menu.clone();
            resp.context_menu(|ui| {
                let Some(m) = &menu else {
                    ui.close();
                    return;
                };
                if m.suggestions.is_empty() {
                    ui.label(RichText::new("No suggestions").color(pal.muted));
                }
                for s in &m.suggestions {
                    if ui.button(RichText::new(s).strong()).clicked() {
                        spell_pick = Some((m.range.clone(), s.clone()));
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button(format!("Add “{}” to dictionary", m.word)).clicked() {
                    crate::spell_ui::add_word(&m.word);
                    ui.close();
                }
                if ui.button("Ignore this session").clicked() {
                    crate::spell_ui::ignore_word(&m.word);
                    ui.close();
                }
            });
            if let Some((range, with)) = spell_pick
                && let Some(d) = ws.active_doc_mut()
                && view
                    .spell_menu
                    .as_ref()
                    .is_some_and(|m| range.end <= d.buffer().len_chars() && d.buffer().slice(range.clone()) == m.word)
            {
                let caret = range.start + with.chars().count();
                let _ =
                    d.apply(Transaction::replace(range.start, range.end, with).with_selection(Selection::cursor(caret)), EditKind::Other);
                view.spell_menu = None;
            }

            let (pressed, pointer, mods, primary_down) =
                ui.input(|i| (i.pointer.primary_pressed(), i.pointer.interact_pos(), i.modifiers, i.pointer.primary_down()));
            let over_view = pointer.is_some_and(|p| view.view_rects.iter().any(|r| r.contains(p)));
            if over_view && !primary_down {
                ctx.set_cursor_icon(CursorIcon::Default);
            }
            if let Some(p) = pointer.filter(|_| !over_view || view.drag.is_some()) {
                let doc = ws.active_doc().expect("checked");
                let fold_hit = view.fold_toggles.iter().find(|(r, _)| r.contains(p)).map(|(_, l)| *l);
                let task_hit = view.task_boxes.iter().find(|(r, _, _)| r.contains(p)).copied();
                let figure_hit = view.figure_boxes.iter().find(|(r, _, _)| r.contains(p)).map(|(_, a, b)| (*a, *b));
                if figure_hit.is_some() && !primary_down {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
                if pressed
                    && resp.contains_pointer()
                    && !over_view
                    && let Some((first, last)) = figure_hit
                {
                    resp.request_focus();
                    let line = if first == last { first } else { first + 1 };
                    let at = doc.buffer().line_to_char(line.min(doc.buffer().len_lines().saturating_sub(1)));
                    Self::set_selections(&mut view, ws, vec![Selection::cursor(at)], at);
                    moved = true;
                } else if pressed
                    && resp.contains_pointer()
                    && let Some(line) = fold_hit
                {
                    resp.request_focus();
                    Self::toggle_fold(&mut view, doc, line, cx.row_h());
                    let caret_line = doc.buffer().char_to_line(doc.selection().head);
                    if Self::is_hidden(&mut view, doc, caret_line) {
                        let at = doc.buffer().line_to_char(line);
                        Self::set_selections(&mut view, ws, vec![Selection::cursor(at)], at);
                    }
                    moved = true;
                } else if pressed && resp.contains_pointer() && !over_view && !mods.shift && !mods.alt && task_hit.is_some() {
                    resp.request_focus();
                    if let Some((_, at, done)) = task_hit
                        && let Some(d) = ws.active_doc_mut()
                    {
                        let sel = d.selection();
                        let tx = Transaction::replace(at, at + 1, if done { " " } else { "x" }).with_selection(sel);
                        let _ = d.apply(tx, EditKind::Other);
                    }
                    edited = true;
                } else if pressed && resp.contains_pointer() && !over_view {
                    resp.request_focus();
                    let at = self.hit(ui, &mut view, doc, &cx, origin, x0, p);
                    let now = Instant::now();
                    let count = match view.last_click {
                        Some((t, lp, c)) if now.duration_since(t) < Duration::from_millis(420) && lp.distance(p) < 6.0 => c % 3 + 1,
                        _ => 1,
                    };
                    view.last_click = Some((now, p, count));
                    let buf = doc.buffer();
                    let cur = doc.selection();
                    let extra = view.extra.clone();
                    let (sels, mode): (Vec<Selection>, DragMode) = match count {
                        2 => {
                            let w = motion::word_at(buf, at);
                            (vec![Selection::new(w.start, w.end)], DragMode::Word(w.start, w.end))
                        }
                        3 => {
                            let l = motion::line_with_break(buf, at);
                            (vec![Selection::new(l.start, l.end)], DragMode::Line(l.start, l.end))
                        }
                        _ if mods.alt => {
                            let mut v = extra;
                            v.push(cur);
                            v.push(Selection::cursor(at));
                            (v, DragMode::Char(at))
                        }
                        _ if mods.shift => (vec![Selection::new(cur.anchor, at)], DragMode::Char(cur.anchor)),
                        _ => (vec![Selection::cursor(at)], DragMode::Char(at)),
                    };
                    view.drag = Some(mode);
                    view.preferred_x = None;
                    Self::set_selections(&mut view, ws, sels, at);
                    moved = true;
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
                    let at = self.hit(ui, &mut view, doc, &cx, origin, x0, p);
                    let buf = doc.buffer();
                    let sel = match view.drag.expect("checked") {
                        DragMode::Char(a) => Selection::new(a, at),
                        DragMode::Word(s, e) => {
                            let w = motion::word_at(buf, at);
                            if at < s { Selection::new(e, w.start) } else { Selection::new(s, w.end.max(e)) }
                        }
                        DragMode::Line(s, e) => {
                            let l = motion::line_with_break(buf, at);
                            if at < s { Selection::new(e, l.start) } else { Selection::new(s, l.end.max(e)) }
                        }
                    };
                    if let Some(d) = ws.active_doc_mut() {
                        d.set_selection(sel);
                    }
                    view.extra.clear();
                    let vis = viewport.translate(origin.to_vec2());
                    if p.y < vis.top() + 8.0 || p.y > vis.bottom() - 8.0 {
                        ui.scroll_to_rect(Rect::from_center_size(p, Vec2::splat(24.0)), None);
                    }
                    moved = true;
                }
            }
            if !primary_down {
                view.drag = None;
            }

            if focused {
                let events = ui.input(|i| i.events.clone());
                let mac = cfg!(target_os = "macos");
                for ev in events {
                    let Some(rev_before) = ws.active_doc().map(Document::revision) else { break };
                    if vim_on {
                        let page = (viewport.height() / cx.row_h()).max(1.0) as usize;
                        if let Some((m, e)) = self.vim_event(&ev, ui, &mut view, ws, &cx, page) {
                            moved |= m;
                            edited |= e;
                            if let Some(doc) = ws.active_doc()
                                && doc.revision() != rev_before
                            {
                                self.galleys.clear();
                                self.decos.clear();
                                self.tables.clear();
                                Self::sync(&mut view, doc, &cx, inline_images);
                            }
                            continue;
                        }
                    }
                    let Some(doc) = ws.active_doc() else { break };
                    if let (Some(s), Event::Key { key, pressed: true, modifiers, .. }) = (&sugg, &ev)
                        && modifiers.is_none()
                        && matches!(key, Key::ArrowUp | Key::ArrowDown | Key::Enter | Key::Tab | Key::Escape)
                    {
                        let n = s.items.len();
                        match key {
                            Key::ArrowDown => view.suggest_pick = (view.suggest_pick + 1) % n,
                            Key::ArrowUp => view.suggest_pick = (view.suggest_pick + n - 1) % n,
                            Key::Escape => view.suggest_dismissed = Some((s.context.start, s.context.kind)),
                            _ => edited |= ws.accept_suggestion(s, view.suggest_pick),
                        }
                        sugg = Self::current_suggestions(&mut view, ws);
                        moved = true;
                        if let Some(doc) = ws.active_doc()
                            && doc.revision() != rev_before
                        {
                            self.galleys.clear();
                            self.decos.clear();
                            self.tables.clear();
                            self.decos.clear();
                            self.tables.clear();
                            Self::sync(&mut view, doc, &cx, inline_images);
                        }
                        continue;
                    }
                    match ev {
                        Event::Text(t) => {
                            if t == " " && view.extra.is_empty() && ws.smart_space() {
                                edited = true;
                                continue;
                            }
                            let single = t.chars().count() == 1;
                            edited |= Self::apply_multi(&mut view, ws, if single { EditKind::Insert } else { EditKind::Other }, |_, s| {
                                Some(multi::insert(s, &t))
                            });
                        }
                        Event::Ime(ImeEvent::Preedit { text, .. }) => {
                            view.preedit = (!text.is_empty()).then_some(text);
                        }
                        Event::Ime(ImeEvent::Commit(t)) => {
                            view.preedit = None;
                            edited |= Self::apply_multi(&mut view, ws, EditKind::Other, |_, s| Some(multi::insert(s, &t)));
                        }
                        Event::Copy | Event::Cut => {
                            let all = all_selections(doc.selection(), &view.extra);
                            let whole_lines = all.iter().all(Selection::is_empty);
                            let text = if whole_lines {
                                all.iter().map(|s| doc.buffer().slice(motion::line_with_break(doc.buffer(), s.head))).collect::<String>()
                            } else {
                                Self::selected_text(doc, &view.extra)
                            };
                            ctx.copy_text(text);
                            if matches!(ev, Event::Cut) {
                                edited |= Self::apply_multi(&mut view, ws, EditKind::Other, |b, s| {
                                    let ranges: Vec<Selection> = if whole_lines {
                                        s.iter()
                                            .map(|x| {
                                                let l = motion::line_with_break(b, x.head);
                                                Selection::new(l.start, l.end)
                                            })
                                            .collect()
                                    } else {
                                        s.to_vec()
                                    };
                                    Some(multi::insert(&ranges, ""))
                                });
                            }
                        }
                        Event::Paste(text) => {
                            let all = all_selections(doc.selection(), &view.extra);
                            let is_url = text.starts_with("http://") || text.starts_with("https://");
                            if is_url && all.len() == 1 && !all[0].is_empty() && !text.contains(char::is_whitespace) {
                                let label = doc.buffer().slice(all[0].range());
                                let link = format!("[{label}]({text})");
                                edited |= Self::apply_multi(&mut view, ws, EditKind::Other, |_, s| Some(multi::insert(s, &link)));
                            } else {
                                let lines: Vec<String> = text.lines().map(str::to_string).collect();
                                let texts = if all.len() > 1 && lines.len() == all.len() { lines } else { vec![text] };
                                edited |= Self::apply_multi(&mut view, ws, EditKind::Other, |_, s| Some(multi::replace_each(s, &texts)));
                            }
                        }
                        Event::PasteImage(img) => {
                            let rgba: Vec<u8> = img.pixels().iter().flat_map(Color32::to_srgba_unmultiplied).collect();
                            edited |= ws.paste_image(img.width() as u32, img.height() as u32, &rgba).is_some();
                        }
                        Event::Key { key, pressed: true, modifiers: m, .. } => {
                            let word = if mac { m.alt } else { m.ctrl };
                            let line_mod = mac && m.mac_cmd;
                            match key {
                                Key::ArrowLeft | Key::ArrowRight => {
                                    let right = key == Key::ArrowRight;
                                    let buf = doc.buffer();
                                    let all = all_selections(doc.selection(), &view.extra);
                                    let new: Vec<Selection> = all
                                        .iter()
                                        .map(|s| {
                                            if !s.is_empty() && !m.shift && !word && !line_mod {
                                                return Selection::cursor(if right { s.end() } else { s.start() });
                                            }
                                            let h = s.head;
                                            let to = match (right, word, line_mod) {
                                                (_, _, true) if right => motion::line_end(buf, h),
                                                (_, _, true) => motion::smart_home(buf, h),
                                                (true, true, _) => motion::next_word_end(buf, h),
                                                (false, true, _) => motion::prev_word_start(buf, h),
                                                (true, false, _) => (h + 1).min(buf.len_chars()),
                                                (false, false, _) => h.saturating_sub(1),
                                            };
                                            if m.shift { Selection::new(s.anchor, to) } else { Selection::cursor(to) }
                                        })
                                        .collect();
                                    let primary_head = new[primary_index(&all, doc.selection())].head;
                                    Self::set_selections(&mut view, ws, new, primary_head);
                                    view.preferred_x = None;
                                    moved = true;
                                }
                                Key::ArrowUp | Key::ArrowDown => {
                                    let dir = if key == Key::ArrowUp { -1 } else { 1 };
                                    if line_mod || (!mac && m.ctrl) {
                                        if line_mod {
                                            let to = if dir < 0 { 0 } else { doc.buffer().len_chars() };
                                            let a = if m.shift { doc.selection().anchor } else { to };
                                            Self::set_selections(&mut view, ws, vec![Selection::new(a, to)], to);
                                            moved = true;
                                        } else {
                                            ui.scroll_with_delta(Vec2::new(0.0, -dir as f32 * cx.row_h()));
                                        }
                                        continue;
                                    }
                                    let all = all_selections(doc.selection(), &view.extra);
                                    let px = view.preferred_x;
                                    let mut new = Vec::with_capacity(all.len());
                                    let mut px_out = px;
                                    for s in &all {
                                        let (to, x) =
                                            self.vertical(ui, &mut view, doc, &cx, s.head, dir, if all.len() == 1 { px } else { None });
                                        if s.head == doc.selection().head {
                                            px_out = Some(x);
                                        }
                                        new.push(if m.shift { Selection::new(s.anchor, to) } else { Selection::cursor(to) });
                                    }
                                    let ph = {
                                        let p = doc.selection();
                                        all.iter().position(|s| s.head == p.head).map_or(0, |i| new[i].head)
                                    };
                                    Self::set_selections(&mut view, ws, new, ph);
                                    view.preferred_x = px_out;
                                    moved = true;
                                }
                                Key::Home | Key::End => {
                                    let buf = doc.buffer();
                                    let all = all_selections(doc.selection(), &view.extra);
                                    let doc_end = buf.len_chars();
                                    let new: Vec<Selection> = all
                                        .iter()
                                        .map(|s| {
                                            let to = match (key == Key::End, m.ctrl || m.mac_cmd) {
                                                (false, true) => 0,
                                                (true, true) => doc_end,
                                                (false, false) => motion::smart_home(buf, s.head),
                                                (true, false) => motion::line_end(buf, s.head),
                                            };
                                            if m.shift { Selection::new(s.anchor, to) } else { Selection::cursor(to) }
                                        })
                                        .collect();
                                    let ph = new[primary_index(&all, doc.selection())].head;
                                    Self::set_selections(&mut view, ws, new, ph);
                                    view.preferred_x = None;
                                    moved = true;
                                }
                                Key::PageUp | Key::PageDown => {
                                    let page = viewport.height() * 0.9 * if key == Key::PageUp { -1.0 } else { 1.0 };
                                    let sel = doc.selection();
                                    let caret = self.caret_rect(ui, &mut view, doc, &cx, origin, x0, sel.head);
                                    let target = Pos2::new(caret.left(), caret.center().y + page);
                                    let to = self.hit(ui, &mut view, doc, &cx, origin, x0, target);
                                    let a = if m.shift { sel.anchor } else { to };
                                    Self::set_selections(&mut view, ws, vec![Selection::new(a, to)], to);
                                    ui.scroll_with_delta(Vec2::new(0.0, -page));
                                    moved = true;
                                }
                                Key::Backspace => {
                                    edited |= Self::apply_multi(&mut view, ws, EditKind::Delete, |b, s| multi::delete_backward(b, s, word));
                                }
                                Key::Delete => {
                                    edited |= Self::apply_multi(&mut view, ws, EditKind::Delete, |b, s| multi::delete_forward(b, s, word));
                                }
                                Key::Enter if m.is_none() || m.shift_only() => {
                                    if m.is_none() && view.extra.is_empty() && ws.smart_enter() {
                                        edited = true;
                                    } else {
                                        edited |= Self::apply_multi(&mut view, ws, EditKind::Other, |_, s| Some(multi::insert(s, "\n")));
                                    }
                                }
                                Key::Tab if m.is_none() => {
                                    if view.extra.is_empty() && ws.smart_tab(false) {
                                        edited = true;
                                    } else {
                                        edited |= Self::apply_multi(&mut view, ws, EditKind::Other, |_, s| Some(multi::insert(s, &indent)));
                                    }
                                }
                                Key::Tab if m.shift_only() => {
                                    edited |= ws.smart_tab(true);
                                }
                                Key::Escape if !view.extra.is_empty() => {
                                    view.extra.clear();
                                    moved = true;
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                    if let Some(doc) = ws.active_doc()
                        && doc.revision() != rev_before
                    {
                        self.galleys.clear();
                        self.decos.clear();
                        self.tables.clear();
                        Self::sync(&mut view, doc, &cx, inline_images);
                        sugg = Self::current_suggestions(&mut view, ws);
                    }
                }
            }

            let Some(doc) = ws.active_doc() else { return };
            if moved || edited || scroll_to_caret {
                let line = doc.buffer().char_to_line(doc.selection().head);
                Self::reveal_line(&mut view, doc, line, cx.row_h());
            }
            if edited {
                Self::sync(&mut view, doc, &cx, inline_images);
                view.preferred_x = None;
            }
            if edited || moved {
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
            let figure_at = |line: usize| -> Option<(blocks::Figure, bool)> {
                if !crate::typeset_ui::AVAILABLE {
                    return None;
                }
                let f = figures.iter().find(|f| f.first_line <= line && line <= f.last_line)?;
                let revealed = cx.live.as_ref().is_none_or(|rv| rv.iter().any(|r| r.start <= f.last_line && f.first_line < r.end));
                (!revealed).then(|| (f.clone(), true))
            };
            let mut figure_clicks: Vec<(Rect, usize, usize)> = Vec::new();
            let mut open_figure: Option<(usize, usize)> = None;
            let preedit_chars = view.preedit.as_ref().map_or(0, |p| p.chars().count());
            let mut new_view_rects = Vec::new();
            let all = all_selections(doc.selection(), &view.extra);
            let primary = doc.selection();
            let painter = ui.painter_at(viewport.translate(origin.to_vec2()).expand(2.0));
            let sel_color = pal.selection;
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
                let figure = figure_at(line).map(|(f, collapsed)| {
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
                    (f, collapsed, out)
                });
                let collapsed_here = figure.as_ref().is_some_and(|(_, c, out)| *c && !matches!(out, crate::typeset_ui::Out::Failed(_)));
                if collapsed_here && figure.as_ref().is_some_and(|(f, _, _)| line < f.last_line) {
                    view.heights.set(line, 0.0);
                    continue;
                }
                let g = self.galley(ui, &mut view, doc, line, &cx);
                let top = origin.y + TOP_MARGIN + view.heights.top(line);
                if headings.iter().any(|(l, _)| *l == line) {
                    let folded = view.folded.contains(&line);
                    let row = Rect::from_min_size(Pos2::new(x0 - 40.0, top), Vec2::new(cx.wrap + 40.0, g.size().y));
                    let hovered = pointer.is_some_and(|p| row.contains(p));
                    let first_row = g.rows.first().map_or_else(|| cx.row_h(), |r| r.size.y);
                    let arrow = Rect::from_center_size(Pos2::new(x0 - 26.0, top + first_row / 2.0), Vec2::splat(18.0));
                    if folded || hovered {
                        let over = pointer.is_some_and(|p| arrow.contains(p));
                        if over {
                            painter.rect_filled(arrow, radius::CHIP, pal.hover);
                            ctx.set_cursor_icon(CursorIcon::PointingHand);
                        }
                        let c = arrow.center();
                        let s = 4.5;
                        let pts = if folded {
                            vec![Pos2::new(c.x - s * 0.6, c.y - s), Pos2::new(c.x + s * 0.8, c.y), Pos2::new(c.x - s * 0.6, c.y + s)]
                        } else {
                            vec![Pos2::new(c.x - s, c.y - s * 0.6), Pos2::new(c.x + s, c.y - s * 0.6), Pos2::new(c.x, c.y + s * 0.8)]
                        };
                        let color = if over || folded { pal.muted } else { pal.faint };
                        painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
                        fold_toggles.push((arrow, line));
                    }
                    if folded {
                        let end = g
                            .rows
                            .last()
                            .map_or_else(|| Pos2::new(x0, top), |r| Pos2::new(x0 + r.rect().right(), top + r.rect().center().y));
                        let pill = Rect::from_min_size(Pos2::new(end.x + 10.0, end.y - 9.0), Vec2::new(30.0, 18.0));
                        painter.rect_filled(pill, radius::CARD, pal.hover);
                        for k in [-1.0, 0.0, 1.0] {
                            painter.circle_filled(pill.center() + Vec2::new(k * 6.0, 0.0), 1.8, pal.muted);
                        }
                        fold_toggles.push((pill, line));
                    }
                }
                let lr = buf.line_range(line);
                let (ls, le) = (lr.start, lr.end);
                let pos = Pos2::new(x0, top);
                if let Some(tone) = crate::decor::tint(&feature_decos, line) {
                    painter.rect_filled(Rect::from_min_size(pos, Vec2::new(cx.wrap, g.size().y)), 2.0, crate::decor::tone_color(tone, pal));
                }

                let paint_range = |s: usize, e: usize, color: Color32, eol: bool| {
                    let (a, b) = (s.max(ls) - ls, e.min(le) - ls);
                    let mut rs = 0;
                    for (k, row) in g.rows.iter().enumerate() {
                        let len = row.glyphs.len();
                        let (ra, rb) = (rs, rs + len);
                        let last_row = k + 1 == g.rows.len();
                        if b >= ra && a <= rb && (a < rb || (a == rb && last_row)) {
                            let xa = if a > ra { row.x_offset(CharIndex(a - ra)) } else { 0.0 };
                            let mut xb = if b < rb { row.x_offset(CharIndex(b - ra)) } else { row.size.x };
                            if last_row && eol {
                                xb += cx.size * 0.4;
                            }
                            if xb > xa {
                                let r = Rect::from_min_max(
                                    Pos2::new(pos.x + row.pos.x + xa, pos.y + row.pos.y),
                                    Pos2::new(pos.x + row.pos.x + xb, pos.y + row.pos.y + row.size.y),
                                );
                                painter.rect_filled(r, radius::MARK, color);
                            }
                        }
                        rs += len;
                    }
                };
                let mi = find_matches.partition_point(|r| r.end <= ls);
                for (k, r) in find_matches[mi..].iter().enumerate().take_while(|(_, r)| r.start <= le) {
                    let color = if find_current == Some(mi + k) { find_current_color } else { find_color };
                    paint_range(r.start, r.end, color, false);
                }
                for s in all.iter().filter(|s| !s.is_empty() && s.end() >= ls && s.start() <= le) {
                    paint_range(s.start(), s.end(), sel_color, s.end() > le);
                }

                let block = if collapsed_here { Block::None } else { Self::block_of(&mut view, doc, line) };
                if block != Block::None {
                    let joined_above = line > 0 && Self::block_of(&mut view, doc, line - 1) == block;
                    let joined_below = Self::block_of(&mut view, doc, line + 1) == block;
                    let bottom = if joined_below {
                        origin.y + TOP_MARGIN + view.heights.top(line + 1)
                    } else {
                        top + g.size().y.max(cx.row_h() * 0.9)
                    };
                    let pad = 14.0;
                    if let Block::Callout(k) = block {
                        let kind = &quire_app::markdown::callout::KINDS[k.min(quire_app::markdown::callout::KINDS.len() - 1)];
                        let color = callout_color(kind);
                        let extra_top = if joined_above { 0.0 } else { 4.0 };
                        let extra_bottom = if joined_below { 0.0 } else { 4.0 };
                        let bg =
                            Rect::from_min_max(Pos2::new(x0 - pad, top - extra_top), Pos2::new(x0 + cx.wrap + pad, bottom + extra_bottom));
                        let c = |joined: bool| if joined { 0 } else { 6 };
                        let r = egui::CornerRadius { nw: c(joined_above), ne: c(joined_above), sw: c(joined_below), se: c(joined_below) };
                        painter.rect_filled(bg, r, color.gamma_multiply(if pal.dark { 0.16 } else { 0.10 }));
                        let bar = Rect::from_min_max(bg.left_top(), Pos2::new(bg.left() + 3.0, bg.bottom()));
                        let rb = egui::CornerRadius { nw: c(joined_above), ne: 0, sw: c(joined_below), se: 0 };
                        painter.rect_filled(bar, rb, color);
                    } else if block == Block::Quote {
                        let bar = Rect::from_min_max(Pos2::new(x0 - pad, top), Pos2::new(x0 - pad + 3.0, bottom));
                        let r = egui::CornerRadius {
                            nw: if joined_above { 0 } else { 2 },
                            ne: if joined_above { 0 } else { 2 },
                            sw: if joined_below { 0 } else { 2 },
                            se: if joined_below { 0 } else { 2 },
                        };
                        painter.rect_filled(bar, r, pal.faint);
                    } else {
                        let extra_top = if joined_above { 0.0 } else { 4.0 };
                        let extra_bottom = if joined_below { 0.0 } else { 4.0 };
                        let bg =
                            Rect::from_min_max(Pos2::new(x0 - pad, top - extra_top), Pos2::new(x0 + cx.wrap + pad, bottom + extra_bottom));
                        let c = |joined: bool| if joined { 0 } else { 8 };
                        let r = egui::CornerRadius { nw: c(joined_above), ne: c(joined_above), sw: c(joined_below), se: c(joined_below) };
                        let fill = if block == Block::FrontMatter { pal.code_bg.gamma_multiply(0.6) } else { pal.code_bg };
                        painter.rect_filled(bg, r, fill);
                    }
                }

                if !collapsed_here {
                    painter.galley(pos, Arc::clone(&g), pal.text);
                    if crate::decor::struck(&feature_decos, line) {
                        crate::decor::paint_strike(&painter, &g, pos, pal);
                    }
                }
                let no_decos: &[Deco] = &[];
                for d in if collapsed_here { no_decos } else { self.decos.get(&line).map_or_default(Vec::as_slice) } {
                    let at = |col: usize| g.pos_from_cursor(CCursor::new(col)).translate(pos.to_vec2());
                    match *d {
                        Deco::Math { col, tex, w, h, baseline } => {
                            let a = at(col);
                            let text_baseline = a.center().y + cx.size * 0.33;
                            let r = Rect::from_min_size(Pos2::new(a.left() - w - 1.0, text_baseline - baseline), Vec2::new(w, h));
                            painter.image(tex, r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                        }
                        Deco::Misspelled { start, end } => {
                            let mut rs = 0;
                            for row in &g.rows {
                                let len = row.glyphs.len();
                                let (ra, rb) = (rs, rs + len);
                                rs += len;
                                if end <= ra || start >= rb {
                                    continue;
                                }
                                let xa = row.x_offset(CharIndex(start.max(ra) - ra));
                                let xb = row.x_offset(CharIndex(end.min(rb) - ra));
                                let (x_a, x_b) = (pos.x + row.pos.x + xa, pos.x + row.pos.x + xb);
                                let y = pos.y + row.pos.y + row.size.y - 3.0;
                                let steps = ((x_b - x_a) / 2.5).floor().max(0.0) as usize;
                                let pts: Vec<Pos2> = (0..=steps)
                                    .map(|k| Pos2::new(x_a + k as f32 * 2.5, if k % 2 == 1 { y - 1.6 } else { y + 0.4 }))
                                    .collect();
                                if pts.len() > 1 {
                                    painter.add(egui::Shape::line(pts, Stroke::new(stroke::HAIRLINE, pal.danger)));
                                }
                            }
                        }
                        Deco::Callout { kind, col, label } => {
                            let kind = &quire_app::markdown::callout::KINDS[kind.min(quire_app::markdown::callout::KINDS.len() - 1)];
                            let color = callout_color(kind);
                            let a = at(col);
                            let d = (cx.size * 1.05).round();
                            let left = if label { a.left() } else { a.left() - callout_icon_width(cx.size) };
                            let center = Pos2::new(left + d / 2.0, a.center().y);
                            painter.circle_filled(center, d / 2.0, color);
                            painter.text(
                                center,
                                egui::Align2::CENTER_CENTER,
                                kind.glyph,
                                egui::FontId::new((cx.size * 0.62).round(), egui::FontFamily::Name(crate::theme::BOLD.into())),
                                Color32::WHITE,
                            );
                            if label {
                                painter.text(
                                    Pos2::new(left + callout_icon_width(cx.size), a.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    kind.label,
                                    egui::FontId::new(cx.size, egui::FontFamily::Name(crate::theme::BOLD.into())),
                                    color,
                                );
                            }
                        }
                        Deco::Bullet(col) => {
                            let (a, b) = (at(col), at(col + 1));
                            let c = Pos2::new(f32::midpoint(a.left(), b.left()), a.center().y);
                            painter.circle_filled(c, (cx.size * 0.16).max(2.5), pal.muted);
                        }
                        Deco::Task { col, done } => {
                            let (a, b) = (at(col), at(col + 3));
                            let side = (cx.size * 0.95).round();
                            let center = Pos2::new(f32::midpoint(a.left(), b.left()), a.center().y);
                            let r = Rect::from_center_size(center, Vec2::splat(side));
                            if done {
                                painter.rect_filled(r, radius::CHIP, pal.accent);
                                let s = side;
                                let pts = [
                                    Pos2::new(r.left() + s * 0.26, r.top() + s * 0.53),
                                    Pos2::new(r.left() + s * 0.43, r.top() + s * 0.70),
                                    Pos2::new(r.left() + s * 0.75, r.top() + s * 0.33),
                                ];
                                let st = Stroke::new(stroke::REGULAR, if pal.dark { pal.bg } else { Color32::WHITE });
                                painter.line_segment([pts[0], pts[1]], st);
                                painter.line_segment([pts[1], pts[2]], st);
                            } else {
                                let hovered = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| r.contains(p));
                                painter.rect_stroke(
                                    r,
                                    4.0,
                                    Stroke::new(stroke::REGULAR, if hovered { pal.accent } else { pal.muted }),
                                    egui::StrokeKind::Inside,
                                );
                                if hovered {
                                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                                }
                            }
                            task_boxes.push((r.expand(3.0), ls + col + 1, done));
                        }
                        Deco::Rule => {
                            let y = at(0).center().y;
                            painter.line_segment([Pos2::new(x0, y), Pos2::new(x0 + cx.wrap, y)], Stroke::new(stroke::HAIRLINE, pal.border));
                        }
                        Deco::TableLine { width, strong } => {
                            let y = if strong { top + g.size().y / 2.0 } else { top + g.size().y };
                            let c = if strong { pal.faint } else { pal.border };
                            painter.line_segment([Pos2::new(x0, y), Pos2::new(x0 + width, y)], Stroke::new(stroke::HAIRLINE, c));
                        }
                    }
                }
                let thin = self.decos.get(&line).is_some_and(|d| d.iter().any(|d| matches!(d, Deco::TableLine { strong: true, .. })));
                let mut h = if thin { g.size().y } else { g.size().y.max(cx.row_h() * 0.9) };
                if let Some((f, _, out)) = &figure
                    && line == f.last_line
                {
                    let base = if collapsed_here { top } else { top + h };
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
                                painter.image(p.texture.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                figure_clicks.push((r, f.first_line, f.last_line));
                            }
                            h = if collapsed_here { size.y + 16.0 } else { h + size.y + 16.0 };
                        }
                        crate::typeset_ui::Out::Pending => {
                            if collapsed_here {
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
                            .on_hover_text("Click to edit the drawing");
                        if resp.clicked() {
                            open_drawing = Some(p);
                        }
                    }
                    h += size.y + 10.0;
                }

                if !collapsed_here && let Some(target) = crate::audio_ui::audio_embed(&doc.buffer().line(line)) {
                    let r = Rect::from_min_size(Pos2::new(x0, top + h + 4.0), Vec2::new(cx.wrap.min(560.0), cx.row_h().max(26.0)));
                    let key = Id::unique(("quire-audio", doc_id.0, line));
                    new_view_rects.push(r);
                    h += crate::audio_ui::row(ui, ws, target, r, pal, key) + 10.0;
                }

                if let Some(vb) = view_blocks.iter().find(|b| b.close_line == line) {
                    let key = Id::unique(("quire-view", doc_id.0, vb.open_line));
                    let prev_h = ui.data(|d| d.get_temp::<f32>(key)).unwrap_or(80.0);
                    let r = Rect::from_min_size(Pos2::new(x0, top + h + 6.0), Vec2::new(cx.wrap, prev_h));
                    let _ = ui.interact(r, key.with("cover"), Sense::click());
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
                    let _ = ui.interact(r, key.with("cover"), Sense::click());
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

                if let Some((at, replace)) = vim_block.filter(|(at, _)| *at >= ls && *at <= le) {
                    let col = at - ls;
                    let a = g.pos_from_cursor(CCursor::new(col)).translate(pos.to_vec2());
                    let next = if at < le { g.pos_from_cursor(CCursor::new(col + 1)).translate(pos.to_vec2()) } else { a };
                    let w =
                        if next.left() > a.left() && (next.top() - a.top()).abs() < 1.0 { next.left() - a.left() } else { cx.size * 0.55 };
                    let r = Rect::from_min_size(a.min, Vec2::new(w, a.height()));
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
                        let top = origin.y + TOP_MARGIN + view.heights.top(l);
                        let bottom = origin.y + TOP_MARGIN + view.heights.top(l + 1);
                        a11y::Line {
                            number: l,
                            text: buf.line(l),
                            rect: Rect::from_min_max(Pos2::new(x0, top), Pos2::new(x0 + cx.wrap, bottom.max(top + 1.0))),
                        }
                    })
                    .collect();
                let at = |c: usize| {
                    let l = buf.char_to_line(c);
                    (l, c - buf.line_to_char(l))
                };
                a11y::publish(ui, id, &lines, at(primary.anchor), at(primary.head));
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
                let shown = viewport.translate(origin.to_vec2());
                let r = self.caret_rect(ui, &mut view, doc, &cx, origin, x0, primary.start());
                let top = r.top().clamp(shown.top(), shown.bottom());
                self.selection_rect = Some(Rect::from_min_size(Pos2::new(r.left(), top), r.size()));
            }
            if focused && vim_block.is_none() {
                let cr = caret_rect_primary.unwrap_or_else(|| Rect::from_min_size(origin, Vec2::new(2.0, cx.row_h())));
                ctx.output_mut(|o| {
                    o.ime = Some(egui::output::IMEOutput {
                        purpose: egui::viewport::IMEPurpose::default(),
                        rect: viewport.translate(origin.to_vec2()),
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
            if scroll_to_caret || moved || edited {
                let r = match caret_rect_primary {
                    Some(r) => r,
                    None => self.caret_rect(ui, &mut view, doc, &cx, origin, x0, doc.selection().head),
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
                let line = if first == last { first } else { first + 1 };
                let at = doc.buffer().line_to_char(line.min(doc.buffer().len_lines().saturating_sub(1)));
                Self::set_selections(&mut view, ws, vec![Selection::cursor(at)], at);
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
                let at = crate::embed_edit::Place { host: doc_id, host_path: host_path.clone(), line, width: cx.wrap, size: cx.size };
                let out = self.embeds.show(&mut child, ws, &e, &at, pal, fonts);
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
        match view_action {
            Some(ViewAction::Open(p)) => {
                if ws.open_note(&p).is_some() {
                    self.request_focus = true;
                }
            }
            Some(ViewAction::Move { path, field, value })
                if ws.set_note_property(&path, &field, &quire_app::markdown::Value::Str(value.clone())) =>
            {
                ws.notify(quire_app::workspace::NoticeLevel::Info, format!("{} → {field}: {value}", path.stem()));
            }
            Some(ViewAction::Edit { path, field, text }) => {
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
            _ => {}
        }
    }
}
