// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::{Duration, Instant};

use quire_text::Selection;

use crate::document::DocId;
use crate::session::{MAX_POSITIONS, Position, Session, stash_positions, trim_positions};
use crate::workspace::Workspace;
use quire_text::vim::Marks;

pub(super) const POSITIONS_STASHED_EVERY: Duration = Duration::from_secs(2);

pub(super) fn track_vim_doc(ws: &mut Workspace) {
    let active = ws.active_doc().map(|d| d.id);
    let active_path = ws.active_doc().and_then(|d| d.path.clone());
    let st = &mut ws.features.nav;
    if !ws.settings.editing.vim {
        if st.vim.mode() != quire_text::vim::Mode::Normal || st.vim.cmdline().is_some() {
            st.vim.reset();
        }
        return;
    }
    if st.vim_doc != active {
        let old = st.vim.swap_marks(Marks::default());
        if let Some(id) = st.vim_doc {
            st.vim_marks.insert(id, old);
        }
        st.vim.reset();
        st.vim_doc = active;
        if let Some(id) = active {
            let saved =
                st.vim_marks.remove(&id).or_else(|| st.positions.get(active_path.as_ref()?.as_str()).map(|p| Marks::from_list(&p.marks)));
            st.vim.swap_marks(saved.unwrap_or_default());
        }
    }
    if let Some(path) = &active_path {
        let list = st.vim.marks.list();
        let stored = st.positions.get(path.as_str()).map(|p| p.marks.as_slice());
        if stored.unwrap_or_default() != list.as_slice() && (stored.is_some() || !list.is_empty()) {
            let at = crate::history_ops::now_ms();
            st.positions.entry(path.as_str().to_string()).or_insert_with(|| Position { at, ..Position::default() }).marks = list;
            st.positions_dirty = true;
        }
    }
    if st.vim.indent != ws.settings.indent_unit {
        st.vim.indent.clone_from(&ws.settings.indent_unit);
    }
}

pub(super) fn track_tabs(ws: &mut Workspace) -> bool {
    let ids: Vec<DocId> = ws.docs.iter().map(|d| d.id).collect();
    let reuse = ws.settings.editing.tab_mode != "new";
    let st = &mut ws.features.nav;
    if let Some(p) = st.preview {
        match ws.docs.iter().find(|d| d.id == p) {
            Some(d) if d.revision() == st.preview_rev && !d.is_dirty() => {}
            _ => st.preview = None,
        }
    }
    let new: Vec<DocId> = ids.iter().copied().filter(|id| !st.known.contains(id)).collect();
    st.known = ids;
    let pinned = std::mem::take(&mut st.open_pinned);
    if new.is_empty() {
        return false;
    }
    if !reuse {
        st.preview = None;
        return false;
    }
    let mut changed = false;
    for id in new {
        let Some(doc) = ws.docs.iter().find(|d| d.id == id) else { continue };
        if pinned || doc.path.is_none() || doc.auto_name || doc.is_dirty() {
            continue;
        }
        let rev = doc.revision();
        if let Some(old) = ws.features.nav.preview.filter(|o| *o != id) {
            replace_tab(ws, old, id);
            changed = true;
        }
        ws.features.nav.preview = Some(id);
        ws.features.nav.preview_rev = rev;
    }
    changed
}

fn replace_tab(ws: &mut Workspace, old: DocId, new: DocId) {
    let Some(old_pos) = ws.docs.iter().position(|d| d.id == old) else { return };
    let was_active = ws.active_doc().map(|d| d.id);
    ws.close(old);
    let Some(i) = ws.docs.iter().position(|d| d.id == new) else { return };
    let doc = ws.docs.remove(i);
    let at = old_pos.min(ws.docs.len());
    ws.docs.insert(at, doc);
    ws.features.nav.known.retain(|k| *k != old);
    let active = if was_active == Some(old) { Some(new) } else { was_active };
    ws.active = active.and_then(|a| ws.docs.iter().position(|d| d.id == a)).or(Some(at));
}

pub fn pin(ws: &mut Workspace, id: DocId) {
    if ws.features.nav.preview == Some(id) {
        ws.features.nav.preview = None;
    }
}

pub(super) fn load_positions(ws: &mut Workspace) {
    if let (Some(p), Some(root)) = (Session::path(), ws.vault_root()) {
        ws.features.nav.positions = crate::session::load_positions(&p, root);
    }
}

pub fn remember_position(ws: &mut Workspace, id: DocId, caret: usize, scroll: f32) {
    let Some(path) = ws.docs.iter().find(|d| d.id == id).and_then(|d| d.path.as_ref()) else { return };
    let st = &mut ws.features.nav;
    let key = path.as_str();
    match st.positions.get_mut(key) {
        Some(p) if p.caret == caret && (p.scroll - scroll).abs() < 1.0 => {}
        Some(p) => {
            *p = Position { caret, scroll, at: crate::history_ops::now_ms(), marks: std::mem::take(&mut p.marks) };
            st.positions_dirty = true;
        }
        None => {
            st.positions.insert(key.to_string(), Position { caret, scroll, at: crate::history_ops::now_ms(), marks: Vec::new() });
            st.positions_dirty = true;
        }
    }
}

