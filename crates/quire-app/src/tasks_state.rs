// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use quire_base::dates::{self, Date};
use quire_index::views::{self, CompatBlock};
use quire_markdown::Value;
use quire_markdown::tasks::{Format, marker_in_line};
use quire_plan::agenda::Agenda;
use quire_plan::periodic::Period;
use quire_text::{EditKind, Transaction};
use quire_vault::{NotePath, VaultEvent};

use crate::Command;
use crate::commands::Owner;
use crate::decor::{ActionId, Decoration, DecorationEvent, StatusItem, WidgetId};
use crate::document::{DocId, Document};
use crate::workspace::{NoticeLevel, UiRequest, Workspace};

mod board;
mod convert;
#[cfg(test)]
mod tests;

pub use board::{AGENDA_BOARD_FILE, AGENDA_BOARD_SPEC, BoardSetting, BoardTarget};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    ToggleTask { path: NotePath, offset: usize, text: String },
    ToggleTaskNote { path: NotePath, done: bool },
    OpenAt { path: NotePath, offset: usize },
    New { template: NotePath, title: Option<String>, folder: Option<String>, answers: Vec<(String, String)>, preset: Vec<(String, Value)> },
    FillTemplate { doc: DocId, answers: Vec<(String, String)> },
    SetProperty { path: NotePath, key: String, value: Value },
    ReviewNote(NotePath),
    KanbanMove { doc: DocId, from: usize, card: usize, to: usize, index: usize },
    ConvertBlock { doc: DocId, block: usize },
    OpenPeriod(Period, Date),
    ConvertBase(NotePath),
    Timer { task: Option<quire_plan::timer::TaskRef>, pomodoro: bool },
    LogUnlogged(Option<quire_plan::timer::TaskRef>),
    DiscardUnlogged,
    SetTaskProperty { path: NotePath, prop: quire_plan::task_note::Prop, value: Option<Value> },
    ViewSetting { target: BoardTarget, setting: BoardSetting },
    SetTaskField { path: NotePath, offset: usize, text: String, field: quire_markdown::tasks::Field, value: Option<String> },
    NewNoteIn { folder: String, title: String, preset: Vec<(String, Value)> },
    NewTask(Box<quire_plan::task_note::NewTask>, bool),
}

type NotesVersion = (u64, u64);
type Today = Date;
type AgendaCache = RefCell<Option<((NotesVersion, Today), Rc<Agenda>)>>;

type DocRevision = u64;

#[derive(Debug, Default)]
pub struct TasksState {
    periodic_loaded: bool,
    pub reminders: crate::reminders::RemindersState,
    pub(crate) agenda: AgendaCache,
    agenda_board: RefCell<Option<String>>,
    pub agenda_board_file: Option<std::path::PathBuf>,
    open_recurring: HashMap<DocId, (DocRevision, Vec<String>)>,
    pending: RefCell<Vec<Action>>,
    pub(crate) checked_new: HashSet<DocId>,
    pub refactor_start: Option<(bool, String)>,
    pub timer: crate::task_timer::TimerState,
    pub new_task_title: Option<String>,
}

const PENDING_WORK_CHECKED_EVERY: Duration = Duration::from_millis(50);

const KIND_SHIFT: u32 = 56;
const WIDGET_COMPAT: u64 = 1;
const WIDGET_KANBAN: u64 = 2;
const WIDGET_FILL: u64 = 3;
const ACTION_KANBAN_MOVE: u64 = 3;
const ACTION_CONVERT: u64 = 4;

