// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::{Duration, Instant};

use quire_text::merge;
use quire_vault::{NotePath, VaultEvent};

use crate::document::{DocId, Document};
use crate::workspace::{NotSaved, NoticeLevel, Workspace};

pub const EMBED_DOC_BIT: u64 = 1 << 62;
const SAVE_ATTEMPTS_ON_QUIT: usize = 3;
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";
const IDLE_HIDDEN_NOTE_KEPT_FOR: Duration = Duration::from_mins(1);

pub fn embed_doc(ws: &mut Workspace, path: &NotePath) -> Option<DocId> {
    if let Some(d) = ws.docs.iter().find(|d| d.path.as_ref() == Some(path)) {
        return Some(d.id);
    }
    let now = Instant::now();
    if let Some(d) = ws.features.nav.hidden.iter().find(|d| d.path.as_ref() == Some(path)) {
        let id = d.id;
        touch(ws, id, now);
        return Some(id);
    }
    let text = match ws.vault()?.read(path) {
        Ok(t) => t,
        Err(e) => {
            ws.notify(NoticeLevel::Error, e.to_string());
            return None;
        }
    };
    let st = &mut ws.features.nav;
    st.next_hidden += 1;
    let id = DocId(EMBED_DOC_BIT | st.next_hidden);
    let large = ws.settings.large_file_kb * 1024;
    ws.features.nav.hidden.push(Document::new(id, Some(path.clone()), &text, large));
    touch(ws, id, now);
    Some(id)
}

fn touch(ws: &mut Workspace, id: DocId, now: Instant) {
    let st = &mut ws.features.nav;
    if let Some(e) = st.hidden_seen.iter_mut().find(|(i, _)| *i == id) {
        e.1 = now;
    } else {
        st.hidden_seen.push((id, now));
    }
}

pub fn embed_doc_ref(ws: &Workspace, id: DocId) -> Option<&Document> {
    ws.docs.iter().find(|d| d.id == id).or_else(|| ws.features.nav.hidden.iter().find(|d| d.id == id))
}

pub fn embed_doc_mut(ws: &mut Workspace, id: DocId) -> Option<&mut Document> {
    if ws.docs.iter().any(|d| d.id == id) {
        return ws.docs.iter_mut().find(|d| d.id == id);
    }
    ws.features.nav.hidden.iter_mut().find(|d| d.id == id)
}

pub fn save_embedded(ws: &mut Workspace, id: DocId) -> bool {
    if ws.docs.iter().any(|d| d.id == id) {
        return ws.save(id);
    }
    save_hidden(ws, id)
}

fn save_hidden(ws: &mut Workspace, id: DocId) -> bool {
    let Some(vault) = ws.vault().cloned() else { return false };
    let Some(doc) = ws.features.nav.hidden.iter().find(|d| d.id == id) else { return false };
    let Some(path) = doc.path.clone() else { return false };
    let text = doc.text();
    let now = crate::history_ops::now_ms();
    if let Some(orig) = doc.disk_text()
        && *orig != *text
    {
        ws.history.keep_first(&vault, &path, &orig, now - 1);
    }
    let written = match doc.disk_text() {
        Some(b) if vault.locked_folder(&path).is_some() => crate::secure_state::save_locked(&vault, &path, &b, &text),
        Some(b) => vault.storage().write_bytes_if(
            &path,
            &|on_disk| on_disk.is_none_or(|n| String::from_utf8_lossy(n.strip_prefix(UTF8_BOM).unwrap_or(n)) == *b),
            text.as_bytes(),
        ),
        None => vault.write(&path, &text).map(|()| true),
    };
    match written {
        Ok(true) => {
            ws.history.keep_with(&vault, &path, &text, now, false, None);
            if let Some(d) = ws.features.nav.hidden.iter_mut().find(|d| d.id == id) {
                d.mark_saved(&text);
            }
            ws.index.upsert(path, text.to_string());
            ws.sync_nudge();
            true
        }
        Ok(false) => {
            if let Ok(theirs) = vault.read(&path) {
                ws.history.keep(&vault, &path, &theirs, now, true);
                absorb_hidden(ws, &path, &theirs);
            }
            false
        }
        Err(e) => {
            let failed_saves = ws.features.nav.hidden.iter_mut().find(|d| d.id == id).map(Document::count_failed_save);
            if failed_saves == Some(1) {
                ws.notify_not_saved(NotSaved::Note(id), format!("Couldn't save “{}”: {e}. Quire keeps trying.", path.stem()));
            }
            false
        }
    }
}

