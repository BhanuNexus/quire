// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt::Write as _;

use quire_base::dates;
use quire_index::views;
use quire_markdown::tasks::Format;
use quire_text::{EditKind, Transaction};
use quire_vault::NotePath;

use crate::document::DocId;
use crate::workspace::{NoticeLevel, Workspace};

impl Workspace {
    pub fn convert_task_to_note(&mut self) -> bool {
        let Some(doc) = self.active_doc() else { return false };
        let doc_id = doc.id;
        let from = doc.path.clone();
        let (line_no, _) = doc.buffer().line_col(doc.selection().head);
        let line = doc.buffer().line(line_no);
        let line = line.trim_end_matches(['\n', '\r']).to_string();
        let Some((marker, task)) = quire_plan::tasks::parse_line(&line) else {
            self.notify(NoticeLevel::Info, "Put the caret on a task line (- [ ] …) to make it a note");
            return false;
        };
        let rest = quire_plan::task_note::LineRest::of(&line, marker);
        let prefs = self.task_prefs();
        let mut new = quire_plan::task_note::from_inline(&task);
        if let Some(s) = quire_plan::task_note::status_for_checkbox(rest.checkbox, &prefs) {
            new.status = Some(s);
        }
        if quire_vault::sanitize_title(&new.title).trim().is_empty() {
            self.notify(NoticeLevel::Info, "This task has no text to name a note by");
            return false;
        }
        if task.text.trim_start().starts_with("[[") && task.text.trim_end().ends_with("]]") {
            self.notify(NoticeLevel::Info, "This task already links to a note");
            return false;
        }
        let locked = from.as_ref().and_then(|p| self.locked_folder_of(p));
        let made = match &locked {
            Some(f) if !self.is_unlocked(&f.path) => {
                self.notify(NoticeLevel::Info, format!("Unlock {}/ first", f.path));
                return false;
            }
            Some(f) => {
                let folder = format!("{}/{}", f.path, prefs.folder.trim_matches('/'));
                let name = format!("Task {}", dates::now_fmt("%Y-%m-%d"));
                self.new_task_in(&new, folder.trim_end_matches('/'), Some(&name), false)
            }
            None => self.new_task(&new, false),
        };
        let Some(path) = made else { return false };
        let link = if locked.is_some() { format!("{}|{}", path.stem(), new.title) } else { path.stem().to_string() };
        let new_line = rest.link_line(&line[..marker], &link);
        let Some(doc) = self.docs.iter_mut().find(|d| d.id == doc_id) else { return false };
        let start = doc.buffer().line_to_char(line_no);
        let end = start + line.chars().count();
        doc.apply_own(Transaction::replace(start, end, new_line), EditKind::Other);
        true
    }

