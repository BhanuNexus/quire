// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::RefCell;
use std::rc::Rc;

use quire_index::{Backlink, CrossLinks, Joined};
use quire_vault::NotePath;

use crate::workspace::Workspace;

type NotesVersion = (u64, u64);
pub(super) type CrossCache = RefCell<Option<(NotesVersion, Rc<CrossLinks>)>>;

impl Workspace {
    pub fn notes_version(&self) -> NotesVersion {
        (self.index.version(), self.features.secure.locked_version)
    }

    pub fn has_locked_overlay(&self) -> bool {
        self.features.secure.locked_index.as_ref().is_some_and(|ix| !ix.is_empty())
    }

    pub fn with_notes<R>(&self, f: impl FnOnce(&Joined<'_>) -> R) -> R {
        let main = self.index.read();
        self.joined_over(&main, f)
    }

    pub fn try_with_notes<R>(&self, f: impl FnOnce(&Joined<'_>) -> R) -> Option<R> {
        let main = self.index.try_read()?;
        Some(self.joined_over(&main, f))
    }

    fn joined_over<R>(&self, main: &quire_index::Index, f: impl FnOnce(&Joined<'_>) -> R) -> R {
        let st = &self.features.secure;
        let Some(extra) = st.locked_index.as_ref().filter(|ix| !ix.is_empty()) else {
            return f(&Joined::main_only(main));
        };
        let key = self.notes_version();
        let cached = st.cross.borrow().as_ref().filter(|(k, _)| *k == key).map(|(_, c)| Rc::clone(c));
        let cross = cached.unwrap_or_else(|| {
            let c = Rc::new(CrossLinks::build(main, extra));
            *st.cross.borrow_mut() = Some((key, Rc::clone(&c)));
            c
        });
        f(&Joined::new(main, extra, &cross))
    }

    pub fn overlay_backlinks(&self, p: &NotePath) -> Vec<Backlink> {
        if !self.has_locked_overlay() {
            return Vec::new();
        }
        self.with_notes(|n| {
            let main = n.main().backlinks(p).len();
            let mut v = n.backlinks(p);
            v.drain(..main);
            v
        })
    }

    pub fn in_unlocked_folder(&self, p: &NotePath) -> bool {
        self.vault().and_then(|v| v.locked_folder(p).map(|f| v.keys().is_unlocked(&f.path))).unwrap_or(false)
    }

    pub(super) fn forget_overlay_links(&self) {
        self.features.secure.cross.borrow_mut().take();
    }
}
