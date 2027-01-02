// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashSet;
use std::time::{Duration, Instant};

use quire_app::Workspace;
use quire_app::drawings::{self, Saved};
use quire_app::vault::{NotePath, Vault};
use quire_app::workspace::{NotSaved, NoticeLevel};
use quire_canvas::drawing::Drawing;
use quire_canvas::excalidraw;

use super::{DrawingEditor, Elsewhere, Keep, OnConflict, SAVE_AFTER};

const RETRY_AFTER: Duration = Duration::from_secs(10);

impl Drop for DrawingEditor {
    fn drop(&mut self) {
        self.finish_typing();
        let (Some(d), Some(vault)) = (&self.d, &self.vault) else { return };
        if !self.dirty && self.conflict.is_none() {
            return;
        }
        let text = d.to_text();
        if text == self.disk_text {
            return;
        }
        let written = self.conflict.is_none() && crate::canvas_ui::write_checked(vault, &self.path, &self.disk_text, &text);
        #[expect(
            clippy::print_stderr,
            reason = "the last resort when the editor is dropped without close(): no workspace is left for a notice, so the log is all there is"
        )]
        if !written && let Err(e) = write_edits_copy(vault, &self.path, &text) {
            eprintln!("quire: couldn't keep the unsaved edits of {}: {e}", self.path);
        }
    }
}

