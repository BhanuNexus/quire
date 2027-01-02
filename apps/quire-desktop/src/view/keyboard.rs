// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{Color32, Event, ImeEvent, Key, Pos2, Ui, Vec2};
use quire_app::Workspace;
use quire_app::document::Document;
use quire_app::suggest::Suggestions;
use quire_app::text::{EditKind, Selection, motion, multi};

use super::line_layout::{Cx, Placement};
use super::selections::{all_selections, primary_index};
use super::{Changes, DocView, FastEditor};

impl FastEditor {
    fn follow_edit(&mut self, view: &mut DocView, ws: &Workspace, cx: &Cx<'_>, rev_before: u64) -> bool {
        let Some(doc) = ws.active_doc().filter(|d| d.revision() != rev_before) else { return false };
        self.forget_layouts();
        Self::sync(view, doc, cx, ws.settings.inline_images);
        true
    }

    pub(super) fn keyboard(
        &mut self,
        ui: &Ui,
        view: &mut DocView,
        ws: &mut Workspace,
        cx: &Cx<'_>,
        at: &Placement,
        sugg: &mut Option<Suggestions>,
    ) -> Changes {
        let vim_on = ws.settings.editing.vim;
        let indent = ws.settings.indent_unit.clone();
        let mut changes = Changes::default();
        let events = ui.input(|i| i.events.clone());
        let mac = cfg!(target_os = "macos");
        for ev in events {
            let Some(rev_before) = ws.active_doc().map(Document::revision) else { break };
            if vim_on {
                let page = (at.viewport.height() / cx.row_h()).max(1.0) as usize;
                if let Some(from_vim) = self.vim_event(&ev, ui, view, ws, cx, page) {
                    changes.add(from_vim);
                    self.follow_edit(view, ws, cx, rev_before);
                    continue;
                }
            }
            let Some(doc) = ws.active_doc() else { break };
            if let (Some(s), Event::Key { key, pressed: true, modifiers, .. }) = (&*sugg, &ev)
                && modifiers.is_none()
                && matches!(key, Key::ArrowUp | Key::ArrowDown | Key::Enter | Key::Tab | Key::Escape)
            {
                let n = s.items.len();
                match key {
                    Key::ArrowDown => view.suggest_pick = (view.suggest_pick + 1) % n,
                    Key::ArrowUp => view.suggest_pick = (view.suggest_pick + n - 1) % n,
                    Key::Escape => view.suggest_dismissed = Some((s.context.start, s.context.kind)),
                    _ => changes.edited |= ws.accept_suggestion(s, view.suggest_pick),
                }
                *sugg = Self::current_suggestions(view, ws);
                changes.moved = true;
                self.follow_edit(view, ws, cx, rev_before);
                continue;
            }
            match ev {
                Event::Text(t) => {
                    if t == " " && view.extra.is_empty() && ws.smart_space() {
                        changes.edited = true;
                        continue;
                    }
                    let single = t.chars().count() == 1;
                    changes.edited |= Self::apply_multi(view, ws, if single { EditKind::Insert } else { EditKind::Other }, |_, s| {
                        Some(multi::insert(s, &t))
                    });
                }
                Event::Ime(ImeEvent::Preedit { text, .. }) => {
                    view.preedit = (!text.is_empty()).then_some(text);
                }
                Event::Ime(ImeEvent::Commit(t)) => {
                    view.preedit = None;
                    changes.edited |= Self::apply_multi(view, ws, EditKind::Other, |_, s| Some(multi::insert(s, &t)));
                }
                Event::Copy | Event::Cut => {
                    let all = all_selections(doc.selection(), &view.extra);
                    let whole_lines = all.iter().all(Selection::is_empty);
                    let text = if whole_lines {
                        all.iter().map(|s| doc.buffer().slice(motion::line_with_break(doc.buffer(), s.head))).collect::<String>()
                    } else {
                        Self::selected_text(doc, &view.extra)
                    };
                    ui.ctx().copy_text(text);
                    if matches!(ev, Event::Cut) {
                        changes.edited |= Self::apply_multi(view, ws, EditKind::Other, |b, s| {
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
                        changes.edited |= Self::apply_multi(view, ws, EditKind::Other, |_, s| Some(multi::insert(s, &link)));
                    } else {
                        let lines: Vec<String> = text.lines().map(str::to_string).collect();
                        let texts = if all.len() > 1 && lines.len() == all.len() { lines } else { vec![text] };
                        changes.edited |= Self::apply_multi(view, ws, EditKind::Other, |_, s| Some(multi::replace_each(s, &texts)));
                    }
                }
                Event::PasteImage(img) => {
                    let rgba: Vec<u8> = img.pixels().iter().flat_map(Color32::to_srgba_unmultiplied).collect();
                    changes.edited |= ws.paste_image(img.width() as u32, img.height() as u32, &rgba).is_some();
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
                            Self::set_selections(view, ws, new, primary_head);
                            view.preferred_x = None;
                            changes.moved = true;
                        }
                        Key::ArrowUp | Key::ArrowDown => {
                            let dir = if key == Key::ArrowUp { -1 } else { 1 };
                            if line_mod || (!mac && m.ctrl) {
                                if line_mod {
                                    let to = if dir < 0 { 0 } else { doc.buffer().len_chars() };
                                    let a = if m.shift { doc.selection().anchor } else { to };
                                    Self::set_selections(view, ws, vec![Selection::new(a, to)], to);
                                    changes.moved = true;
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
                                let (to, x) = self.vertical(ui, view, doc, cx, s.head, dir, if all.len() == 1 { px } else { None });
                                if s.head == doc.selection().head {
                                    px_out = Some(x);
                                }
                                new.push(if m.shift { Selection::new(s.anchor, to) } else { Selection::cursor(to) });
                            }
                            let ph = {
                                let p = doc.selection();
                                all.iter().position(|s| s.head == p.head).map_or(0, |i| new[i].head)
                            };
                            Self::set_selections(view, ws, new, ph);
                            view.preferred_x = px_out;
                            changes.moved = true;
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
                            Self::set_selections(view, ws, new, ph);
                            view.preferred_x = None;
                            changes.moved = true;
                        }
                        Key::PageUp | Key::PageDown => {
                            let page = at.viewport.height() * 0.9 * if key == Key::PageUp { -1.0 } else { 1.0 };
                            let sel = doc.selection();
                            let caret = self.caret_rect(ui, view, doc, cx, at, sel.head);
                            let target = Pos2::new(caret.left(), caret.center().y + page);
                            let to = self.hit(ui, view, doc, cx, at, target);
                            let a = if m.shift { sel.anchor } else { to };
                            Self::set_selections(view, ws, vec![Selection::new(a, to)], to);
                            ui.scroll_with_delta(Vec2::new(0.0, -page));
                            changes.moved = true;
                        }
                        Key::Backspace => {
                            changes.edited |= Self::apply_multi(view, ws, EditKind::Delete, |b, s| multi::delete_backward(b, s, word));
                        }
                        Key::Delete => {
                            changes.edited |= Self::apply_multi(view, ws, EditKind::Delete, |b, s| multi::delete_forward(b, s, word));
                        }
                        Key::Enter if m.is_none() || m.shift_only() => {
                            if m.is_none() && view.extra.is_empty() && ws.smart_enter() {
                                changes.edited = true;
                            } else {
                                changes.edited |= Self::apply_multi(view, ws, EditKind::Other, |_, s| Some(multi::insert(s, "\n")));
                            }
                        }
                        Key::Tab if m.is_none() => {
                            if view.extra.is_empty() && ws.smart_tab(false) {
                                changes.edited = true;
                            } else {
                                changes.edited |= Self::apply_multi(view, ws, EditKind::Other, |_, s| Some(multi::insert(s, &indent)));
                            }
                        }
                        Key::Tab if m.shift_only() => {
                            changes.edited |= ws.smart_tab(true);
                        }
                        Key::Escape if !view.extra.is_empty() => {
                            view.extra.clear();
                            changes.moved = true;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            if self.follow_edit(view, ws, cx, rev_before) {
                *sugg = Self::current_suggestions(view, ws);
            }
        }
        changes
    }
}