const fn id(kind: u64, payload: u64) -> u64 {
    (kind << KIND_SHIFT) | (payload & ((1 << KIND_SHIFT) - 1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanWidget {
    Compat { doc: DocId, block: usize },
    Kanban { doc: DocId },
    Fill { doc: DocId },
}

impl PlanWidget {
    const fn encode(self) -> WidgetId {
        let (kind, doc, n) = match self {
            Self::Compat { doc, block } => (WIDGET_COMPAT, doc, block),
            Self::Kanban { doc } => (WIDGET_KANBAN, doc, 0),
            Self::Fill { doc } => (WIDGET_FILL, doc, 0),
        };
        WidgetId { owner: Owner::Plan, id: id(kind, ((n as u64 & 0xffff) << 32) | (doc.0 & 0xffff_ffff)) }
    }

    pub const fn decode(w: WidgetId) -> Option<Self> {
        let payload = w.id & ((1 << KIND_SHIFT) - 1);
        let doc = DocId(payload & 0xffff_ffff);
        let n = ((payload >> 32) & 0xffff) as usize;
        match w.id >> KIND_SHIFT {
            WIDGET_COMPAT => Some(Self::Compat { doc, block: n }),
            WIDGET_KANBAN => Some(Self::Kanban { doc }),
            WIDGET_FILL => Some(Self::Fill { doc }),
            _ => None,
        }
    }
}

pub const fn kanban_move_action(from: usize, card: usize, to: usize, index: usize) -> ActionId {
    let p = ((from as u64 & 0xff) << 40) | ((card as u64 & 0xffff) << 24) | ((to as u64 & 0xff) << 16) | (index as u64 & 0xffff);
    ActionId { owner: Owner::Plan, id: id(ACTION_KANBAN_MOVE, p) }
}

pub const fn convert_action(block: usize) -> ActionId {
    ActionId { owner: Owner::Plan, id: id(ACTION_CONVERT, block as u64) }
}

impl Workspace {
    pub fn plan_request(&self, a: Action) {
        self.features.tasks.pending.borrow_mut().push(a);
    }

    pub fn agenda(&self) -> Rc<Agenda> {
        self.agenda_with(true).expect("a blocking read always gives the agenda")
    }

    pub fn try_agenda(&self) -> Option<Rc<Agenda>> {
        self.agenda_with(false)
    }

    fn agenda_with(&self, wait: bool) -> Option<Rc<Agenda>> {
        let today = dates::today();
        let key = (self.notes_version(), today);
        if let Some((k, a)) = self.features.tasks.agenda.borrow().as_ref()
            && *k == key
        {
            return Some(Rc::clone(a));
        }
        let daily = self.period_path(Period::Daily, today);
        let collect = |n: &quire_index::Joined<'_>| {
            let mut tasks: Vec<(String, quire_markdown::Task)> = Vec::new();
            for r in n.records() {
                let p = r.path.as_str();
                tasks.extend(r.tasks.iter().map(|t| (p.to_string(), t.clone())));
                if let Some(t) = quire_plan::tasks::note_task(&r.properties, &r.title) {
                    tasks.push((p.to_string(), t));
                }
            }
            tasks
        };
        let tasks = if wait { self.with_notes(collect) } else { self.try_with_notes(collect)? };
        let a = Rc::new(quire_plan::agenda::build(tasks.iter().map(|(p, t)| (p.as_str(), t)), today, Some(daily.as_str())));
        *self.features.tasks.agenda.borrow_mut() = Some((key, Rc::clone(&a)));
        Some(a)
    }

    fn current_text(&self, path: &NotePath) -> Option<String> {
        if let Some(d) = self.docs.iter().find(|d| d.path.as_ref() == Some(path)) {
            return Some(d.text().to_string());
        }
        self.vault()?.read(path).ok()
    }

    pub fn toggle_task(&mut self, path: &NotePath, offset: usize, text: &str) -> bool {
        let Some(src) = self.current_text(path) else { return false };
        let Some(line_start) = find_task_line(&src, offset, text) else {
            self.notify(NoticeLevel::Warn, format!("That task has moved in {}; open the note to change it", path.stem()));
            return false;
        };
        let line_end = src[line_start..].find('\n').map_or(src.len(), |i| line_start + i);
        let line = src[line_start..line_end].trim_end_matches('\r');
        let Some((marker, task)) = quire_plan::tasks::parse_line(line) else { return false };
        let today = dates::today();
        let format = Format::from_setting(&self.settings.tasks.format);
        let replacement = if task.done {
            let undone = quire_markdown::tasks::set_done(line, marker, false);
            quire_markdown::tasks::set_field(&undone, marker, quire_markdown::tasks::Field::Done, None, format)
        } else {
            let Some(c) = quire_plan::tasks::complete(line, today, format) else { return false };
            if let Some(note) = &c.note {
                self.notify(NoticeLevel::Info, format!("Completed; no next occurrence: {note}"));
            }
            match c.next {
                Some(next) if self.settings.tasks.new_occurrence == "below" => format!("{}\n{next}", c.done),
                Some(next) => format!("{next}\n{}", c.done),
                None => c.done,
            }
        };
        let new_src = format!("{}{replacement}{}", &src[..line_start], &src[line_start + line.len()..]);
        let now = crate::history_ops::now_ms();
        match self.write_note_with_history(path, &src, &new_src, now) {
            Ok(_) => {
                self.forget_recurring(path);
                true
            }
            Err(e) => {
                self.notify(NoticeLevel::Error, e);
                false
            }
        }
    }

    pub fn set_task_field(
        &mut self,
        path: &NotePath,
        offset: usize,
        text: &str,
        field: quire_markdown::tasks::Field,
        value: Option<&str>,
    ) -> bool {
        let Some(src) = self.current_text(path) else { return false };
        let Some(line_start) = find_task_line(&src, offset, text) else {
            self.notify(NoticeLevel::Warn, format!("That task has moved in {}; open the note to change it", path.stem()));
            return false;
        };
        let line_end = src[line_start..].find('\n').map_or(src.len(), |i| line_start + i);
        let line = src[line_start..line_end].trim_end_matches('\r');
        let Some(marker) = marker_in_line(line) else { return false };
        let format = Format::from_setting(&self.settings.tasks.format);
        let new_line = quire_markdown::tasks::set_field(line, marker, field, value, format);
        let new_src = format!("{}{new_line}{}", &src[..line_start], &src[line_start + line.len()..]);
        match self.write_note_with_history(path, &src, &new_src, crate::history_ops::now_ms()) {
            Ok(_) => true,
            Err(e) => {
                self.notify(NoticeLevel::Error, e);
                false
            }
        }
    }

    fn forget_recurring(&mut self, path: &NotePath) {
        if let Some(d) = self.docs.iter().find(|d| d.path.as_ref() == Some(path)) {
            let (id, rev, keys) = (d.id, d.revision(), open_recurring(&d.text()));
            self.features.tasks.open_recurring.insert(id, (rev, keys));
        }
    }
}

fn find_task_line(src: &str, offset: usize, text: &str) -> Option<usize> {
    let check = |start: usize| -> bool {
        let end = src[start..].find('\n').map_or(src.len(), |i| start + i);
        quire_plan::tasks::parse_line(&src[start..end]).is_some_and(|(_, t)| text.is_empty() || t.text == text)
    };
    if offset <= src.len() && src.is_char_boundary(offset.min(src.len())) {
        let start = src[..offset.min(src.len())].rfind('\n').map_or(0, |i| i + 1);
        if check(start) {
            return Some(start);
        }
    }
    let mut at = 0;
    for line in src.split_inclusive('\n') {
        if marker_in_line(line).is_some() && check(at) {
            return Some(at);
        }
        at += line.len();
    }
    None
}

fn open_recurring(text: &str) -> Vec<String> {
    if !text.contains('🔁') && !text.contains("repeat::") {
        return Vec::new();
    }
    text.lines()
        .filter_map(|l| {
            let (_, t) = quire_plan::tasks::parse_line(l)?;
            (!t.done && t.recurrence.is_some()).then(|| l.trim().to_string())
        })
        .collect()
}

fn complete_ticked(ws: &mut Workspace) -> bool {
    let Some(doc) = ws.active_doc() else { return false };
    let (id, rev) = (doc.id, doc.revision());
    if ws.features.tasks.open_recurring.get(&id).is_some_and(|(r, _)| *r == rev) {
        return false;
    }
    let text = doc.text();
    let before = ws.features.tasks.open_recurring.get(&id).map(|(_, k)| k.clone());
    let now_open = open_recurring(&text);
    ws.features.tasks.open_recurring.insert(id, (rev, now_open.clone()));
    let Some(mut before) = before else { return false };
    for k in &now_open {
        if let Some(i) = before.iter().position(|b| b == k) {
            before.swap_remove(i);
        }
    }
    if before.is_empty() {
        return false;
    }
    let format = Format::from_setting(&ws.settings.tasks.format);
    let today = dates::today();
    let below = ws.settings.tasks.new_occurrence == "below";
    let mut edits: Vec<(usize, String, String)> = Vec::new();
    for (n, l) in text.lines().enumerate() {
        let Some((marker, t)) = quire_plan::tasks::parse_line(l) else { continue };
        if !t.done || t.done_on.is_some() || t.recurrence.is_none() {
            continue;
        }
        let key = quire_markdown::tasks::set_done(l, marker, false).trim().to_string();
        let Some(i) = before.iter().position(|b| *b == key) else { continue };
        before.swap_remove(i);
        let open_line = quire_markdown::tasks::set_done(l, marker, false);
        if let Some(c) = quire_plan::tasks::complete(&open_line, today, format) {
            let new = match c.next {
                Some(next) if below => format!("{}\n{next}", c.done),
                Some(next) => format!("{next}\n{}", c.done),
                None => c.done,
            };
            edits.push((n, l.to_string(), new));
        }
    }
    if edits.is_empty() {
        return false;
    }
    let Some(i) = ws.docs.iter().position(|d| d.id == id) else { return false };
    let doc = &mut ws.docs[i];
    let changes: Vec<quire_text::Change> = edits
        .iter()
        .map(|(n, old, new)| {
            let start = doc.buffer().line_to_char(*n);
            quire_text::Change::new(start, start + old.chars().count(), new.clone())
        })
        .collect();
    let sel = doc.selection();
    if let Ok(tx) = Transaction::new(changes) {
        let tx = tx.with_selection(sel);
        doc.apply_own(tx, EditKind::Other);
    }
    let (rev, keys) = (doc.revision(), open_recurring(&doc.text()));
    ws.features.tasks.open_recurring.insert(id, (rev, keys));
    true
}

fn run_actions(ws: &mut Workspace) -> bool {
    let actions: Vec<Action> = std::mem::take(&mut *ws.features.tasks.pending.borrow_mut());
    if actions.is_empty() {
        return false;
    }
    for a in actions {
        match a {
            Action::ToggleTask { path, offset, text } => {
                ws.toggle_task(&path, offset, &text);
            }
            Action::ToggleTaskNote { path, done } => {
                let is_done = ws.task_notes().iter().find(|(p, _)| *p == path).is_some_and(|(_, n)| n.task.done);
                if is_done != done {
                    ws.toggle_task_note(&path);
                }
            }
            Action::Timer { task, pomodoro } => match task {
                Some(t) => {
                    ws.start_timer(t, pomodoro);
                }
                None => {
                    ws.stop_timer();
                }
            },
            Action::LogUnlogged(task) => {
                ws.log_unlogged_to(task);
            }
            Action::DiscardUnlogged => {
                ws.discard_unlogged();
            }
            Action::SetTaskProperty { path, prop, value } => {
                ws.set_task_property(&path, prop, value);
            }
            Action::ViewSetting { target, setting } => board::set_board(ws, &target, &setting),
            Action::SetTaskField { path, offset, text, field, value } => {
                ws.set_task_field(&path, offset, &text, field, value.as_deref());
            }
            Action::NewNoteIn { folder, title, preset } => new_note_in(ws, &folder, &title, &preset),
            Action::NewTask(t, open) => {
                ws.new_task(&t, open);
            }
            Action::OpenAt { path, offset } => {
                if ws.open_note(&path).is_some() {
                    ws.jump_to_byte(offset);
                }
            }
            Action::New { template, title, folder, answers, preset } => {
                if let Some(Err(why)) = folder.as_deref().map(safe_new_note_folder) {
                    ws.notify(NoticeLevel::Warn, why);
                    continue;
                }
                let answers: HashMap<String, String> = answers.into_iter().collect();
                ws.new_note_from_template_titled(&template, title.as_deref(), folder.as_deref(), &answers, &preset);
            }
            Action::FillTemplate { doc, answers } => {
                let answers: HashMap<String, String> = answers.into_iter().collect();
                ws.fill_template_fields(doc, &answers);
            }
            Action::SetProperty { path, key, value } => {
                if !ws.set_note_property(&path, &key, &value) {
                    ws.notify(NoticeLevel::Warn, format!("Couldn't change {key} in “{}”", path.stem()));
                }
            }
            Action::ReviewNote(path) => {
                if ws.srs_start(Some(&path)) {
                    ws.request_ui(UiRequest::Feature(Command::StartReview));
                } else {
                    ws.notify(NoticeLevel::Info, format!("No flashcards are due in {}", path.stem()));
                }
            }
            Action::KanbanMove { doc, from, card, to, index } => kanban_move(ws, doc, from, card, to, index),
            Action::ConvertBlock { doc, block } => {
                ws.convert_block(doc, Some(block));
            }
            Action::OpenPeriod(p, d) => {
                ws.open_period(p, d);
            }
            Action::ConvertBase(path) => convert::convert_base(ws, &path),
        }
    }
    true
}

pub(crate) fn safe_new_note_folder(folder: &str) -> Result<(), String> {
    let f = folder.replace('\\', "/");
    let rel = f.strip_suffix('/').unwrap_or(&f);
    let ok = !f.starts_with('/') && (rel.is_empty() || quire_base::path::Rule::ViewFolder.accepts(rel));
    if ok { Ok(()) } else { Err(format!("New notes can't go in “{folder}”: pick a folder inside the vault that isn't hidden")) }
}

fn new_note_in(ws: &mut Workspace, folder: &str, title: &str, preset: &[(String, Value)]) {
    let Some(vault) = ws.vault().cloned() else { return };
    if let Err(why) = safe_new_note_folder(folder) {
        ws.notify(NoticeLevel::Warn, why);
        return;
    }
    let Ok(path) = vault.unique_path(folder, title) else { return };
    let mut text = format!("# {}\n", path.stem());
    for (k, v) in preset {
        text = quire_markdown::frontmatter::set_field(&text, k, v).apply(&text);
    }
    match vault.write_if(&path, None, &text) {
        Ok(true) => {
            ws.index.upsert(path.clone(), text);
            ws.notify(NoticeLevel::Info, format!("Made {}", path.as_str()));
        }
        Ok(false) => ws.notify(NoticeLevel::Warn, format!("{} already exists", path.as_str())),
        Err(e) => ws.notify(NoticeLevel::Error, format!("Couldn't create {}: {e}", path.stem())),
    }
}

fn kanban_move(ws: &mut Workspace, doc: DocId, from: usize, card: usize, to: usize, index: usize) {
    let Some(i) = ws.docs.iter().position(|d| d.id == doc) else { return };
    let text = ws.docs[i].text().to_string();
    if let Some(out) = quire_import::obsidian::kanban::move_card(&text, from, card, to, index)
        && out != text
    {
        ws.docs[i].replace_minimally(&out);
        ws.features.decor_generation += 1;
    }
}

pub(crate) fn tick(ws: &mut Workspace, now: Instant) -> bool {
    let _ = now;
    if ws.vault().is_none() {
        return false;
    }
    let mut changed = !ws.features.tasks.periodic_loaded;
    if changed {
        ws.features.tasks.periodic_loaded = true;
        crate::periodic::load(ws);
    }
    if !ws.index.status().busy && ws.index.version() > 0 {
        crate::srs_state::ensure_loaded(ws);
        crate::srs_state::track_edits(ws);
    }
    changed |= crate::srs_state::poll_load(ws);
    changed |= crate::reminders::tick(ws);
    changed |= ws.timer_tick();
    if ws.features.meta.poll() {
        changed = true;
        let skipped = ws.features.meta.preview.as_ref().map_or(0, |p| p.refused.len());
        if skipped > 0 {
            ws.notify(
                NoticeLevel::Warn,
                format!("{skipped} note(s) left out: the change would go through a property this editor keeps as text (nested too deeply, or a list of maps)"),
            );
        }
    }
    changed |= run_actions(ws);
    changed |= complete_ticked(ws);
    changed |= crate::templates_ui_state::fill_new_notes(ws);
    changed
}

pub(crate) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    let now = dates::now_local().datetime();
    let mut due = ws.features.tasks.reminders.next_due(now).map(|t| {
        let ms = (dates::ms_at_offset(t, 0).unwrap_or(0) - dates::ms_at_offset(now, 0).unwrap_or(0)).max(0);
        Duration::from_millis(u64::try_from(ms).unwrap_or(0))
    });
    if ws.features.meta.busy() || !ws.features.tasks.pending.borrow().is_empty() {
        due = Some(due.map_or(PENDING_WORK_CHECKED_EVERY, |d| d.min(PENDING_WORK_CHECKED_EVERY)));
    }
    if ws.timer().is_some() {
        let ms = dates::now_local().timestamp().subsec_millisecond().clamp(0, 999);
        let next = Duration::from_millis(1000 - u64::try_from(ms).unwrap_or(0));
        due = Some(due.map_or(next, |d| d.min(next)));
    }
    due.map(|d| Instant::now() + d)
}

pub(crate) const fn available(ws: &Workspace, cmd: Command) -> bool {
    let _ = ws;
    matches!(cmd.owner(), Owner::Plan)
}

fn word_at_caret(ws: &Workspace) -> Option<(bool, String)> {
    let doc = ws.active_doc()?;
    let (line_no, col) = doc.buffer().line_col(doc.selection().head);
    let line = doc.buffer().line(line_no);
    let chars: Vec<char> = line.chars().collect();
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '#' | '.');
    let (mut a, mut b) = (col.min(chars.len()), col.min(chars.len()));
    while a > 0 && is_word(chars[a - 1]) {
        a -= 1;
    }
    while b < chars.len() && is_word(chars[b]) {
        b += 1;
    }
    let w: String = chars[a..b].iter().collect();
    let w = w.trim_matches('.');
    if let Some(t) = w.strip_prefix('#').filter(|t| !t.is_empty()) {
        return Some((true, t.to_string()));
    }
    let t = line.trim_start();
    let fm_end = doc.extracted().front_matter.as_ref().map_or(0, |f| doc.buffer().char_to_line(doc.byte_to_char(f.range.end)));
    if line_no < fm_end
        && let Some((k, _)) = t.split_once(':')
    {
        return Some((false, k.trim().to_string()));
    }
    None
}

