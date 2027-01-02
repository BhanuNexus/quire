// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::rc::Rc;

use egui::text::{LayoutJob, TextFormat};
use egui::{FontId, RichText};
use quire_app::bookmarks::Bookmark;
use quire_app::index::HybridHit;
use quire_app::vault::NotePath;
use quire_app::{Command, Workspace};

use super::files_tab::{
    FileEvents, FilesCache, FilesKey, file_tree, folder_tree, instructions_row, note_label, note_row_events, sorted_notes, two_pane,
};
use super::note_menu::{NoteAction, apply_note_action};
use super::{PanelOut, section};
use crate::bookmarks_ui::BookmarksUi;
use crate::design::access::{Access, swatch, text_button};
use crate::design::icon::Icon;
use crate::design::parts::{Tab, empty_state, icon_button, icon_tabs, panel_title};
use crate::design::tokens::{font, height, space};
use crate::theme::Palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SidebarTab {
    #[default]
    Files,
    Search,
    Tags,
    Tasks,
    Feature(&'static str),
}

#[derive(Default)]
pub(crate) struct SidebarState {
    bookmarks: BookmarksUi,
    pub tab: SidebarTab,
    pub query: String,
    pub focus_query: bool,
    cache: Option<(String, u64, u64, Vec<HybridHit>)>,
    pub active_surface: Option<NotePath>,
    page_hits: Vec<quire_app::index::SectionHit>,
    corrections: Vec<quire_app::index::Correction>,
    open_tag: Option<String>,
    collapsed_tags: std::collections::HashSet<String>,
    pub(super) browse_folder: Option<String>,
    two_pane_seen: bool,
    files: Option<FilesCache>,
    tags: Option<(u64, TagCounts)>,
    tag_notes: Option<(u64, String, Rc<Vec<NotePath>>)>,
    tasks: Option<((u64, u64), OpenTasks)>,
}

type TagCounts = Rc<Vec<(String, usize)>>;

type OpenTasks = Rc<Vec<(NotePath, quire_app::markdown::Task)>>;

fn highlighted(text: &str, ranges: &[std::ops::Range<usize>], pal: &Palette) -> LayoutJob {
    let mut job = LayoutJob::default();
    let normal = TextFormat { font_id: FontId::proportional(font::SMALL), color: pal.muted, ..Default::default() };
    let hl = TextFormat { color: pal.text, background: pal.mark_bg, ..normal.clone() };
    let mut pos = 0;
    for r in ranges {
        if r.start < pos || r.end > text.len() || !text.is_char_boundary(r.start) || !text.is_char_boundary(r.end) {
            continue;
        }
        job.append(&text[pos..r.start], 0.0, normal.clone());
        job.append(&text[r.clone()], 0.0, hl.clone());
        pos = r.end;
    }
    job.append(&text[pos..], 0.0, normal);
    job.wrap.max_width = f32::INFINITY;
    job
}

pub(crate) fn sidebar(
    ui: &mut egui::Ui,
    ws: &mut Workspace,
    st: &mut SidebarState,
    features: &mut crate::registry::FeatureUi,
    pal: &Palette,
) -> PanelOut {
    let mut out = PanelOut::default();
    ui.add_space(space::SNUG);
    let feature_tabs = crate::registry::offered(crate::registry::SIDEBAR_TABS, ws);
    if let SidebarTab::Feature(id) = st.tab
        && !feature_tabs.iter().any(|t| t.id == id)
    {
        st.tab = SidebarTab::Files;
    }
    let mut choices: Vec<(SidebarTab, Icon, String)> = [
        (SidebarTab::Files, Icon::Files, "Files"),
        (SidebarTab::Search, Icon::Search, "Search"),
        (SidebarTab::Tags, Icon::Tag, "Tags"),
        (SidebarTab::Tasks, Icon::Tasks, "Tasks"),
    ]
    .map(|(tab, icon, name)| (tab, icon, name.to_string()))
    .into();
    choices.extend(feature_tabs.iter().map(|t| (SidebarTab::Feature(t.id), t.icon, (t.label)(ws))));
    let tabs: Vec<Tab<'_>> =
        choices.iter().map(|(tab, icon, name)| Tab { icon: *icon, name, selected: st.tab == *tab, needs_attention: false }).collect();
    if let Some(chosen) = icon_tabs(ui, &tabs, pal) {
        st.tab = choices[chosen].0;
        st.focus_query |= st.tab == SidebarTab::Search;
    }
    ui.separator();
    if ws.features.nav.reveal_folder.is_some() || (ws.settings.editing.two_pane && !st.two_pane_seen) {
        st.tab = SidebarTab::Files;
    }
    st.two_pane_seen = ws.settings.editing.two_pane;
    let active_path = st.active_surface.clone().or_else(|| ws.active_doc().and_then(|d| d.path.clone()));
    let mut open: Option<(NotePath, Option<usize>)> = None;
    let mut file_action: Option<(NotePath, NoteAction)> = None;
    let mut folder_action: Option<(String, Command)> = None;

    match st.tab {
        SidebarTab::Feature(id) => {
            if let Some(t) = feature_tabs.iter().find(|t| t.id == id) {
                out = (t.show)(ui, ws, features, pal);
            }
        }
        SidebarTab::Files => {
            panel_title(ui, "Files", pal, |ui| {
                egui::Popup::menu(&icon_button(ui, Icon::Plus, "New", false, pal)).show(|ui| {
                    for (label, cmd) in [
                        ("Note", Command::NewNote),
                        ("Project…", Command::NewProject),
                        ("Note in folder…", Command::NewInFolder),
                        ("From template…", Command::NewFromTemplate),
                    ] {
                        let keys = crate::commands_ui::keys_of(ws, cmd);
                        if ui.add(egui::Button::new(label).shortcut_text(keys)).clicked() {
                            out.run = Some(cmd);
                            ui.close();
                        }
                    }
                });
                for (icon, name, command) in [
                    (Icon::Today, "Today's note", Command::DailyNote),
                    (Icon::Scratch, "Scratchpad, never saved to the vault", Command::Scratchpad),
                ] {
                    let name = format!("{name}{}", crate::commands_ui::keys_paren(ws, command));
                    if icon_button(ui, icon, &name, false, pal).clicked() {
                        out.run = Some(command);
                    }
                }
            });
            st.bookmarks.show(ui, ws, pal);
            let others: Vec<NotePath> = ws.other_files().into_iter().filter(crate::registry::has_surface).collect();
            let mut ev = FileEvents::default();
            let instructions = ws.features.agent.inbox.instructions.as_ref().map(|i| (i.path.clone(), i.approved));
            if let Some((pinned, approved)) = &instructions {
                let r = instructions_row(ui, pinned, *approved, active_path.as_ref() == Some(pinned), pal);
                note_row_events(ui, ws, &r, pinned, &mut ev);
                ui.add_space(space::TIGHT);
            }
            let key = FilesKey {
                index_version: ws.index().version(),
                sort_generation: ws.features.nav.sort_generation(),
                other_files: others,
                instructions: instructions.map(|(p, _)| p),
            };
            let files = match st.files.take() {
                Some(c) if c.key == key => c,
                _ => {
                    let mut paths = ws.index().read().paths();
                    paths.extend(key.other_files.iter().cloned());
                    if let Some(pinned) = &key.instructions {
                        paths.retain(|p| p != pinned);
                    }
                    let tree = folder_tree(&paths);
                    let ordered = tree.iter().map(|(f, n)| (f.clone(), sorted_notes(ws, f, n))).collect();
                    FilesCache { key, count: paths.len(), tree, ordered }
                }
            };
            if ws.settings.editing.two_pane {
                two_pane(ui, ws, st, &files.tree, active_path.as_ref(), pal, &mut ev);
            } else {
                file_tree(ui, ws, &files.ordered, active_path.as_ref(), pal, &mut ev);
            }
            let empty = files.count == 0;
            st.files = Some(files);
            if empty {
                let keys = crate::commands_ui::keys_of(ws, Command::NewNote);
                empty_state(ui, Icon::Files, "No notes yet", &format!("Press {keys} to write your first one."), pal);
            }
            open = ev.open.map(|(p, pinned)| {
                ws.features.nav.open_pinned |= pinned;
                (p, None)
            });
            file_action = ev.file_action;
            folder_action = ev.folder_action;
            if let Some(id) = ev.pin {
                quire_app::nav::pin(ws, id);
            }
            if let Some((folder, mode, shown)) = ev.sort
                && let Err(e) = quire_app::nav::set_sort_mode(ws, &folder, mode, &shown)
            {
                ws.notify(quire_app::workspace::NoticeLevel::Error, format!("Couldn't save the order: {e}"));
            }
            if let Some((folder, shown, note, before)) = ev.reorder
                && let Err(e) = quire_app::nav::move_note_in_order(ws, &folder, &shown, &note, before.as_ref())
            {
                ws.notify(quire_app::workspace::NoticeLevel::Error, format!("Couldn't save the order: {e}"));
            }
            if let Some(bookmark) = ev.bookmark {
                ws.toggle_bookmark(&bookmark);
            }
            if let Some((folder, icon)) = ev.icon
                && let Err(e) = quire_app::themes::set_folder_icon(ws, &folder, &icon)
            {
                ws.notify(quire_app::workspace::NoticeLevel::Error, format!("Couldn't save the icon: {e}"));
            }
        }
        SidebarTab::Search => {
            let search = Bookmark::Search(st.query.trim().to_string());
            panel_title(ui, "Search", pal, |ui| {
                if st.query.trim().is_empty() {
                    return;
                }
                let (icon, name) = if ws.is_bookmarked(&search) {
                    (Icon::BookmarkFilled, "Remove this search from the bookmarks")
                } else {
                    (Icon::Bookmark, "Bookmark this search")
                };
                if icon_button(ui, icon, name, false, pal).clicked() {
                    ws.toggle_bookmark(&search);
                }
            });
            let r =
                ui.add(egui::TextEdit::singleline(&mut st.query).hint_text("rope \"undo tree\" #tag -draft").desired_width(f32::INFINITY));
            if std::mem::take(&mut st.focus_query) {
                r.request_focus();
            }
            let (version, sv) = (ws.index().version(), ws.index().semantic_version());
            let stale = st.cache.as_ref().is_none_or(|(q, v, s, _)| *q != st.query || *v != version || *s != sv);
            if stale {
                let hits = ws.index().hybrid_search(&st.query, 50);
                st.page_hits = if st.query.trim().is_empty() || !ws.index().read().has_attachments() {
                    Vec::new()
                } else {
                    let filters = quire_app::index::SearchFilters { kind: quire_app::index::SearchKind::Attachments, ..Default::default() };
                    ws.index().search_sections(&st.query, &filters, 10)
                };
                st.corrections = if hits.is_empty() { Vec::new() } else { ws.index().read().corrections(&st.query) };
                st.cache = Some((st.query.clone(), version, sv, hits));
            }
            let hits = st.cache.as_ref().map_or_default(|c| c.3.clone());
            let meaning = hits.iter().filter(|h| h.by_meaning).count();
            let total = hits.len() + st.page_hits.len();
            let summary = match (st.query.trim().is_empty(), meaning) {
                (true, _) => String::new(),
                (false, 0) => format!("{total} results"),
                (false, m) => format!("{total} results · {m} by meaning (≈)"),
            };
            ui.label(RichText::new(summary).color(pal.muted).size(font::CAPTION));
            for correction in &st.corrections {
                ui.add(egui::Label::new(RichText::new(correction.to_string()).color(pal.text).size(font::SMALL)).wrap());
            }
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for h in &hits {
                    let resp = ui
                        .vertical(|ui| {
                            let t = ui
                                .horizontal_wrapped(|ui| {
                                    let t = text_button(ui, egui::Label::new(RichText::new(&h.title).strong().color(pal.strong)), pal);
                                    if h.by_meaning {
                                        ui.label(RichText::new("≈").color(pal.tag)).on_hover_text("Found by meaning, not exact words");
                                    }
                                    if let Some(hd) = h.heading.as_ref().filter(|hd| **hd != h.title) {
                                        ui.label(RichText::new(format!("› {hd}")).color(pal.muted).size(font::CAPTION));
                                    }
                                    t
                                })
                                .inner;
                            ui.add(egui::Label::new(highlighted(&h.snippet, &h.highlights, pal)).wrap());
                            ui.add_space(space::SNUG);
                            t
                        })
                        .inner;
                    if resp.clicked() {
                        let ix = ws.index().read();
                        let term = quire_app::index::Query::parse(&st.query).highlight_terms().into_iter().next();
                        let at = term.and_then(|t| ix.source(&h.path).and_then(|s| s.to_lowercase().find(&t))).or(h.offset);
                        open = Some((h.path.clone(), at));
                    }
                }
                if let Some(p) = crate::lock_ui::search_section(ui, ws, &st.query, pal) {
                    open = Some((p, None));
                }
                let mut open_page = None;
                for h in &st.page_hits {
                    let resp = ui
                        .vertical(|ui| {
                            let t = ui
                                .horizontal_wrapped(|ui| {
                                    let t = text_button(
                                        ui,
                                        egui::Label::new(RichText::new(h.path.file_name()).strong().color(pal.strong)),
                                        pal,
                                    );
                                    if let Some(p) = h.page {
                                        ui.label(RichText::new(format!("p. {p}")).color(pal.muted).size(font::CAPTION));
                                    }
                                    if h.by_meaning {
                                        ui.label(RichText::new("≈").color(pal.tag)).on_hover_text("Found by meaning, not exact words");
                                    }
                                    t
                                })
                                .inner;
                            ui.add(egui::Label::new(RichText::new(&h.snippet).color(pal.muted)).wrap());
                            ui.add_space(space::SNUG);
                            t
                        })
                        .inner;
                    if resp.clicked() {
                        open_page = Some((h.path.clone(), h.page));
                    }
                }
                if let Some((path, page)) = open_page {
                    let fragment = page.map(|p| format!("page={p}"));
                    if path.as_str().to_ascii_lowercase().ends_with(".pdf") {
                        quire_app::pdf_state::open_link(ws, &path, fragment.as_deref());
                    } else {
                        ws.request_ui(quire_app::workspace::UiRequest::OpenFile(path));
                    }
                }
            });
        }
        SidebarTab::Tags => {
            panel_title(ui, "Tags", pal, |_| {});
            let version = ws.index().version();
            if st.tags.as_ref().is_none_or(|(v, _)| *v != version)
                && let Some(ix) = ws.index().try_read()
            {
                st.tags = Some((version, Rc::new(ix.tags())));
            }
            let tags = st.tags.as_ref().map_or_default(|(_, t)| Rc::clone(t));
            let mut tag_color: Option<(String, Option<quire_app::themes::Rgba>)> = None;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for (i, (tag, count)) in tags.iter().enumerate() {
                    if tag.match_indices('/').any(|(at, _)| st.collapsed_tags.contains(&tag[..at])) {
                        continue;
                    }
                    let depth = tag.matches('/').count();
                    let leaf = tag.rsplit('/').next().unwrap_or(tag);
                    let has_children =
                        tags.get(i + 1).is_some_and(|(n, _)| n.strip_prefix(tag.as_str()).is_some_and(|r| r.starts_with('/')));
                    ui.horizontal(|ui| {
                        ui.add_space(depth as f32 * 14.0);
                        if has_children {
                            let folded = st.collapsed_tags.contains(tag);
                            let (arrow, does) = if folded { (Icon::ChevronRight, "Show") } else { (Icon::ChevronDown, "Hide") };
                            let name = format!("{does} the tags inside {tag}");
                            if icon_button(ui, arrow, &name, false, pal).clicked() && !st.collapsed_tags.remove(tag) {
                                st.collapsed_tags.insert(tag.clone());
                            }
                        } else {
                            ui.add_space(height::CONTROL);
                        }
                        let selected = st.open_tag.as_deref() == Some(tag.as_str());
                        let color = ws.features.themes.tag_color(tag).map_or(pal.tag, crate::theme::color);
                        let r = ui.selectable_label(selected, RichText::new(format!("#{leaf}")).color(color));
                        if r.clicked() {
                            st.open_tag = if selected { None } else { Some(tag.clone()) };
                        }
                        r.context_menu(|ui| {
                            ui.label(RichText::new("Colour").size(font::SMALL).color(pal.muted));
                            ui.horizontal_wrapped(|ui| {
                                ui.set_max_width(190.0);
                                for (name, c) in crate::theme_ui::TAG_COLORS {
                                    let choice = egui::Color32::from_rgb(c[0], c[1], c[2]);
                                    if swatch(ui, choice, name, choice == color, pal).clicked() {
                                        tag_color = Some((tag.clone(), Some([c[0], c[1], c[2], 255])));
                                        ui.close();
                                    }
                                }
                            });
                            if ws.features.themes.tag_colors.contains_key(&tag.to_lowercase()) && ui.button("No colour").clicked() {
                                tag_color = Some((tag.clone(), None));
                                ui.close();
                            }
                        });
                        ui.label(RichText::new(count.to_string()).color(pal.muted).size(font::CAPTION));
                    });
                    if st.open_tag.as_deref() == Some(tag.as_str()) {
                        if st.tag_notes.as_ref().is_none_or(|(v, t, _)| *v != version || t != tag)
                            && let Some(ix) = ws.index().try_read()
                        {
                            st.tag_notes = Some((version, tag.clone(), Rc::new(ix.notes_with_tag(tag))));
                        }
                        let notes = st.tag_notes.as_ref().filter(|(_, t, _)| t == tag).map_or_default(|(_, _, n)| Rc::clone(n));
                        for p in notes.iter() {
                            ui.horizontal(|ui| {
                                ui.add_space(depth as f32 * 14.0 + 18.0);
                                if ui.link(note_label(ws, p)).clicked() {
                                    open = Some((p.clone(), None));
                                }
                            });
                        }
                    }
                }
                if tags.is_empty() {
                    empty_state(ui, Icon::Tag, "No tags yet", "Tags like #idea or #area/topic show up here.", pal);
                }
            });
            if let Some((tag, c)) = tag_color
                && let Err(e) = quire_app::themes::set_tag_color(ws, &tag, c)
            {
                ws.notify(quire_app::workspace::NoticeLevel::Error, format!("Couldn't save the tag colour: {e}"));
            }
        }
        SidebarTab::Tasks => {
            panel_title(ui, "Tasks", pal, |_| {});
            let version = ws.notes_version();
            if st.tasks.as_ref().is_none_or(|(v, _)| *v != version)
                && let Some(t) = ws.try_with_notes(|n| n.tasks(false))
            {
                st.tasks = Some((version, Rc::new(t)));
            }
            let tasks = st.tasks.as_ref().map_or_default(|(_, t)| Rc::clone(t));
            ui.label(RichText::new(format!("{} open", tasks.len())).color(pal.muted).size(font::CAPTION));
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let mut last: Option<NotePath> = None;
                for (p, t) in tasks.iter() {
                    if last.as_ref() != Some(p) {
                        section(ui, pal, p.stem());
                        last = Some(p.clone());
                    }
                    let mut done = false;
                    ui.horizontal_wrapped(|ui| {
                        if ui.checkbox(&mut done, "").named(&format!("Done: {}", t.text)).on_hover_text("Mark done").changed()
                            && ws.open_note(p).is_some()
                        {
                            ws.jump_to_byte(t.offset);
                            ws.run(Command::ToggleTask);
                            ws.save_all();
                        }
                        if ui.link(&t.text).clicked() {
                            open = Some((p.clone(), Some(t.offset)));
                        }
                    });
                }
            });
        }
    }

    if let Some((p, a)) = file_action {
        apply_note_action(ui.ctx(), ws, &p, a, &mut out);
    }
    if let Some((folder, cmd)) = folder_action {
        if cmd == Command::NewInFolder {
            if let Err(e) = ws.new_note_in(&folder) {
                ws.notify(quire_app::workspace::NoticeLevel::Error, e);
            } else {
                out.jumped = true;
            }
        } else {
            out.run = Some(cmd);
        }
    }
    if let Some((p, _)) = open.as_ref().filter(|(p, _)| !p.is_markdown()) {
        ws.request_ui(quire_app::workspace::UiRequest::OpenFile(p.clone()));
    } else if let Some((p, at)) = open
        && ws.open_note(&p).is_some()
    {
        if let Some(b) = at {
            ws.jump_to_byte(b);
        }
        out.jumped = true;
        ui.ctx().request_repaint();
    }
    out
}