    pub fn convert_note_to_task(&mut self) -> bool {
        let Some(doc) = self.active_doc() else { return false };
        let doc_id = doc.id;
        let from = doc.path.clone();
        let (line_no, _) = doc.buffer().line_col(doc.selection().head);
        let line = doc.buffer().line(line_no);
        let line = line.trim_end_matches(['\n', '\r']).to_string();
        let target = quire_plan::tasks::parse_line(&line).and_then(|(m, t)| {
            let inner = t.text.trim().strip_prefix("[[")?.strip_suffix("]]")?;
            let name = inner.split('|').next()?.split('#').next()?.trim().to_string();
            Some((m, name))
        });
        let Some((marker, name)) = target else {
            self.notify(NoticeLevel::Info, "Put the caret on a task line that links to a task note (- [ ] [[Note]])");
            return false;
        };
        let found = self.index().read().resolve(&name, from.as_ref());
        let Some(path) = found.or_else(|| self.vault()?.resolve(&name, from.as_ref())) else {
            self.notify(NoticeLevel::Info, format!("There's no note “{name}”"));
            return false;
        };
        let (note_locked, line_locked) = (self.locked_folder_of(&path), from.as_ref().and_then(|p| self.locked_folder_of(p)));
        if note_locked.as_ref().is_some_and(|n| line_locked.as_ref().is_none_or(|l| l.path != n.path)) {
            self.notify(NoticeLevel::Info, format!("“{}” is in a locked folder; its task can only go into a note there", path.stem()));
            return false;
        }
        let Some(note_text) = self.note_text_now_pub(&path) else { return false };
        let fm = quire_markdown::frontmatter::parse(&note_text);
        let props = fm.as_ref().map_or_default(|f| f.fields.clone());
        let prefs = self.task_prefs();
        let title = match props.iter().find(|(k, _)| k.eq_ignore_ascii_case("title")).and_then(|(_, v)| v.as_str()) {
            Some(t) if !t.trim().is_empty() => t.trim().to_string(),
            _ => self.index().read().get(&path).map_or_else(|| path.stem().to_string(), |r| r.title.clone()),
        };
        let body_start = fm.as_ref().map_or(0, |f| f.range.end);
        let body = &note_text[body_start..];
        let heading = body.lines().map(str::trim).find(|l| !l.is_empty()).and_then(|l| l.strip_prefix("# ")).map(str::trim);
        let title = heading.filter(|_| note_locked.is_some()).map_or(title, str::to_string);
        let Some(note) = quire_plan::task_note::read(&props, &title, &prefs, dates::now_local().offset().seconds()) else {
            self.notify(NoticeLevel::Info, format!("“{}” isn't a task note", path.stem()));
            return false;
        };
        let format = Format::from_setting(&self.settings.tasks.format);
        let rest = quire_plan::task_note::LineRest::of(&line, marker);
        let new_line = quire_plan::task_note::to_inline(&line[..marker], &note, &crate::task_timer::now(), format);
        let new_line = rest.restore(&new_line, marker, &note.status, &prefs);
        let rest_lines: Vec<&str> = body.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let body_empty = rest_lines.is_empty()
            || (rest_lines.len() == 1 && rest_lines[0].trim_start_matches('#').trim() == title.trim() && rest_lines[0].starts_with("# "));
        let raw_fm = &note_text[..body_start];
        let left = quire_plan::task_note::left_on_note(&props, raw_fm, &prefs);
        let Some(doc) = self.docs.iter_mut().find(|d| d.id == doc_id) else { return false };
        let start = doc.buffer().line_to_char(line_no);
        let end = start + line.chars().count();
        if doc.apply(Transaction::replace(start, end, new_line), EditKind::Other).is_err() {
            return false;
        }
        if body_empty && left.is_empty() && !self.docs.iter().any(|d| d.path.as_ref() == Some(&path)) {
            match self.vault().cloned().map(|v| v.trash(&path)) {
                Some(Ok(())) => {
                    self.index.remove(path.clone());
                    self.notify(NoticeLevel::Info, format!("Moved “{}” to .trash", path.stem()));
                }
                Some(Err(e)) => self.notify(NoticeLevel::Warn, format!("Kept “{}”: it couldn't be moved to the trash ({e})", path.stem())),
                None => {}
            }
        } else if !left.is_empty() {
            self.notify(NoticeLevel::Info, format!("Kept “{}”: a task line can't hold its {}", path.stem(), left.join(", ")));
        } else {
            self.notify(NoticeLevel::Info, format!("Kept “{}”: it has more than its properties", path.stem()));
        }
        true
    }

    pub fn convert_block(&mut self, doc: DocId, which: Option<usize>) -> bool {
        let Some(d) = self.doc(doc) else { return false };
        let text = d.text();
        let blocks = views::find_compat_blocks(&text);
        let caret_line = d.buffer().line_col(d.selection().head).0;
        let Some(b) = (match which {
            Some(i) => blocks.get(i),
            None => blocks.iter().find(|b| (b.open_line..=b.close_line).contains(&caret_line)),
        }) else {
            self.notify(NoticeLevel::Info, "Put the caret in a ```dataview or ```tasks block to convert it");
            return false;
        };
        if b.lang == "dataviewjs" {
            self.notify(NoticeLevel::Info, "DataviewJS runs code, which Quire never does; it can't be converted");
            return false;
        }
        let t = b.translate();
        let mut block = String::from("```quire-view\n");
        let source = if b.lang == "tasks" { "Tasks" } else { "Dataview" };
        writeln!(block, "# Converted from a {source} query").expect("a String takes any text");
        for u in &t.unsupported {
            writeln!(block, "# Not converted: {u}").expect("a String takes any text");
        }
        block.push_str(&t.spec);
        block.push_str("```");
        let (open, close) = (b.open_line, b.close_line);
        let Some(i) = self.docs.iter().position(|x| x.id == doc) else { return false };
        let buf = self.docs[i].buffer();
        let start = buf.line_to_char(open);
        let end_line_text = buf.line(close);
        let end = buf.line_to_char(close) + end_line_text.trim_end_matches(['\n', '\r']).chars().count();
        self.docs[i].apply_own(Transaction::replace(start, end, block), EditKind::Other);
        self.features.decor_generation += 1;
        true
    }
}

pub(super) fn convert_base(ws: &mut Workspace, path: &NotePath) {
    let Some(text) = ws.vault().and_then(|v| v.read(path).ok()) else { return };
    match quire_import::obsidian::base::parse(&text) {
        Ok(base) => {
            let title = path.stem().to_string();
            let note = quire_import::obsidian::base::to_note(&base, &title);
            let Some(vault) = ws.vault().cloned() else { return };
            let Ok(target) = vault.unique_path(path.folder(), &title) else { return };
            if ws.create_note_at(&target, &note, Some(0)).is_some() {
                ws.notify(NoticeLevel::Info, format!("Made {} from the base", target.as_str()));
            }
        }
        Err(e) => ws.notify(NoticeLevel::Error, e),
    }
}
