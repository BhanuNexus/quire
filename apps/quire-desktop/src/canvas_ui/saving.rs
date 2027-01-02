// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::Instant;

use quire_app::Workspace;
use quire_app::drawings::{self, Saved};
use quire_app::vault::{NotePath, Vault};
use quire_app::workspace::{NotSaved, NoticeLevel};

use super::{CanvasSurface, loader};

impl Drop for CanvasSurface {
    fn drop(&mut self) {
        self.finish_editing();
        if self.has_unsaved() {
            self.save_last_resort();
        }
    }
}

impl CanvasSurface {
    pub(super) fn load(&mut self, ws: &Workspace) {
        let Some(vault) = ws.vault().cloned() else { return };
        self.disk_gen = ws.features.canvas.disk_generation(&self.path);
        match vault.read(&self.path) {
            Ok(t) => {
                match quire_canvas::parse(&t) {
                    Ok(c) => {
                        self.canvas = c;
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e),
                }
                self.disk_text = t;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        self.vault = Some(vault);
        self.loaded = true;
    }

    pub(super) fn absorb(&mut self, ws: &mut Workspace) {
        self.disk_gen = ws.features.canvas.disk_generation(&self.path);
        let Some(vault) = self.vault.clone() else { return };
        let Ok(theirs) = vault.read(&self.path) else { return };
        self.take_in(ws, &vault, theirs);
    }

    fn take_in(&mut self, ws: &mut Workspace, vault: &Vault, theirs: String) {
        if theirs == self.disk_text {
            return;
        }
        if !self.dirty {
            match quire_canvas::parse(&theirs) {
                Ok(c) => {
                    self.canvas = c;
                    self.error = None;
                    self.galleys.clear();
                    self.disk_text = theirs;
                    return;
                }
                Err(e) if !self.has_unsaved() => {
                    self.error = Some(e);
                    self.disk_text = theirs;
                    return;
                }
                Err(_) => {}
            }
        }
        let one_node_per_line = |t: &str| quire_canvas::parse(t).map(|c| quire_canvas::to_canonical(&c));
        let (Ok(base), Ok(other)) = (one_node_per_line(&self.disk_text), one_node_per_line(&theirs)) else {
            self.keep_theirs(ws, vault, &theirs, "changed elsewhere in a form Quire can't read");
            self.disk_text = theirs;
            self.dirty = true;
            self.last_edit = Instant::now();
            return;
        };
        let ours = quire_canvas::to_canonical(&self.canvas);
        let m = quire_app::text::merge::merge3(&base, &ours, &other);
        if let Some(c) = m.is_clean().then(|| quire_canvas::parse(&m.text)).and_then(Result::ok) {
            self.canvas = c;
            self.error = None;
            self.galleys.clear();
            ws.notify(NoticeLevel::Info, format!("{} was also changed elsewhere; both changes are kept.", self.path.file_name()));
        } else {
            self.keep_theirs(ws, vault, &theirs, "was changed elsewhere in the same places");
        }
        self.disk_text = theirs;
        self.dirty = true;
        self.last_edit = Instant::now();
    }

    fn keep_theirs(&mut self, ws: &mut Workspace, vault: &Vault, theirs: &str, what: &str) {
        drawings::keep_their_version(ws, vault, &self.path, theirs);
        let name = self.path.file_name().to_string();
        if let Some(copy) = self.write_copy(vault, theirs) {
            self.version_without_copy = None;
            ws.notify(NoticeLevel::Warn, format!("{name} {what}; your version is kept and the other is in {}.", copy.file_name()));
        } else {
            self.version_without_copy = Some(theirs.to_string());
            ws.notify(
                NoticeLevel::Warn,
                format!(
                    "{name} {what}. Quire couldn't write a copy of the other version; it is in the version history, and your version is not saved over it until a copy can be written."
                ),
            );
        }
    }

    fn write_copy(&self, vault: &Vault, text: &str) -> Option<NotePath> {
        (1..1000).find_map(|n| {
            let tag = if n == 1 { String::new() } else { format!(" {n}") };
            let p = NotePath::join(self.path.folder(), &format!("{} (changed elsewhere{tag}).canvas", self.path.stem()));
            match vault.write_if(&p, None, text) {
                Ok(true) => Some(Some(p)),
                Ok(false) => None,
                Err(_) => Some(None),
            }
        })?
    }

    pub(super) fn save(&mut self, ws: &mut Workspace) {
        let Some(vault) = self.vault.clone() else { return };
        if self.error.is_some() && !self.has_unsaved() {
            return;
        }
        let name = self.path.file_name().to_string();
        let mut failure: Option<String> = None;
        if let Some(theirs) = self.version_without_copy.take() {
            if let Some(copy) = self.write_copy(&vault, &theirs) {
                ws.notify(NoticeLevel::Info, format!("A copy of the other version of {name} is now in {}.", copy.file_name()));
            } else {
                self.version_without_copy = Some(theirs);
                failure = Some("a copy of the version changed elsewhere can't be written".to_string());
            }
        }
        let dirty_sketches: Vec<NotePath> = self.sketches.iter().filter(|(_, e)| e.dirty).map(|(p, _)| p.clone()).collect();
        for p in dirty_sketches {
            let Some(e) = self.sketches.get_mut(&p) else { continue };
            let t = quire_canvas::ink::to_svg(&e.sketch);
            if t == e.disk_text {
                e.dirty = false;
                continue;
            }
            match drawings::save_drawing_in(ws, &vault, &p, &e.disk_text, &t) {
                Saved::Written => {
                    e.disk_text = t;
                    e.dirty = false;
                    if let (Some(ctx), Some(abs)) = (&self.ctx, vault.storage().absolute(&p)) {
                        loader::forget(ctx, &abs);
                    }
                }
                Saved::ChangedElsewhere(Some(theirs)) => {
                    e.disk_text = theirs;
                    self.last_edit = Instant::now();
                    ws.notify(
                        NoticeLevel::Warn,
                        format!(
                            "The sketch {} changed elsewhere; your drawing is kept and the other version is in its history.",
                            p.file_name()
                        ),
                    );
                }
                Saved::ChangedElsewhere(None) => failure = Some(format!("{} can't be read to check it", p.file_name())),
                Saved::Failed(m) => failure = Some(m),
            }
        }
        let is_unchanged = quire_canvas::parse(&self.disk_text).is_ok_and(|c| c == self.canvas);
        let may_replace_the_file = self.version_without_copy.is_none();
        if may_replace_the_file && is_unchanged {
            self.dirty = false;
        } else if may_replace_the_file {
            let text = quire_canvas::to_canonical(&self.canvas);
            match drawings::save_drawing_in(ws, &vault, &self.path, &self.disk_text, &text) {
                Saved::Written => {
                    self.disk_text = text;
                    self.dirty = false;
                }
                Saved::ChangedElsewhere(Some(theirs)) => {
                    self.take_in(ws, &vault, theirs);
                }
                Saved::ChangedElsewhere(None) => failure = Some(format!("{name} can't be read to check it")),
                Saved::Failed(m) => failure = Some(m),
            }
        }
        match failure {
            Some(m) => {
                self.dirty = true;
                self.last_edit = Instant::now();
                if !self.save_failed {
                    ws.notify_not_saved(
                        NotSaved::File(self.path.clone()),
                        format!(
                            "Couldn't save {name}: {m}. Your changes are still here and Quire tries again; closing the tab or quitting asks you first."
                        ),
                    );
                }
                self.save_failed = true;
            }
            None if self.save_failed => {
                self.save_failed = false;
                ws.saved_after_all(&NotSaved::File(self.path.clone()));
            }
            None => {}
        }
    }

    pub(super) fn has_unsaved(&self) -> bool {
        self.dirty || self.sketches.values().any(|e| e.dirty)
    }

    pub(super) fn save_last_resort(&mut self) {
        let Some(vault) = self.vault.clone() else { return };
        if (self.error.is_some() && !self.has_unsaved()) || self.version_without_copy.is_some() {
            return;
        }
        #[expect(clippy::iter_over_hash_type, reason = "each dirty sketch is written to its own file; the order changes nothing written")]
        for (p, e) in &mut self.sketches {
            let t = quire_canvas::ink::to_svg(&e.sketch);
            if e.dirty && t != e.disk_text && write_checked(&vault, p, &e.disk_text, &t) {
                e.disk_text = t;
                e.dirty = false;
            }
        }
        if self.dirty && !quire_canvas::parse(&self.disk_text).is_ok_and(|c| c == self.canvas) {
            let text = quire_canvas::to_canonical(&self.canvas);
            if write_checked(&vault, &self.path, &self.disk_text, &text) {
                self.disk_text = text;
                self.dirty = false;
            }
        }
    }

    pub(super) fn save_copy_to(&self, to: &NotePath) -> Result<(), String> {
        let vault = self.vault.clone().ok_or("No vault is open")?;
        if vault.exists(to) {
            return Err(format!("{} already exists; pick another name", to.file_name()));
        }
        let mut canvas = self.canvas.clone();
        for (p, e) in self.sketches.iter().filter(|(_, e)| e.dirty) {
            let sp = NotePath::join(to.folder(), &format!("{} {}", to.stem(), p.file_name()));
            if !vault.write_if(&sp, None, &quire_canvas::ink::to_svg(&e.sketch)).map_err(|e| e.to_string())? {
                return Err(format!("{} already exists; pick another name", sp.file_name()));
            }
            for n in canvas.nodes.iter_mut().filter(|n| n.file.as_deref().map(NotePath::new).as_ref() == Some(p)) {
                n.file = Some(sp.as_str().to_string());
            }
        }
        match vault.write_if(to, None, &quire_canvas::to_canonical(&canvas)) {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!("{} already exists; pick another name", to.file_name())),
            Err(e) => Err(e.to_string()),
        }
    }

    pub(super) fn drop_edits(&mut self) {
        self.dirty = false;
        self.version_without_copy = None;
        #[expect(clippy::iter_over_hash_type, reason = "clears a flag on each")]
        for e in self.sketches.values_mut() {
            e.dirty = false;
        }
    }
}

pub(crate) fn write_checked(vault: &Vault, path: &NotePath, base: &str, text: &str) -> bool {
    let wrote = if vault.exists(path) { vault.write_if(path, Some(base), text) } else { vault.write(path, text).map(|()| true) };
    wrote.unwrap_or(false)
}