fn absorb_hidden(ws: &mut Workspace, p: &NotePath, content: &str) {
    let Some(i) = ws.features.nav.hidden.iter().position(|d| d.path.as_ref() == Some(p)) else { return };
    let doc = &mut ws.features.nav.hidden[i];
    if doc.matches_disk(content) {
        return;
    }
    if !doc.is_dirty() {
        doc.reload(content);
        return;
    }
    let mine = doc.text().to_string();
    let base = doc.disk_text();
    let r = merge::merge(base.as_deref(), &mine, content);
    if r.is_clean() {
        doc.replace_minimally(&r.text);
        doc.set_disk_base(content);
    } else {
        doc.set_disk_base(content);
        let name = p.stem().to_string();
        ws.notify(
            NoticeLevel::Warn,
            format!("“{name}” also changed elsewhere in the same places; your edits in the embed were kept and the other version is in its history"),
        );
    }
}

pub(super) fn save_all_hidden(ws: &mut Workspace) {
    let dirty: Vec<DocId> = ws.features.nav.hidden.iter().filter(|d| d.is_dirty() && d.path.is_some()).map(|d| d.id).collect();
    for id in dirty {
        save_hidden(ws, id);
    }
}

pub fn unsaved_after_retry(ws: &mut Workspace) -> Vec<String> {
    for _ in 0..SAVE_ATTEMPTS_ON_QUIT {
        let waiting = ws.docs.iter().chain(ws.features.nav.hidden.iter()).any(|d| d.is_dirty() && d.path.is_some());
        if !waiting {
            break;
        }
        ws.save_open_notes();
    }
    let mut left: Vec<String> =
        ws.docs.iter().chain(ws.features.nav.hidden.iter()).filter(|d| d.is_dirty() && d.path.is_some()).map(Document::title).collect();
    left.extend(ws.unsaved_scratchpad());
    left
}

pub(super) fn tick(ws: &mut Workspace, now: Instant) -> bool {
    if ws.features.nav.hidden.is_empty() {
        return false;
    }
    let saved = autosave_hidden(ws, now);
    let handed_over = hand_over_to_tabs(ws);
    forget_idle_hidden(ws, now);
    saved || handed_over
}

fn autosave_hidden(ws: &mut Workspace, now: Instant) -> bool {
    let delay = Duration::from_millis(ws.settings.autosave_ms);
    let due: Vec<DocId> = ws
        .features
        .nav
        .hidden
        .iter()
        .filter(|d| d.is_dirty() && !d.conflict && d.may_try_to_save(now) && d.last_edit().is_some_and(|t| now.duration_since(t) >= delay))
        .map(|d| d.id)
        .collect();
    let mut changed = false;
    for id in due {
        changed |= save_hidden(ws, id);
    }
    changed
}

fn hand_over_to_tabs(ws: &mut Workspace) -> bool {
    let opened: Vec<(DocId, NotePath)> = ws
        .features
        .nav
        .hidden
        .iter()
        .filter_map(|d| d.path.clone().filter(|p| ws.docs.iter().any(|t| t.path.as_ref() == Some(p))).map(|p| (d.id, p)))
        .collect();
    let any_opened = !opened.is_empty();
    for (id, path) in opened {
        if ws.features.nav.hidden.iter().any(|d| d.id == id && d.is_dirty()) {
            save_hidden(ws, id);
        }
        let handed_over = ws.features.nav.hidden.iter().find(|d| d.id == id);
        let still_unsaved = handed_over.is_some_and(Document::is_dirty);
        let text = handed_over.map(Document::text);
        if let (Some(text), Some(tab)) = (text, ws.docs.iter_mut().find(|t| t.path.as_ref() == Some(&path)))
            && !tab.is_dirty()
            && *tab.text() != *text
        {
            if still_unsaved {
                tab.replace_minimally(&text);
            } else {
                tab.reload(&text);
            }
        }
        drop_hidden(ws, id);
    }
    any_opened
}

fn forget_idle_hidden(ws: &mut Workspace, now: Instant) {
    let idle: Vec<DocId> = ws
        .features
        .nav
        .hidden_seen
        .iter()
        .filter(|(_, at)| now.duration_since(*at) > IDLE_HIDDEN_NOTE_KEPT_FOR)
        .map(|(id, _)| *id)
        .filter(|id| ws.features.nav.hidden.iter().any(|d| d.id == *id && !d.is_dirty()))
        .collect();
    for id in idle {
        drop_hidden(ws, id);
    }
}

fn drop_hidden(ws: &mut Workspace, id: DocId) {
    ws.features.nav.hidden.retain(|d| d.id != id);
    ws.features.nav.hidden_seen.retain(|(i, _)| *i != id);
}

pub(super) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    let delay = Duration::from_millis(ws.settings.autosave_ms);
    ws.features.nav.hidden.iter().filter(|d| d.is_dirty()).filter_map(Document::last_edit).map(|t| t + delay).min()
}

