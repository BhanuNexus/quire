// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::rc::Rc;

use egui::RichText;
use quire_app::bookmarks::Bookmark;
use quire_app::intel::llm::Assist;
use quire_app::link_preview::LinkTarget;
use quire_app::vault::NotePath;
use quire_app::{Command, Workspace};

use super::{PanelOut, section};
use crate::bookmarks_ui::toggle_in_menu;
use crate::design::access::Access;
use crate::design::icon::Icon;
use crate::design::parts::{disclosure, empty_state};
use crate::design::tokens::{font, space, stroke};
use crate::theme::Palette;

pub(crate) fn surface_insights(ui: &mut egui::Ui, ws: &Workspace, path: &NotePath, pal: &Palette) {
    egui::ScrollArea::vertical().id_salt("quire-surface-insights").auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(space::SNUG);
        let ext = path.as_str().rsplit_once('.').map_or_default(|(_, e)| e.to_ascii_lowercase());
        let name = if ext == "quire-home" { "Home" } else { path.file_name() };
        ui.label(RichText::new(name).strong().color(pal.strong));
        let what = match ext.as_str() {
            "quire-home" => "Your start page: recent and pinned notes, today, the Inbox, quick capture. Set it up in Settings → Home",
            "base" => "Obsidian Base: a saved view of notes and their properties",
            "canvas" => "Canvas",
            "pdf" => "PDF",
            "excalidraw" => "Excalidraw drawing",
            _ => "File",
        };
        ui.label(RichText::new(what).size(font::SMALL).color(pal.muted));
        if !path.folder().is_empty() {
            ui.label(RichText::new(format!("In {}", path.folder())).size(font::SMALL).color(pal.muted));
        }
        if ext == "base"
            && let Some(text) = ws.vault().and_then(|v| v.read(path).ok())
        {
            match quire_import::obsidian::base::parse(&text) {
                Ok(b) => {
                    section(ui, pal, &format!("Views · {}", b.views.len()));
                    for v in &b.views {
                        let kind = v.kind.name();
                        let cols = v.columns.len();
                        ui.label(
                            RichText::new(format!("{} · {kind} · {cols} column{}", v.name, if cols == 1 { "" } else { "s" }))
                                .size(font::SMALL),
                        );
                        for u in &v.unsupported {
                            ui.label(RichText::new(format!("Not shown: {u}")).size(font::CAPTION).color(pal.muted));
                        }
                    }
                    if !b.formulas.is_empty() {
                        section(ui, pal, &format!("Formulas · {}", b.formulas.len()));
                        for (name, f) in &b.formulas {
                            ui.label(RichText::new(format!("{name} = {f}")).size(font::SMALL).monospace().color(pal.text));
                        }
                    }
                }
                Err(e) => {
                    ui.label(RichText::new(format!("This base can't be read: {e}")).size(font::SMALL).color(pal.danger));
                }
            }
        }
        ui.add_space(space::BASE);
        ui.add(
            egui::Label::new(RichText::new("Outline, backlinks and related notes are shown for notes.").size(font::SMALL).color(pal.muted))
                .wrap(),
        );
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct NoteState {
    doc: quire_app::DocId,
    revision: u64,
    index_version: u64,
}

#[derive(Default)]
pub(crate) struct InsightsRows {
    made_from: Option<NoteState>,
    newest: Option<(NoteState, std::time::Instant)>,
    outline: Rc<Vec<quire_app::markdown::Heading>>,
    outgoing: Rc<Vec<(String, Option<NotePath>)>>,
    links_at: Option<(f32, Vec<egui::Rect>, f32)>,
    mentions: MentionWords,
}

#[derive(Default)]
struct MentionWords {
    made_from: Option<Rc<quire_app::workspace::Insights>>,
    around_links: Rc<Vec<String>>,
    around_names: Rc<Vec<String>>,
    backlink_heights: BacklinkHeights,
}

#[derive(Default)]
struct BacklinkHeights {
    at_width: f32,
    measured: Vec<Option<f32>>,
}

const AVERAGE_LETTER_WIDTH_PER_TEXT_SIZE: f32 = 0.5;

impl BacklinkHeights {
    fn keep_for(&mut self, width: f32, count: usize) {
        if (self.at_width - width).abs() > 0.5 || self.measured.len() != count {
            self.at_width = width;
            self.measured = vec![None; count];
        }
    }

    fn of(&self, ui: &egui::Ui, row: usize, words: &str) -> f32 {
        self.measured[row].unwrap_or_else(|| {
            let letters_on_a_line = (self.at_width / (font::SMALL * AVERAGE_LETTER_WIDTH_PER_TEXT_SIZE)).max(1.0);
            let lines = (words.chars().count() as f32 / letters_on_a_line).ceil().max(1.0);
            let line_height = ui.ctx().fonts_mut(|f| f.row_height(&egui::FontId::proportional(font::SMALL)));
            ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y + lines * line_height
        })
    }
}

impl MentionWords {
    fn refresh(&mut self, insights: &Rc<quire_app::workspace::Insights>) {
        if self.made_from.as_ref().is_some_and(|last| Rc::ptr_eq(last, insights)) {
            return;
        }
        let readable = quire_app::markdown::plain::readable;
        self.around_links = Rc::new(insights.backlinks.iter().map(|b| readable(&b.context)).collect());
        self.around_names = Rc::new(insights.unlinked.iter().take(MENTIONS_SHOWN).map(|m| readable(&m.context)).collect());
        self.backlink_heights.measured.clear();
        self.made_from = Some(Rc::clone(insights));
    }
}

const MENTIONS_SHOWN: usize = 8;
const TYPING_PAUSE: std::time::Duration = std::time::Duration::from_millis(300);

impl InsightsRows {
    fn refresh(&mut self, ws: &Workspace, ctx: &egui::Context) {
        let Some(doc) = ws.active_doc() else { return };
        let state = NoteState { doc: doc.id, revision: doc.revision(), index_version: ws.index().version() };
        let now = std::time::Instant::now();
        if self.newest.is_none_or(|(s, _)| s != state) {
            self.newest = Some((state, now));
        }
        if self.made_from == Some(state) {
            return;
        }
        let since = self.newest.map_or(TYPING_PAUSE, |(_, t)| now.duration_since(t));
        let other_note = self.made_from.is_none_or(|s| s.doc != doc.id);
        if other_note || since >= TYPING_PAUSE {
            self.outline = Rc::new(doc.outline());
            self.outgoing = Rc::new(ws.outgoing());
            self.links_at = None;
            self.made_from = Some(state);
        } else {
            ctx.request_repaint_after(TYPING_PAUSE.saturating_sub(since));
        }
    }
}

fn text_row(ui: &egui::Ui, r: egui::Rect, id: egui::Id, text: RichText, hover: egui::Color32, pal: &Palette) -> egui::Response {
    let resp = ui.interact(r, id, egui::Sense::click());
    let name = text.text().to_string();
    let g = egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Truncate), r.width(), egui::TextStyle::Body);
    let pos = egui::pos2(r.left(), r.center().y - g.size().y / 2.0);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        let line = egui::Rect::from_min_size(pos, g.size());
        ui.painter().line_segment([line.left_bottom(), line.right_bottom()], egui::Stroke::new(stroke::HAIRLINE, hover));
    }
    ui.painter().galley(pos, g, hover);
    resp.pressable(ui, &name, pal)
}