pub(crate) fn run(ws: &mut Workspace, cmd: Command) -> Option<UiRequest> {
    use Command as C;
    let today = dates::today();
    match cmd {
        C::ShowAgenda | C::ShowCalendar | C::NewTask | C::TimeReport => return Some(UiRequest::Feature(cmd)),
        C::OpenWeeklyNote | C::OpenMonthlyNote | C::OpenYearlyNote => {
            let p = match cmd {
                C::OpenWeeklyNote => Period::Weekly,
                C::OpenMonthlyNote => Period::Monthly,
                _ => Period::Yearly,
            };
            ws.open_period(p, today);
        }
        C::NextPeriod | C::PrevPeriod => {
            if !ws.step_period(if cmd == C::NextPeriod { 1 } else { -1 }) {
                ws.notify(NoticeLevel::Info, "Open a daily, weekly, monthly or yearly note first");
            }
        }
        C::StartReview | C::ReviewThisNote => {
            crate::srs_state::load(ws);
            let note = if cmd == C::ReviewThisNote { ws.active_doc().and_then(|d| d.path.clone()) } else { None };
            if cmd == C::ReviewThisNote && note.is_none() {
                ws.notify(NoticeLevel::Info, "Open a note with flashcards first");
                return None;
            }
            if ws.srs_start(note.as_ref()) {
                return Some(UiRequest::Feature(cmd));
            }
            let (due, new) = ws.srs_due_counts();
            let msg = if ws.srs_cards().is_empty() {
                "No flashcards yet. Write “Question :: Answer” in a note tagged #flashcards (or with srs: true).".to_string()
            } else if cmd == C::ReviewThisNote {
                "Nothing to review in this note today.".to_string()
            } else {
                format!("Nothing to review today ({due} due, {new} new).")
            };
            ws.notify(NoticeLevel::Info, msg);
        }
        C::AddCardIds => {
            let n = ws.srs_add_ids();
            ws.notify(
                NoticeLevel::Info,
                if n == 0 {
                    "Every flashcard in this note already has an id".to_string()
                } else {
                    format!("Added {n} card id{}", if n == 1 { "" } else { "s" })
                },
            );
        }
        C::RenameTag | C::RenameProperty => {
            let at = word_at_caret(ws);
            ws.features.tasks.refactor_start = match (cmd, at) {
                (C::RenameTag, Some((true, t))) => Some((true, t)),
                (C::RenameProperty, Some((false, k))) => Some((false, k)),
                (C::RenameTag, _) => Some((true, String::new())),
                _ => Some((false, String::new())),
            };
            ws.features.meta.preview = None;
            return Some(UiRequest::Feature(cmd));
        }
        C::ConvertTaskToNote => {
            ws.convert_task_to_note();
        }
        C::ConvertNoteToTask => {
            ws.convert_note_to_task();
        }
        C::StartStopTimer => {
            ws.toggle_timer_at_caret(false);
        }
        C::StartPomodoro => {
            ws.toggle_timer_at_caret(true);
        }
        C::StopTimer => {
            ws.timer_load();
            if ws.timer().is_none() {
                ws.notify(NoticeLevel::Info, "No timer is running");
            } else {
                ws.stop_timer();
            }
        }
        C::ConvertToView => {
            if let Some(id) = ws.active_doc().map(|d| d.id) {
                ws.convert_block(id, None);
            } else {
                ws.notify(NoticeLevel::Info, "Open a note with a ```dataview or ```tasks block first");
            }
        }
        _ => ws.notify(NoticeLevel::Info, format!("{} isn't available yet", cmd.info().title.trim_end_matches('…'))),
    }
    None
}