pub(super) fn vault_event(ws: &mut Workspace, ev: &VaultEvent) {
    match ev {
        VaultEvent::Changed(p) => {
            if !ws.features.nav.hidden.iter().any(|d| d.path.as_ref() == Some(p)) {
                return;
            }
            let Some(content) = ws.vault().and_then(|v| v.read(p).ok()) else { return };
            if let Some(vault) = ws.vault().cloned()
                && ws.features.nav.hidden.iter().any(|d| d.path.as_ref() == Some(p) && d.is_dirty() && !d.matches_disk(&content))
            {
                ws.history.keep(&vault, p, &content, crate::history_ops::now_ms(), true);
            }
            absorb_hidden(ws, p, &content);
        }
        VaultEvent::Removed(p) => {
            let gone: Vec<DocId> = ws.features.nav.hidden.iter().filter(|d| d.path.as_ref() == Some(p)).map(|d| d.id).collect();
            for id in gone {
                drop_hidden(ws, id);
            }
        }
        VaultEvent::AttachmentChanged(_) | VaultEvent::AttachmentRemoved(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use quire_text::{EditKind, Transaction};

    use super::super::tests::ws_with;
    use super::*;

    #[test]
    fn editing_a_hidden_note_saves_it_with_its_own_undo() {
        let mut ws = ws_with(&[("Host.md", "![[Target]]\n"), ("Target.md", "# T\n\nbody\n")]);
        let host = ws.open_note(&"Host.md".into()).unwrap();
        let t = embed_doc(&mut ws, &NotePath::new("Target.md")).unwrap();
        assert!(t.0 & EMBED_DOC_BIT != 0);
        assert_eq!(embed_doc(&mut ws, &NotePath::new("Target.md")), Some(t), "one document per note");
        let d = embed_doc_mut(&mut ws, t).unwrap();
        d.apply(Transaction::insert(9, "more "), EditKind::Other).unwrap();
        assert!(save_embedded(&mut ws, t));
        assert_eq!(ws.vault().unwrap().read(&"Target.md".into()).unwrap(), "# T\n\nbodymore \n");
        assert!(embed_doc_mut(&mut ws, t).unwrap().undo());
        assert_eq!(&*embed_doc_ref(&ws, t).unwrap().text(), "# T\n\nbody\n", "the embedded note is undone, not the host");
        assert!(!ws.doc(host).unwrap().is_dirty());
        ws.tick(Instant::now() + Duration::from_secs(5));
        assert_eq!(ws.vault().unwrap().read(&"Target.md".into()).unwrap(), "# T\n\nbody\n", "autosaved");
    }

    #[test]
    fn review_embed_edits_survive_shutdown() {
        let mut ws = ws_with(&[("Host.md", "![[Target]]\n"), ("Target.md", "one\n")]);
        ws.open_note(&"Host.md".into()).unwrap();
        let t = embed_doc(&mut ws, &NotePath::new("Target.md")).unwrap();
        embed_doc_mut(&mut ws, t).unwrap().apply(Transaction::insert(3, " two"), EditKind::Other).unwrap();
        ws.shutdown();
        assert_eq!(ws.vault().unwrap().read(&"Target.md".into()).unwrap(), "one two\n");
        embed_doc_mut(&mut ws, t).unwrap().apply(Transaction::insert(7, " three"), EditKind::Other).unwrap();
        ws.save_all();
        assert_eq!(ws.vault().unwrap().read(&"Target.md".into()).unwrap(), "one two three\n", "Save all too");
    }

    #[test]
    fn opening_the_note_hands_over_to_the_tab() {
        let mut ws = ws_with(&[("Target.md", "one\n")]);
        let t = embed_doc(&mut ws, &NotePath::new("Target.md")).unwrap();
        embed_doc_mut(&mut ws, t).unwrap().apply(Transaction::insert(3, " two"), EditKind::Other).unwrap();
        let tab = ws.open_note(&"Target.md".into()).unwrap();
        ws.tick(Instant::now());
        assert_eq!(&*ws.doc(tab).unwrap().text(), "one two\n");
        assert!(ws.features.nav.hidden.is_empty());
        assert_eq!(embed_doc(&mut ws, &NotePath::new("Target.md")), Some(tab), "an open note is edited in its tab");
    }

    #[test]
    fn saving_through_an_embed_never_overwrites_a_change_made_elsewhere() {
        let mut ws = ws_with(&[("Host.md", "![[Target]]\n"), ("Target.md", "one\n\ntwo\n")]);
        ws.open_note(&"Host.md".into()).unwrap();
        let t = embed_doc(&mut ws, &NotePath::new("Target.md")).unwrap();
        embed_doc_mut(&mut ws, t).unwrap().apply(Transaction::insert(3, " here"), EditKind::Other).unwrap();
        ws.vault().unwrap().write(&"Target.md".into(), "one\n\ntwo there\n").unwrap();
        assert!(!save_embedded(&mut ws, t), "the checked write refuses");
        assert_eq!(ws.vault().unwrap().read(&"Target.md".into()).unwrap(), "one\n\ntwo there\n", "theirs untouched");
        assert_eq!(&*embed_doc_ref(&ws, t).unwrap().text(), "one here\n\ntwo there\n", "both changes are in the embed");
        assert!(save_embedded(&mut ws, t));
        assert_eq!(ws.vault().unwrap().read(&"Target.md".into()).unwrap(), "one here\n\ntwo there\n");
    }

    #[test]
    fn a_conflicting_change_is_kept_in_history_before_the_embed_saves_over_it() {
        let mut ws = ws_with(&[("Host.md", "![[Target]]\n"), ("Target.md", "one\n")]);
        ws.open_note(&"Host.md".into()).unwrap();
        let t = embed_doc(&mut ws, &NotePath::new("Target.md")).unwrap();
        embed_doc_mut(&mut ws, t).unwrap().apply(Transaction::insert(3, " mine"), EditKind::Other).unwrap();
        ws.vault().unwrap().write(&"Target.md".into(), "one theirs\n").unwrap();
        assert!(!save_embedded(&mut ws, t));
        assert_eq!(ws.vault().unwrap().read(&"Target.md".into()).unwrap(), "one theirs\n", "not overwritten by the failed save");
        assert!(ws.notices(Duration::from_mins(1)).any(|n| n.text.contains("history")), "the person is told");
        ws.flush_history();
        let vault = ws.vault().unwrap();
        assert!(
            vault.history(&"Target.md".into()).iter().any(|v| vault.read_snapshot(v).is_ok_and(|c| c == "one theirs\n")),
            "their version is in history"
        );
    }

    #[test]
    fn an_embed_that_cant_be_saved_is_told_until_it_is_saved_and_keeps_its_edits_in_a_tab() {
        for opened_in_a_tab in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("Target.md"), "one\n").unwrap();
            let mut ws = Workspace::new(crate::Settings::default());
            ws.open_vault(dir.path()).unwrap();
            let t = embed_doc(&mut ws, &"Target.md".into()).unwrap();
            if opened_in_a_tab {
                ws.open_note(&"Target.md".into()).unwrap();
            }
            ws.features.nav.hidden[0].apply(Transaction::insert(3, " mine"), EditKind::Other).unwrap();
            let note = dir.path().join("Target.md");
            std::fs::remove_file(&note).unwrap();
            std::fs::create_dir_all(&note).unwrap();
            assert!(!save_hidden(&mut ws, t));
            let told = |ws: &Workspace| ws.notices_on_screen(Instant::now()).filter(|n| n.text.starts_with("Couldn't save")).count();
            assert_eq!(told(&ws), 1);
            if opened_in_a_tab {
                hand_over_to_tabs(&mut ws);
                let tab = ws.active_doc().unwrap();
                assert!(tab.is_dirty() && &*tab.text() == "one mine\n", "not taken for saved");
            }
            std::fs::remove_dir(&note).unwrap();
            std::fs::write(&note, "one\n").unwrap();
            ws.save_all();
            ws.tick(Instant::now());
            assert_eq!(told(&ws), 0);
            assert_eq!(std::fs::read_to_string(&note).unwrap(), "one mine\n");
        }
    }

    #[test]
    fn quitting_asks_first_when_the_scratchpad_cant_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        crate::settings::use_test_dir(dir.path());
        let mut ws = ws_with(&[("A.md", "a\n")]);
        ws.open_scratchpad("call Bo");
        assert_eq!(unsaved_after_retry(&mut ws), Vec::<String>::new());
        let file = dir.path().join("session.json");
        assert!(std::fs::read_to_string(&file).unwrap().contains("call Bo"));
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(&file).unwrap();
        assert_eq!(unsaved_after_retry(&mut ws), ["Scratchpad"]);
        assert!(ws.notices(Duration::from_mins(1)).any(|n| n.text.contains("Couldn't save the scratchpad")));
    }

    #[test]
    fn quitting_writes_the_merged_text_a_refused_save_left_behind() {
        let mut ws = ws_with(&[("Host.md", "![[Target]]\n"), ("Target.md", "one\n\ntwo\n")]);
        ws.open_note(&"Host.md".into()).unwrap();
        let t = embed_doc(&mut ws, &NotePath::new("Target.md")).unwrap();
        embed_doc_mut(&mut ws, t).unwrap().apply(Transaction::insert(3, " here"), EditKind::Other).unwrap();
        ws.vault().unwrap().write(&"Target.md".into(), "one\n\ntwo there\n").unwrap();
        assert_eq!(unsaved_after_retry(&mut ws), Vec::<String>::new());
        assert_eq!(ws.vault().unwrap().read(&"Target.md".into()).unwrap(), "one here\n\ntwo there\n");
    }
}