fn rows_in_view(ui: &egui::Ui, top: f32, h: f32, n: usize) -> std::ops::Range<usize> {
    let clip = ui.clip_rect();
    let first = ((clip.top() - top) / h).floor().max(0.0) as usize;
    let last = (((clip.bottom() - top) / h).ceil().max(0.0) as usize).min(n);
    first.min(last)..last
}

pub(crate) fn insights(ui: &mut egui::Ui, ws: &mut Workspace, pal: &Palette, rows: &mut InsightsRows) -> PanelOut {
    let mut out = PanelOut::default();
    if ws.active_doc().is_none() {
        empty_state(ui, Icon::Insights, "No note open", "Open a note to see its outline, backlinks and related notes.", pal);
        return out;
    }
    rows.refresh(ws, ui.ctx());
    let doc = ws.active_doc().expect("checked");
    let outline = Rc::clone(&rows.outline);
    let ins = ws.insights();
    rows.mentions.refresh(&ins);
    let (around_links, around_names) = (Rc::clone(&rows.mentions.around_links), Rc::clone(&rows.mentions.around_names));
    let outgoing = Rc::clone(&rows.outgoing);
    let mut jump_byte = None;
    let mut open_link: Option<(String, Option<String>)> = None;
    let mut open_path: Option<(NotePath, Option<usize>)> = None;
    let mut link_one = None;
    let mut add_tag = None;

    let doc_id = doc.id;
    let note_path = doc.path.clone();
    let mut bookmark = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if note_path.is_some() {
            let n = ws.active_properties().len();
            egui::CollapsingHeader::new(RichText::new(format!("Properties · {n}")).size(font::SMALL).color(pal.muted).strong())
                .icon(disclosure)
                .id_salt(("quire-props-header", doc_id.0))
                .default_open(n > 0)
                .show(ui, |ui| crate::view_ui::properties(ui, ws, pal, doc_id));
        }
        if !outline.is_empty() {
            section(ui, pal, "Outline");
            let row_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h * outline.len() as f32), egui::Sense::hover());
            for i in rows_in_view(ui, rect.top(), row_h, outline.len()) {
                let h = &outline[i];
                let indent = f32::from(h.level.saturating_sub(1)) * 12.0;
                let r = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + indent, rect.top() + row_h * i as f32),
                    egui::pos2(rect.right(), rect.top() + row_h * (i + 1) as f32),
                );
                let shown =
                    text_row(ui, r, egui::Id::unique(("quire-outline-row", i)), RichText::new(&h.text).color(pal.text), pal.text, pal);
                if shown.clicked() {
                    jump_byte = Some(h.offset);
                }
                if let Some(note) = &note_path {
                    let heading = Bookmark::Heading { note: note.clone(), heading: h.text.clone() };
                    shown.context_menu(|ui| {
                        if toggle_in_menu(ui, ws, &heading) {
                            bookmark = Some(heading);
                        }
                    });
                }
            }
        }

        let rel = ws.note_relations();
        if !rel.is_empty() {
            section(ui, pal, "Links by type");
            if let Some(p) = crate::links_ui::insights_groups(ui, &rel, pal) {
                open_path = Some((p, None));
            }
        }
        let untyped: Vec<(&quire_app::index::Backlink, &String)> =
            ins.backlinks.iter().zip(around_links.iter()).filter(|(b, _)| b.link.field.is_none()).collect();
        let typed = ins.backlinks.len() - untyped.len();
        let title = if typed > 0 { format!("Backlinks · {} untyped", untyped.len()) } else { format!("Backlinks · {}", untyped.len()) };
        section(ui, pal, &title);
        if untyped.is_empty() {
            ui.label(
                RichText::new(if typed > 0 { "Every link here is typed (above)." } else { "No notes link here yet." })
                    .color(pal.muted)
                    .size(font::SMALL),
            );
        }
        let heights = &mut rows.mentions.backlink_heights;
        heights.keep_for(ui.available_width(), untyped.len());
        for (i, (b, words)) in untyped.into_iter().enumerate() {
            let place = egui::vec2(heights.at_width, heights.of(ui, i, words));
            if ui.is_rect_visible(egui::Rect::from_min_size(ui.cursor().min, place)) {
                let row = ui.vertical(|ui| {
                    if ui.link(RichText::new(b.from.stem()).strong()).clicked() {
                        open_path = Some((b.from.clone(), Some(b.link.range.start)));
                    }
                    ui.label(RichText::new(words).color(pal.muted).size(font::SMALL));
                });
                heights.measured[i] = Some(row.response.rect.height());
            } else {
                ui.allocate_space(place);
            }
            ui.add_space(space::TIGHT);
        }

        if !outgoing.is_empty() {
            section(ui, pal, "Links");
            let width = ui.available_width();
            let row_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
            if rows.links_at.as_ref().is_none_or(|(w, _, _)| (w - width).abs() > 0.5) {
                let (mut x, mut y) = (0.0_f32, 0.0_f32);
                let gap = ui.spacing().item_spacing.x * 2.0;
                let mut at = Vec::with_capacity(outgoing.len());
                for (target, _) in outgoing.iter() {
                    let w = egui::WidgetText::from(RichText::new(target))
                        .into_galley(ui, Some(egui::TextWrapMode::Truncate), width, egui::TextStyle::Body)
                        .size()
                        .x
                        .min(width);
                    if x > 0.0 && x + w > width {
                        x = 0.0;
                        y += row_h;
                    }
                    at.push(egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, row_h)));
                    x += w + gap;
                }
                rows.links_at = Some((width, at, y + row_h));
            }
            let (_, at, height) = rows.links_at.as_ref().expect("just set");
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, *height), egui::Sense::hover());
            let clip = ui.clip_rect();
            for (i, ((target, resolved), r)) in outgoing.iter().zip(at).enumerate() {
                let r = r.translate(rect.min.to_vec2());
                if !clip.intersects(r) {
                    continue;
                }
                let color = if resolved.is_some() { pal.accent } else { pal.muted };
                let id = egui::Id::unique(("quire-outgoing-link", i));
                let link = text_row(ui, r, id, RichText::new(target).color(color), color, pal);
                crate::link_preview_ui::preview_on_hover(&link, ws, &LinkTarget { note: target.clone(), heading: None }, pal);
                if link.clicked() {
                    open_link = Some((target.clone(), None));
                }
            }
        }

        if !ins.link_suggestions.is_empty() {
            section(ui, pal, &format!("Suggested links · {}", ins.link_suggestions.len()));
            for (i, s) in ins.link_suggestions.iter().enumerate().take(8) {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("“{}”", s.text)));
                    ui.label(RichText::new(format!("→ {}", s.target.stem())).color(pal.muted).size(font::SMALL));
                    if ui.small_button("Link").clicked() {
                        link_one = Some(i);
                    }
                });
            }
            if ui.small_button("Link all").clicked() {
                out.run = Some(Command::LinkAllSuggestions);
            }
        }

        if !ins.unlinked.is_empty() {
            section(ui, pal, &format!("Unlinked mentions · {}", ins.unlinked.len()));
            for (m, words) in ins.unlinked.iter().zip(around_names.iter()) {
                if ui.link(RichText::new(m.from.stem()).strong()).clicked() {
                    open_path = Some((m.from.clone(), Some(m.range.start)));
                }
                ui.label(RichText::new(words).color(pal.muted).size(font::SMALL));
            }
        }

        if !ins.related.is_empty() {
            section(ui, pal, "Related");
            for r in &ins.related {
                ui.horizontal_wrapped(|ui| {
                    if ui.link(&r.title).clicked() {
                        open_path = Some((r.path.clone(), None));
                    }
                    let why = if r.linked { format!("linked · {}", r.because.join(", ")) } else { r.because.join(", ") };
                    ui.label(RichText::new(why).color(pal.muted).size(font::CAPTION));
                });
            }
        }

        if !ins.tag_suggestions.is_empty() {
            section(ui, pal, "Suggested tags");
            ui.horizontal_wrapped(|ui| {
                for (t, _) in &ins.tag_suggestions {
                    if ui.button(RichText::new(format!("+ #{t}")).color(pal.tag).size(font::SMALL)).clicked() {
                        add_tag = Some(t.clone());
                    }
                }
            });
        }

        if !ins.summary.is_empty() {
            section(ui, pal, "Key sentences");
            for s in &ins.summary {
                ui.label(RichText::new(format!("• {s}")).size(font::SMALL));
            }
        }

        section(ui, pal, &format!("Assistant · {}", ws.assistant_name()));
        ui.horizontal_wrapped(|ui| {
            for task in
                [Assist::Summarize, Assist::FixGrammar, Assist::Rewrite { tone: "clearer and more concise".into() }, Assist::Continue]
            {
                if ui.add_enabled(!ws.assist_pending(), egui::Button::new(task.label()).small()).clicked() {
                    ws.start_assist(task);
                }
            }
        });
        if ws.assist_pending() {
            ui.add(egui::Spinner::new());
        }
        let mut accept = None;
        let mut dismiss = false;
        if let Some(r) = &ws.assist_result {
            egui::Frame::group(ui.style()).show(ui, |ui| match &r.output {
                Ok(t) => {
                    ui.label(RichText::new(t).size(font::SMALL));
                    ui.horizontal(|ui| {
                        if ui.small_button("Insert below").clicked() {
                            accept = Some(false);
                        }
                        if !r.selection.is_empty() && ui.small_button("Replace selection").clicked() {
                            accept = Some(true);
                        }
                        if ui.small_button("Copy").clicked() {
                            ui.ctx().copy_text(t.clone());
                        }
                        if ui.small_button("Dismiss").clicked() {
                            dismiss = true;
                        }
                    });
                }
                Err(e) => {
                    ui.label(RichText::new(e).color(pal.warn).size(font::SMALL));
                    ui.label(RichText::new("Pick a provider in Settings → AI for generative help.").color(pal.muted).size(font::CAPTION));
                    if ui.small_button("Dismiss").clicked() {
                        dismiss = true;
                    }
                }
            });
        }
        if let Some(replace) = accept {
            ws.accept_assist(replace);
        }
        if dismiss {
            ws.assist_result = None;
        }
        ui.add_space(space::LOOSE);
    });

    if let Some(bookmark) = bookmark {
        ws.toggle_bookmark(&bookmark);
    }
    if let Some(b) = jump_byte {
        ws.jump_to_byte(b);
        out.jumped = true;
    }
    if let Some(i) = link_one {
        ws.apply_link_suggestion(&ins.link_suggestions[i]);
    }
    if let Some(t) = add_tag {
        let at_end = ws.active_doc().map_or(0, |d| d.buffer().len_chars());
        if let Some(d) = ws.active_doc_mut() {
            d.set_selection(quire_app::text::Selection::cursor(at_end));
        }
        let sep = if ws.active_doc().is_some_and(|d| d.text().ends_with('\n')) { "" } else { "\n" };
        ws.insert_text(&format!("{sep}#{t} "));
    }
    if let Some((t, h)) = open_link {
        out.jumped = ws.open_link(&t, h.as_deref()).is_some();
    }
    if let Some((p, at)) = open_path
        && ws.open_note(&p).is_some()
    {
        if let Some(b) = at {
            ws.jump_to_byte(b);
        }
        out.jumped = true;
    }
    out
}