pub(crate) fn decorations(ws: &Workspace, doc: &Document, out: &mut Vec<Decoration>) {
    if doc.large {
        return;
    }
    let text = doc.text();
    if text.contains("```") || text.contains("~~~") {
        for (i, b) in views::find_compat_blocks(&text).iter().enumerate() {
            out.push(Decoration::widget(b.close_line, PlanWidget::Compat { doc: doc.id, block: i }.encode()));
        }
    }
    let fm = doc.extracted().front_matter.clone();
    if let Some(f) = fm.as_ref().filter(|f| f.get("kanban-plugin").is_some()) {
        let last = doc.buffer().char_to_line(doc.byte_to_char(f.range.end)).saturating_sub(1);
        out.push(Decoration::widget(last, PlanWidget::Kanban { doc: doc.id }.encode()));
    }
    if text.contains("{{")
        && let Some((r, _)) = quire_vault::templates::pending_prompts(&text).first()
    {
        let line = doc.buffer().char_to_line(doc.byte_to_char(r.start));
        out.push(Decoration::widget(line, PlanWidget::Fill { doc: doc.id }.encode()));
    }
    let _ = ws;
}

pub(crate) fn decoration_event(ws: &mut Workspace, ev: &DecorationEvent) {
    let payload = ev.action.id & ((1 << KIND_SHIFT) - 1);
    match ev.action.id >> KIND_SHIFT {
        ACTION_KANBAN_MOVE => {
            let (from, card, to, index) = ((payload >> 40) & 0xff, (payload >> 24) & 0xffff, (payload >> 16) & 0xff, payload & 0xffff);
            kanban_move(ws, ev.doc, from as usize, card as usize, to as usize, index as usize);
        }
        ACTION_CONVERT => {
            ws.convert_block(ev.doc, Some(payload as usize));
        }
        _ => {}
    }
}