pub fn restore_position(ws: &mut Workspace, id: DocId) -> Option<f32> {
    let doc = ws.docs.iter_mut().find(|d| d.id == id)?;
    let pos = ws.features.nav.positions.get(doc.path.as_ref()?.as_str())?.clone();
    let len = doc.buffer().len_chars();
    if doc.revision() == 0 && doc.selection() == Selection::cursor(0) && pos.caret > 0 && pos.caret <= len {
        doc.set_selection(Selection::cursor(pos.caret));
    }
    (doc.selection().head == pos.caret).then_some(pos.scroll)
}

pub(super) fn track_positions(ws: &mut Workspace, now: Instant) {
    let st = &mut ws.features.nav;
    if !st.positions_dirty || st.last_stash.is_some_and(|t| now.duration_since(t) < POSITIONS_STASHED_EVERY) {
        return;
    }
    trim_positions(&mut st.positions, MAX_POSITIONS);
    st.positions_dirty = false;
    st.last_stash = Some(now);
    if !cfg!(test) {
        stash_positions(ws.vault_root(), &ws.features.nav.positions);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::ws_with;
    use super::*;

    fn titles(ws: &Workspace) -> Vec<String> {
        ws.docs().iter().map(crate::Document::title).collect()
    }

    #[test]
    fn reuse_mode_replaces_the_preview_tab() {
        let mut ws = ws_with(&[("A.md", "a"), ("B.md", "b"), ("C.md", "c"), ("D.md", "d")]);
        ws.tick(Instant::now());
        ws.open_note(&"A.md".into());
        ws.tick(Instant::now());
        assert_eq!(ws.features.nav.preview, ws.active_doc().map(|d| d.id));
        ws.open_note(&"B.md".into());
        ws.tick(Instant::now());
        assert_eq!(titles(&ws), ["B"], "B took A's tab");
        assert_eq!(ws.active_doc().map(crate::Document::title).as_deref(), Some("B"));
        let id = ws.active_doc().unwrap().id;
        ws.insert_text("more ");
        ws.tick(Instant::now());
        assert_eq!(ws.features.nav.preview, None, "editing keeps a tab");
        ws.open_note(&"C.md".into());
        ws.tick(Instant::now());
        assert_eq!(titles(&ws), ["B", "C"]);
        ws.features.nav.open_pinned = true;
        ws.open_note(&"D.md".into());
        ws.tick(Instant::now());
        assert_eq!(titles(&ws), ["B", "C", "D"]);
        ws.open_note(&"B.md".into());
        ws.tick(Instant::now());
        assert_eq!(ws.active_doc().map(|d| d.id), Some(id));
        assert_eq!(titles(&ws), ["B", "C", "D"], "opening an open note switches to it");
    }

    #[test]
    fn new_mode_keeps_every_tab() {
        let mut ws = ws_with(&[("A.md", "a"), ("B.md", "b")]);
        ws.settings.editing.tab_mode = "new".into();
        ws.tick(Instant::now());
        ws.open_note(&"A.md".into());
        ws.tick(Instant::now());
        ws.open_note(&"B.md".into());
        ws.tick(Instant::now());
        assert_eq!(titles(&ws), ["A", "B"]);
        assert_eq!(ws.features.nav.preview, None);
    }

    #[test]
    fn notes_reopen_where_you_left_them() {
        let mut ws = ws_with(&[("A.md", "line one\nline two\nline three")]);
        ws.tick(Instant::now());
        let id = ws.open_note(&"A.md".into()).unwrap();
        ws.active_doc_mut().unwrap().set_selection(Selection::cursor(12));
        remember_position(&mut ws, id, 12, 340.0);
        ws.close(id);
        let id = ws.open_note(&"A.md".into()).unwrap();
        assert_eq!(restore_position(&mut ws, id), Some(340.0));
        assert_eq!(ws.active_doc().unwrap().selection(), Selection::cursor(12));
        ws.close(id);
        let id = ws.open_note(&"A.md".into()).unwrap();
        ws.jump_to_byte(3);
        assert_eq!(restore_position(&mut ws, id), None, "a jump that placed the caret wins");
        assert_eq!(ws.active_doc().unwrap().selection(), Selection::cursor(3));
    }

    #[test]
    fn switching_notes_leaves_insert_mode() {
        let mut ws = ws_with(&[("A.md", "a"), ("B.md", "b")]);
        ws.settings.editing.vim = true;
        ws.open_note(&"A.md".into());
        ws.tick(Instant::now());
        let b = ws.active_doc().unwrap().buffer().clone();
        let _ = ws.features.nav.vim.handle(quire_text::vim::Key::Char('i'), &b, Selection::cursor(0), &mut quire_text::vim::PlainHost);
        assert!(ws.features.nav.vim.typing());
        ws.features.nav.open_pinned = true;
        ws.open_note(&"B.md".into());
        ws.tick(Instant::now());
        assert!(!ws.features.nav.vim.typing());
    }
}