impl DrawingEditor {
    pub(super) fn load(&mut self, ws: &Workspace) {
        self.loaded = true;
        self.vault = ws.vault().cloned();
        self.disk_gen = ws.features.canvas.disk_generation(&self.path);
        self.locked_folder = ws.vault().is_some_and(|v| v.locked_folder(&self.path).is_some());
        match drawings::read_drawing(ws, &self.path) {
            Ok(t) => {
                match Drawing::parse(&t) {
                    Ok(d) => {
                        self.grid = d.state.elements.is_empty() || self.grid;
                        if d.markdown_edits() > 0 {
                            self.notice = Some(format!(
                                "{} text{} edited in the note's Markdown taken into the drawing",
                                d.markdown_edits(),
                                if d.markdown_edits() == 1 { "" } else { "s" }
                            ));
                        }
                        self.d = Some(d);
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e),
                }
                self.disk_text = t;
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn reload(&mut self, text: String) {
        match Drawing::parse(&text) {
            Ok(d) => {
                let ids: HashSet<String> = d.state.elements.iter().filter_map(|e| e.str("id").map(str::to_string)).collect();
                self.sel.retain(|s| ids.contains(s));
                self.d = Some(d);
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
        self.disk_text = text;
        self.hist.clear();
        self.cache.clear();
        self.dirty = false;
        self.typing = None;
        self.drag = None;
    }

    pub(super) fn absorb(&mut self, ws: &mut Workspace) {
        let generation = ws.features.canvas.disk_generation(&self.path);
        if generation == self.disk_gen {
            return;
        }
        self.disk_gen = generation;
        let Some(vault) = self.vault.clone() else { return };
        let theirs = match drawings::read_drawing_in(&vault, &self.path) {
            Ok(t) => t,
            Err(_) if vault.exists(&self.path) => return,
            Err(_) => {
                if let Some(to) = self.renamed_to() {
                    ws.notify(NoticeLevel::Info, format!("“{}” was renamed to “{}”", self.title_text(), to.file_name()));
                    self.path = to;
                    self.disk_gen = ws.features.canvas.disk_generation(&self.path);
                } else if self.conflict.is_none() {
                    self.conflict = Some(Elsewhere::Deleted);
                    ws.notify(NoticeLevel::Warn, format!("“{}” was deleted or moved elsewhere", self.title_text()));
                }
                return;
            }
        };
        if theirs == self.disk_text {
            return;
        }
        if !self.dirty && self.conflict.is_none() {
            self.reload(theirs);
            ws.notify(NoticeLevel::Info, format!("Reloaded “{}” (changed on disk)", self.title_text()));
        } else {
            self.conflict = Some(Elsewhere::Changed(theirs));
            ws.notify(
                NoticeLevel::Warn,
                format!("“{}” changed elsewhere while you were editing it: choose what to keep", self.title_text()),
            );
        }
    }

    fn renamed_to(&self) -> Option<NotePath> {
        let vault = self.vault.as_ref()?;
        let listed = vault.storage().list_under(self.path.folder()).ok()?;
        let found: Vec<NotePath> = listed
            .into_iter()
            .map(|p| quire_app::vault::lock::plain_name(&p).unwrap_or(p))
            .filter(|p| *p != self.path && excalidraw::is_drawing(p.as_str()))
            .filter(|p| drawings::read_drawing_in(vault, p).is_ok_and(|t| t == self.disk_text))
            .take(2)
            .collect();
        let [only_match] = found.as_slice() else { return None };
        Some(only_match.clone())
    }

    pub(super) fn title_text(&self) -> String {
        let n = self.path.file_name();
        n.strip_suffix(".md").unwrap_or(n).to_string()
    }

    pub(super) fn save(&mut self, ws: &mut Workspace) {
        self.save_as(ws, OnConflict::Ask);
    }

    pub(super) fn save_as(&mut self, ws: &mut Workspace, on_conflict: OnConflict) {
        let Some(d) = &self.d else { return };
        if !self.dirty || self.error.is_some() || self.conflict.is_some() {
            return;
        }
        let text = d.to_text();
        if text == self.disk_text {
            self.dirty = false;
            return;
        }
        let Some(vault) = self.vault.clone() else { return };
        match drawings::save_drawing_in(ws, &vault, &self.path, &self.disk_text, &text) {
            Saved::Written => {
                self.disk_text = text;
                self.dirty = false;
                self.save_failed = None;
                ws.saved_after_all(&NotSaved::File(self.path.clone()));
                self.refresh_pictures();
            }
            Saved::ChangedElsewhere(theirs) => {
                self.conflict = Some(Elsewhere::from(theirs));
                if on_conflict == OnConflict::Ask {
                    ws.notify(NoticeLevel::Warn, format!("“{}” changed elsewhere: choose what to keep", self.title_text()));
                } else {
                    ws.notify(
                        NoticeLevel::Warn,
                        format!("“{}” changed elsewhere: your edits are kept in a copy beside it", self.title_text()),
                    );
                }
            }
            Saved::Failed(e) => {
                if self.save_failed.is_none() {
                    ws.notify_not_saved(NotSaved::File(self.path.clone()), format!("Couldn't save “{}”: {e}", self.title_text()));
                }
                self.save_failed = Some(Instant::now());
            }
        }
    }

    fn refresh_pictures(&self) {
        if let (Some(ctx), Some(abs)) = (&self.ctx, self.vault.as_ref().and_then(|v| v.storage().absolute(&self.path))) {
            ctx.forget_image(&format!("file://{}", abs.display()));
        }
    }

    pub(super) fn resolve(&mut self, ws: &mut Workspace, keep: Keep) {
        if keep == Keep::Theirs && self.conflict == Some(Elsewhere::Deleted) {
            if self.keep_edits_in_copy(ws) {
                self.done = true;
            }
            return;
        }
        let Some(theirs) = self.conflict.take() else { return };
        let mine = self.d.as_ref().map(Drawing::to_text);
        let (copy_text, label) =
            if keep == Keep::Mine { (theirs.text().map(str::to_string), "changed elsewhere") } else { (mine, "my edits") };
        if let Some(t) = copy_text {
            let Some(vault) = self.vault.clone() else { return };
            let Some(copy) = drawings::copy_path_in(&vault, &self.path, label) else { return };
            if let Err(e) = vault.write(&copy, &t) {
                ws.notify(NoticeLevel::Error, format!("Couldn't keep a copy: {e}"));
                self.conflict = Some(theirs);
                return;
            }
            ws.notify(NoticeLevel::Info, format!("The other version is in “{}”", copy.file_name()));
        }
        if keep == Keep::Mine {
            self.disk_text = theirs.text().unwrap_or_default().to_string();
            self.dirty = true;
            self.save(ws);
        } else if let Elsewhere::Changed(t) = theirs {
            self.reload(t);
        }
    }

    pub(super) fn keep_edits_in_copy(&mut self, ws: &mut Workspace) -> bool {
        let (Some(d), Some(vault)) = (&self.d, self.vault.clone()) else { return true };
        let text = d.to_text();
        if text == self.disk_text {
            self.dirty = false;
            return true;
        }
        match write_edits_copy(&vault, &self.path, &text) {
            Ok(copy) => {
                ws.notify(NoticeLevel::Info, format!("Your edits of “{}” are kept in “{}”.", self.title_text(), copy.file_name()));
                self.dirty = false;
                self.conflict = None;
                true
            }
            Err(e) => {
                ws.notify(NoticeLevel::Error, format!("Couldn't keep a copy of the edits of “{}”: {e}", self.title_text()));
                false
            }
        }
    }

    pub(super) fn report_unsaved(&mut self, ws: &mut Workspace) {
        let flag = std::rc::Rc::clone(self.unsaved.get_or_insert_with(|| ws.features.canvas.register_drawing(&self.path)));
        if ws.features.canvas.save_now != self.save_seen {
            self.save_seen = ws.features.canvas.save_now;
            if self.dirty {
                self.drag = None;
                self.finish_typing();
                self.save(ws);
            }
        }
        flag.set(self.dirty && self.error.is_none());
    }

    pub(super) fn autosave(&mut self, ws: &mut Workspace) {
        if !self.dirty || self.drag.is_some() || self.typing.is_some() {
            return;
        }
        let wait = self.save_failed.map_or(SAVE_AFTER, |_| RETRY_AFTER);
        let since = self.save_failed.map_or(self.last_edit, |t| t.max(self.last_edit));
        if since.elapsed() >= wait {
            self.save(ws);
        } else if let Some(ctx) = &self.ctx {
            ctx.request_repaint_after(wait.saturating_sub(since.elapsed()));
        }
    }
}

fn write_edits_copy(vault: &Vault, path: &NotePath, text: &str) -> Result<NotePath, String> {
    let (stem, ext) = drawings::split_name(path);
    for n in 1..1000 {
        let copy = NotePath::join(path.folder(), &format!("{stem} (unsaved edits {n}){ext}"));
        match vault.write_if(&copy, None, text) {
            Ok(true) => return Ok(copy),
            Ok(false) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("every name for a copy is taken".to_string())
}