pub(crate) fn vault_event(ws: &mut Workspace, ev: &VaultEvent) {
    let _ = (ws, ev);
}

pub(crate) fn vault_opened(ws: &mut Workspace) {
    ws.features.tasks = TasksState::default();
    ws.features.periodic = crate::periodic::PeriodicState::default();
    ws.features.srs = crate::srs_state::SrsState::default();
    ws.features.meta = crate::meta_refactor::MetaState::default();
}

pub(crate) fn status(ws: &Workspace, out: &mut Vec<StatusItem>) {
    if ws.vault().is_none() {
        return;
    }
    if let (Some(r), Some((secs, phase))) = (ws.timer(), ws.timer_clock()) {
        let clock = quire_plan::time::format_clock(secs);
        let (text, tooltip) = match phase {
            _ if r.unlogged.is_some() => (
                format!("⚠ {clock} not logged"),
                format!(
                    "A session on “{}” couldn't be logged — click to try again, or put the caret on a task and press Start/stop timer to log it there",
                    r.task.title
                ),
            ),
            Some(p) => (format!("🍅 {clock} {}", r.task.title), format!("{} · {} — click to stop", p.label(), r.task.title)),
            None => (format!("⏱ {clock} {}", r.task.title), format!("Timing “{}” — click to stop and log it", r.task.title)),
        };
        out.push(StatusItem { owner: Owner::Plan, text, tooltip, command: Some(Command::StopTimer), warn: false });
    }
    let reminders = ws.features.tasks.reminders.active().len();
    if reminders > 0 {
        out.push(StatusItem {
            owner: Owner::Plan,
            text: format!("{reminders} reminder{}", if reminders == 1 { "" } else { "s" }),
            tooltip: format!("{reminders} reminder{} — open the Agenda", if reminders == 1 { "" } else { "s" }),
            command: Some(Command::ShowAgenda),
            warn: true,
        });
    }
    if ws.features.srs.is_loaded() {
        let (due, new) = ws.srs_due_counts();
        if due + new > 0 {
            out.push(StatusItem {
                owner: Owner::Plan,
                text: format!(
                    "{} card{} to review",
                    due + new.min(crate::srs_state::NEW_PER_SESSION),
                    if due + new == 1 { "" } else { "s" }
                ),
                tooltip: format!("{due} due, {new} new — review (Ctrl+Alt+R)"),
                command: Some(Command::StartReview),
                warn: false,
            });
        }
    }
}

pub fn compat_blocks(doc: &Document) -> Vec<CompatBlock> {
    views::find_compat_blocks(&doc.text())
}
