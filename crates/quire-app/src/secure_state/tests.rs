// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use quire_base::dates;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quire_vault::NotePath;

use crate::vault_sync::{SyncStatus, SyncTarget};
use crate::workspace::{UiRequest, Workspace};

const PASS: &str = "correct horse";
const MARK: &str = "MARKER-9d1f";

fn np(s: &str) -> NotePath {
    NotePath::new(s)
}

fn vault_dir(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Vault");
    for (p, t) in files {
        let abs = root.join(p);
        std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
        std::fs::write(abs, t).unwrap();
    }
    (dir, root)
}

fn open(root: &Path) -> Workspace {
    let mut ws = Workspace::new(crate::Settings::default());
    ws.open_vault(root).unwrap();
    ws.index().flush();
    let start = Instant::now();
    while ws.locked_pass_pending() {
        assert!(start.elapsed() < Duration::from_secs(20), "the locked-folder pass never ended");
        ws.tick(Instant::now());
        std::thread::sleep(Duration::from_millis(5));
    }
    ws
}

fn until(ws: &mut [&mut Workspace], what: &str, mut done: impl FnMut(&mut [&mut Workspace]) -> bool) {
    let start = Instant::now();
    while !done(ws) {
        assert!(start.elapsed() < Duration::from_secs(40), "timed out waiting for {what}");
        for w in ws.iter_mut() {
            w.tick(Instant::now());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn lock_and_wait(ws: &mut Workspace, folder: &str) -> String {
    finish_writing_versions_before_the_conversion_moves_them(ws);
    ws.start_locking(folder, PASS, false).unwrap();
    until(&mut [&mut *ws], "the conversion", |w| w[0].lock_job().is_none());
    let (f, rk) = ws.take_recovery_key().expect("the recovery key is offered once");
    assert_eq!(f, folder);
    assert!(ws.take_recovery_key().is_none());
    rk
}

fn finish_writing_versions_before_the_conversion_moves_them(ws: &Workspace) {
    ws.history.flush();
}

fn files_holding(root: &Path, marker: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
                continue;
            }
            let Ok(b) = std::fs::read(&p) else { continue };
            let mut text = b.clone();
            if b.starts_with(&[0x1f, 0x8b]) {
                let mut out = Vec::new();
                if flate2::read::GzDecoder::new(b.as_slice()).read_to_end(&mut out).is_ok() {
                    text = out;
                }
            }
            if text.windows(marker.len()).any(|w| w == marker.as_bytes()) {
                out.push(p.display().to_string());
            }
        }
    }
    out
}

#[test]
fn locking_a_folder_in_the_app_and_using_it() {
    let (_d, root) = vault_dir(&[
        ("Journal/Day.md", "# Day\nMARKER-9d1f first\n"),
        ("Journal/Old.md", "# Old\nMARKER-9d1f old\n"),
        ("Plain.md", "# Plain\nLinks to [[Day]].\n"),
    ]);
    let mut ws = open(&root);
    ws.open_note(&np("Journal/Day.md")).unwrap();
    ws.history.flush();
    assert_eq!(ws.index().read().paths().len(), 3);
    let rk = lock_and_wait(&mut ws, "Journal");
    assert_eq!(rk.len(), 69);
    ws.index().flush();
    assert_eq!(ws.index().read().paths(), [np("Plain.md")]);
    until(&mut [&mut ws], "the locked index", |w| !w[0].locked_search("first", 5).is_empty());
    assert_eq!(ws.index().read().search("MARKER", 5), []);
    assert_eq!(ws.locked_quick_open("old", 5)[0].path, np("Journal/Old.md"));
    let id = ws.open_note(&np("Journal/Day.md")).unwrap();
    ws.active_doc_mut().unwrap().replace_minimally("# Day\nMARKER-9d1f second edit\n");
    assert!(ws.save(id));
    ws.history.flush();
    assert!(root.join("Journal/Day.md.qenc").exists() && !root.join("Journal/Day.md").exists());
    until(&mut [&mut ws], "the search to follow the edit", |w| !w[0].locked_search("second", 5).is_empty());
    assert!(
        ws.vault()
            .unwrap()
            .history(&np("Journal/Day.md"))
            .iter()
            .all(|s| quire_vault::lock::is_encrypted_name(s.own_file().unwrap().as_str()))
    );
    ws.open_note(&np("Plain.md")).unwrap();
    let opened = ws.open_link("Day", None);
    assert_eq!(opened, Some(id));
    let closed = ws.lock_folder_now("Journal");
    assert_eq!(closed, Some(1));
    assert!(ws.docs().iter().all(|d| d.path.as_ref() != Some(&np("Journal/Day.md"))));
    assert_eq!(ws.locked_search("second", 5), []);
    let _ = ws.take_ui_requests();
    assert!(ws.open_note(&np("Journal/Day.md")).is_none());
    assert!(ws.take_ui_requests().contains(&UiRequest::OpenFile(np("Journal/Day.md.qenc"))));
    ws.open_note(&np("Plain.md")).unwrap();
    assert!(ws.open_link("Day", None).is_none(), "a link to a locked note doesn't create one");
    assert!(!root.join("Day.md").exists());
    assert_eq!(ws.unlock_folder("Journal", "wrong horse", false).unwrap_err(), "Wrong passphrase.");
    ws.unlock_with_recovery_key("Journal", &rk, Some("new passphrase")).unwrap();
    ws.lock_folder_now("Journal");
    ws.unlock_folder("Journal", "new passphrase", false).unwrap();
    assert!(ws.vault().unwrap().read(&np("Journal/Day.md")).unwrap().contains("second edit"));
    ws.save_all();
    ws.history.flush();
    let found = files_holding(&root, MARK);
    assert!(found.is_empty(), "plain text on disk: {found:#?}");
}

#[test]
fn idle_locking_and_the_status_bar() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nx\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    ws.settings.security.lock_after_idle_minutes = 1;
    ws.note_user_activity();
    assert!(ws.status_items().iter().any(|s| s.text.contains("Journal/")));
    let deadline = super::idle_deadline(&ws).unwrap();
    assert!(deadline > Instant::now() + Duration::from_secs(50));
    assert!(ws.next_deadline().is_some_and(|d| d <= deadline));
    ws.tick(Instant::now());
    assert!(ws.is_unlocked("Journal"));
    ws.tick(Instant::now() + Duration::from_secs(61));
    assert!(!ws.is_unlocked("Journal"));
    ws.settings.security.lock_after_idle_minutes = 0;
    ws.unlock_folder("Journal", PASS, false).unwrap();
    ws.tick(Instant::now() + Duration::from_hours(1));
    assert!(ws.is_unlocked("Journal"), "0 never locks");
}

#[test]
fn ai_off_stops_providers_and_agents() {
    let (_d, root) = vault_dir(&[("Plan.md", "# Plan\n")]);
    let mut ws = open(&root);
    ws.set_ai_off(true).unwrap();
    assert!(super::ai_off(&ws));
    assert!(ws.chat.is_none());
    ws.apply_ai_settings();
    assert!(ws.chat.is_none(), "settings don't turn it back on");
    let store = ws.agent_store().unwrap().clone();
    let a = quire_agent::Actor::agent("panel:anthropic", "Panel", quire_agent::Via::Panel, "d");
    assert_eq!(store.effective_mode(&a, &np("Plan.md"), quire_agent::OpKind::Read), quire_agent::Mode::Deny);
    ws.set_ai_off(false).unwrap();
    assert!(!super::ai_off(&ws));
}

#[test]
fn unlocking_for_good_from_the_app() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nback to plain\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    ws.lock_folder_now("Journal");
    assert!(ws.start_unlocking_for_good("Journal", Some("wrong horse")).is_err());
    ws.start_unlocking_for_good("Journal", Some(PASS)).unwrap();
    until(&mut [&mut ws], "decrypting", |w| w[0].lock_job().is_none());
    ws.index().flush();
    assert_eq!(std::fs::read_to_string(root.join("Journal/Day.md")).unwrap(), "# Day\nback to plain\n");
    assert_eq!(ws.locked_folders(), []);
    assert!(ws.index().read().paths().contains(&np("Journal/Day.md")));
}

#[test]
fn two_devices_keep_both_edits_of_a_locked_note_and_sync_nothing_plain() {
    let dir = tempfile::tempdir().unwrap();
    let (va, vb, shared) = (dir.path().join("A"), dir.path().join("B"), dir.path().join("Dropbox"));
    for d in [&va, &vb, &shared] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::create_dir_all(va.join("Journal")).unwrap();
    std::fs::write(va.join("Journal/Day.md"), "# Day\nMARKER-9d1f from A\n").unwrap();
    std::fs::write(va.join("Plain.md"), "# Plain\n").unwrap();
    let target = SyncTarget::Folder(shared.clone());
    let mut a = open(&va);
    lock_and_wait(&mut a, "Journal");
    a.sync_create(&target, "sync passphrase", "laptop").unwrap();
    let mut b = open(&vb);
    let found = Workspace::sync_list(&target).unwrap();
    b.sync_join(&target, &found[0].space, "sync passphrase", "phone").unwrap();
    until(&mut [&mut a, &mut b], "the locked folder to reach B", |_| {
        vb.join("Journal/Day.md.qenc").exists() && vb.join("Journal/quire-lock.json").exists() && vb.join("Plain.md").exists()
    });
    b.index().flush();
    assert!(b.index().read().paths().iter().all(|p| p.as_str() == "Plain.md"));
    assert_eq!(b.locked_folders().len(), 1);
    assert!(matches!(b.vault().unwrap().read(&np("Journal/Day.md")), Err(quire_vault::VaultError::Locked(_))));
    b.unlock_folder("Journal", PASS, false).unwrap();
    assert!(b.vault().unwrap().read(&np("Journal/Day.md")).unwrap().contains("from A"));
    b.vault().unwrap().write(&np("Journal/Day.md"), "# Day\nMARKER-9d1f from A\nand B\n").unwrap();
    b.sync_nudge();
    until(&mut [&mut a, &mut b], "B's edit to reach A", |w| {
        w[0].vault().unwrap().read(&np("Journal/Day.md")).is_ok_and(|t| t.contains("and B"))
    });
    until(&mut [&mut a, &mut b], "both to settle", |w| w.iter().all(|x| matches!(x.sync.status, SyncStatus::Synced(_))));
    a.stop_sync().unwrap();
    a.vault().unwrap().write(&np("Journal/Day.md"), "# Day\nA's line\n").unwrap();
    b.vault().unwrap().write(&np("Journal/Day.md"), "# Day\nB's line\n").unwrap();
    b.sync_nudge();
    until(&mut [&mut b], "B to push", |w| matches!(w[0].sync.status, SyncStatus::Synced(_)));
    let found = Workspace::sync_list(&target).unwrap();
    a.sync_join(&target, &found[0].space, "sync passphrase", "laptop").unwrap();
    until(&mut [&mut a, &mut b], "the race to settle", |w| {
        let v = w[0].vault().unwrap();
        let notes = v.locked_notes("Journal");
        let texts: Vec<String> = notes.iter().filter_map(|p| v.read(p).ok()).collect();
        texts.iter().any(|t| t.contains("A's line")) && texts.iter().any(|t| t.contains("B's line"))
    });
    let copies: Vec<NotePath> = a.vault().unwrap().locked_notes("Journal");
    assert_eq!(copies.len(), 2, "{copies:?}");
    for root in [&va, &vb, &shared] {
        let found = files_holding(root, MARK);
        assert!(found.is_empty(), "plain text in {}: {found:#?}", root.display());
    }
}

fn let_a_folder_take_the_encrypted_files_name(root: &Path, note: &NotePath) {
    std::fs::create_dir_all(root.join(format!("{note}.qenc/x"))).unwrap();
}

fn notices(ws: &Workspace) -> String {
    ws.notices(Duration::from_mins(10)).map(|n| n.text.clone()).collect::<Vec<_>>().join("\n")
}

#[test]
fn a_deleted_key_file_keeps_saves_encrypted_and_is_reported() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nMARKER-9d1f\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    let id = ws.open_note(&np("Journal/Day.md")).unwrap();
    std::fs::remove_file(root.join("Journal/quire-lock.json")).unwrap();
    ws.active_doc_mut().unwrap().replace_minimally("# Day\nMARKER-9d1f typed after the key file went\n");
    assert!(ws.save(id));
    ws.history.flush();
    assert!(!root.join("Journal/Day.md").exists(), "never plain");
    assert_eq!(files_holding(&root, MARK), Vec::<String>::new());
    let mut other = open(&root);
    assert!(notices(&other).contains("key file"), "{}", notices(&other));
    assert!(other.locked_folders().iter().any(|f| f.key_missing));
    assert!(other.vault().unwrap().write(&np("Journal/New.md"), "MARKER-9d1f").is_err());
    let e = other.unlock_folder("Journal", PASS, false).unwrap_err();
    assert!(e.contains("key file"), "{e}");
    other.shutdown();
}

#[test]
fn a_vault_that_cant_be_listed_forgets_no_locked_folder() {
    let (storage, vault) = crate::test_storage::Interfering::vault(&[("Private/A.md", "a\n")]);
    quire_vault::lock::lock_folder(&vault, "Private", Some(PASS), quire_vault::lock::Kdf::TEST, 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("locked-folders.json");
    super::look_for_locked_folders(&vault, Some(&record)).unwrap();
    let remembered = std::fs::read(&record).unwrap();
    storage.fail_listings(true);
    assert!(super::look_for_locked_folders(&vault, Some(&record)).is_err_and(|why| why.contains("the drive went away")));
    assert_eq!(std::fs::read(&record).unwrap(), remembered);

    let mut ws = Workspace::new(crate::Settings::default());
    ws.attach_vault(vault);
    until(&mut [&mut ws], "the notice", |w| notices(w[0]).contains("Couldn't look for locked folders"));
}

#[test]
fn a_wrong_recovery_key_writes_no_key_file() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nx\n")]);
    let mut ws = open(&root);
    let rk = lock_and_wait(&mut ws, "Journal");
    ws.lock_folder_now("Journal");
    std::fs::remove_file(root.join("Journal/quire-lock.json")).unwrap();
    let wrong = quire_vault::lock::FolderKey::generate().unwrap().recovery_key();
    let e = ws.unlock_with_recovery_key("Journal", &wrong, Some("new passphrase")).unwrap_err();
    assert_eq!(e, "That key doesn't open this folder.");
    assert!(!root.join("Journal/quire-lock.json").exists());
    ws.unlock_with_recovery_key("Journal", &rk, Some("new passphrase")).unwrap();
    assert!(root.join("Journal/quire-lock.json").exists());
    ws.lock_folder_now("Journal");
    ws.unlock_folder("Journal", "new passphrase", false).unwrap();
}

#[test]
fn the_recovery_key_is_never_lost() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nx\n"), ("Box/A.md", "a")]);
    let mut ws = open(&root);
    let rk = lock_and_wait(&mut ws, "Journal");
    assert_eq!(ws.folder_recovery_key("Journal", "wrong horse").unwrap_err(), "Wrong passphrase.");
    assert_eq!(ws.folder_recovery_key("Journal", PASS).unwrap(), rk);
    let_a_folder_take_the_encrypted_files_name(&root, &np("Box/A.md"));
    ws.start_locking("Box", PASS, false).unwrap();
    until(&mut [&mut ws], "the conversion", |w| w[0].lock_job().is_none());
    let text = notices(&ws);
    assert!(text.contains("Locking Box/ stopped") && !text.contains("Nothing was lost"), "{text}");
    let (f, shown) = ws.take_recovery_key().expect("shown although the conversion stopped");
    assert_eq!(f, "Box");
    assert_eq!(ws.folder_recovery_key("Box", PASS).unwrap(), shown);
}

#[test]
fn unsaved_edits_in_a_locked_folder_survive_locking_and_quitting() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nx\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    let id = ws.open_note(&np("Journal/Day.md")).unwrap();
    std::fs::remove_file(root.join("Journal/Day.md.qenc")).unwrap();
    let_a_folder_take_the_encrypted_files_name(&root, &np("Journal/Day.md"));
    ws.active_doc_mut().unwrap().replace_minimally("# Day\nMARKER-9d1f unsaved words\n");
    assert!(!ws.save(id));
    ws.settings.security.lock_after_idle_minutes = 1;
    ws.note_user_activity();
    ws.tick(Instant::now() + Duration::from_secs(61));
    assert!(ws.is_unlocked("Journal"), "not locked over unsaved edits");
    assert!(notices(&ws).contains("wasn't locked after the idle time"));
    assert_eq!(ws.lock_folder_now("Journal"), Some(1));
    assert!(!ws.is_unlocked("Journal"));
    ws.unlock_folder("Journal", PASS, false).unwrap();
    let v = ws.vault().unwrap().clone();
    let copy = v.locked_notes("Journal").into_iter().find(|p| p.stem().starts_with("Day (unsaved")).expect("a copy");
    assert!(v.read(&copy).unwrap().contains("unsaved words"));
    let id = ws.open_note(&copy).unwrap();
    std::fs::rename(root.join(format!("{copy}.qenc")), root.join("moved.bin")).unwrap();
    let_a_folder_take_the_encrypted_files_name(&root, &copy);
    ws.active_doc_mut().unwrap().replace_minimally("# Day\nMARKER-9d1f typed before quitting\n");
    assert!(!ws.save(id));
    ws.shutdown();
    let kept: Vec<String> = v.locked_notes("Journal").into_iter().filter_map(|p| v.read(&p).ok()).collect();
    assert!(kept.iter().any(|t| t.contains("typed before quitting")), "{kept:?}");
    assert_eq!(files_holding(&root, MARK), Vec::<String>::new());
}

#[test]
fn notes_that_cant_be_saved_are_listed_before_quitting() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nx\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    ws.open_note(&np("Journal/Day.md")).unwrap();
    ws.active_doc_mut().unwrap().replace_minimally("# Day\nnot saved\n");
    ws.vault().unwrap().lock_folder_now("Journal");
    assert_eq!(ws.unsaveable_locked_notes(), ["Day"]);
    assert!(!ws.quit_confirmed());
    ws.confirm_quit();
    assert!(ws.quit_confirmed() && ws.take_quit_request() && !ws.take_quit_request());
}

#[test]
fn notes_in_a_locked_folder_are_not_named_from_their_text() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nx\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    ws.new_note_in("Journal").unwrap();
    ws.active_doc_mut().unwrap().replace_minimally("# I think I'm leaving\n\nMARKER-9d1f\n");
    ws.save_all();
    let names: Vec<String> =
        std::fs::read_dir(root.join("Journal")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(names.iter().any(|n| n == "Untitled.md.qenc"), "{names:?}");
    assert!(!names.iter().any(|n| n.contains("leaving")), "{names:?}");
}

#[test]
fn derived_data_goes_when_a_note_moves_in_or_a_folder_locks_elsewhere() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nx\n"), ("Plain.md", "# Plain\nMARKER-9d1f\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    let cache = root.join(".quire/cache/claims/x");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("c.json"), "MARKER-9d1f").unwrap();
    ws.open_note(&np("Plain.md")).unwrap();
    ws.move_active("Journal").unwrap();
    assert!(!cache.exists(), "content-keyed caches are cleared");
    let (_e, b_root) = vault_dir(&[("Journal/Day.md", "# Day\nMARKER-9d1f\n")]);
    let mut b = open(&b_root);
    let b_cache = b_root.join(".quire/cache/claims/y");
    std::fs::create_dir_all(&b_cache).unwrap();
    std::fs::copy(root.join("Journal/quire-lock.json"), b_root.join("Journal/quire-lock.json")).unwrap();
    super::vault_event(&mut b, &quire_vault::VaultEvent::AttachmentChanged(np("Journal/quire-lock.json")));
    assert!(!b_cache.exists());
    assert!(b.vault().unwrap().known_locked().contains("Journal"));
}

#[test]
fn ai_off_applies_before_any_embedder() {
    let (_d, root) = vault_dir(&[("Plan.md", "# Plan\n"), (".quire/shared/agent-policy.toml", "format = 1\nai = \"off\"\n")]);
    let mut ws = Workspace::new(crate::Settings { embeddings: "endpoint".into(), ..crate::Settings::default() });
    ws.open_vault_deferred(&root).unwrap();
    assert!(!ws.index().has_embedder());
    assert!(ws.chat.is_none());
}

#[test]
fn changing_a_folders_key_from_the_app() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nMARKER-9d1f\n")]);
    let mut ws = open(&root);
    let old_rk = lock_and_wait(&mut ws, "Journal");
    ws.lock_folder_now("Journal");
    assert_eq!(ws.start_changing_key("Journal", "wrong horse", "a new passphrase").unwrap_err(), "Wrong passphrase.");
    ws.start_changing_key("Journal", PASS, "a new passphrase").unwrap();
    until(&mut [&mut ws], "the key change", |w| w[0].lock_job().is_none());
    let Some((f, new_rk)) = ws.take_recovery_key() else {
        panic!("a new recovery key is offered; notices: {:?}", ws.notices.iter().map(|n| &n.text).collect::<Vec<_>>())
    };
    assert_eq!(f, "Journal");
    assert_ne!(new_rk, old_rk);
    ws.lock_folder_now("Journal");
    assert_eq!(ws.unlock_folder("Journal", PASS, false).unwrap_err(), "Wrong passphrase.");
    assert!(ws.unlock_with_recovery_key("Journal", &old_rk, None).is_err());
    ws.unlock_with_recovery_key("Journal", &new_rk, None).unwrap();
    assert!(ws.vault().unwrap().read(&np("Journal/Day.md")).unwrap().contains(MARK));
    assert_eq!(files_holding(&root, MARK), Vec::<String>::new());
}

#[test]
fn unlocked_notes_join_the_features_from_memory_only() {
    let now = dates::now_local();
    let soon = dates::fmt_naive(dates::plus_seconds_dt(now.datetime(), 3 * 3600), "%Y-%m-%d %H:%M");
    let today = dates::fmt_zoned(&now, "%Y-%m-%d");
    let day = format!(
        "---\nstatus: doing\nlocation: [38.7, -9.1]\n---\n# Day\nMARKER-9d1f see [[Plain]].\n- [ ] MARKER-9d1f call Bo 📅 {today}\n- [ ] MARKER-9d1f ship ⏰ {soon}\n"
    );
    let (dir, root) = vault_dir(&[
        ("Journal/Day.md", &day),
        ("Journal/Task.md", "---\ntype: task\nstatus: open\n---\n# MARKER-9d1f task note\n"),
        ("Plain.md", "# Plain\nLinks to [[Day]].\n- [ ] plain task\n"),
        ("Board.md", "# Board\n```quire-view\nfrom: all\nwhere: status = doing\n```\n"),
        ("Bills.base", "views:\n  - type: table\n    name: All\n    order: [file.name, status]\n"),
    ]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    ws.index().flush();
    until(&mut [&mut ws], "the in-memory index", |w| w[0].has_locked_overlay());
    let day_p = np("Journal/Day.md");
    let tasks = ws.with_notes(|n| n.tasks(false));
    assert!(tasks.iter().any(|(p, t)| *p == day_p && t.text.contains("call Bo")), "{tasks:?}");
    let agenda = ws.agenda();
    assert!(agenda.today.iter().chain(&agenda.overdue).any(|i| i.path == day_p.as_str()), "{agenda:?}");
    assert!(ws.task_notes().iter().any(|(p, _)| p.as_str() == "Journal/Task.md"));
    let view = ws.run_view("from: all\nwhere: status = doing", None);
    assert!(view.as_ref().as_ref().unwrap().rows.iter().any(|r| r.path == day_p));
    let base = quire_import::obsidian::base::parse(&std::fs::read_to_string(root.join("Bills.base")).unwrap()).unwrap();
    let table = crate::bases::table(&ws, &base, 0, dates::now_local().datetime());
    assert!(table.rows.iter().any(|r| r.path == day_p), "{:?}", table.rows.iter().map(|r| &r.path).collect::<Vec<_>>());
    let pins = crate::geo::pins(&ws, &view.as_ref().as_ref().unwrap().rows);
    assert_eq!(pins.len(), 1);
    let g = ws.link_graph(&crate::graph::Scope::All { orphans: false });
    let ix = |p: &str| g.nodes.iter().position(|n| n.path.as_str() == p).unwrap();
    let (a, b) = (ix("Plain.md"), ix("Journal/Day.md"));
    assert!(g.edges.contains(&(a.min(b), a.max(b))), "{g:?}");
    ws.open_note(&np("Plain.md")).unwrap();
    assert!(ws.insights().backlinks.iter().any(|b| b.from == day_p));
    assert!(ws.overlay_backlinks(&day_p).iter().any(|b| b.from.as_str() == "Plain.md"));
    crate::reminders::tick(&mut ws);
    assert!(ws.features.tasks.reminders.schedule.iter().any(|r| r.path == day_p.as_str()));
    let main = ws.index().read();
    assert!(main.paths().iter().all(|p| !p.as_str().starts_with("Journal/")));
    assert_eq!(main.search("MARKER", 5), []);
    assert_eq!(main.backlinks(&np("Plain.md")), []);
    drop(main);
    assert!(ws.vault().unwrap().without_keys().read(&day_p).is_err());
    let store = ws.agent_store().unwrap().clone();
    for client in ["mcp:claude-code", "panel:anthropic", "acp:zed"] {
        let a = quire_agent::Actor::agent(client, client, quire_agent::Via::Panel, "d");
        assert_eq!(store.effective_mode(&a, &day_p, quire_agent::OpKind::Read), quire_agent::Mode::Deny, "{client}");
    }
    let timer = dir.path().join("config").join("task-timer.json");
    ws.features.tasks.timer = crate::task_timer::TimerState::with_file(timer.clone());
    let offset = day.find("- [ ] MARKER-9d1f call").unwrap();
    let task = ws.task_ref(&day_p, Some(offset), "call Bo");
    assert!(ws.start_timer(task, false));
    assert!(timer.exists());
    assert!(files_holding(&dir.path().join("config"), MARK).is_empty(), "{}", std::fs::read_to_string(&timer).unwrap());
    let lint_notes = [quire_agent::lint::LintNote::from_source(np("Plain.md"), "# Plain\nLinks to [[Day]].\n")];
    let found = crate::agent_state::lint::check_vault(&ws.vault().unwrap().without_keys(), &store, &lint_notes, &|_| None).unwrap();
    assert!(found.iter().all(|f| f.check != quire_agent::inbox::LintCheck::BrokenLink), "{found:?}");
    ws.save_all();
    ws.history.flush();
    let found = files_holding(&root, MARK);
    assert!(found.is_empty(), "plain text on disk: {found:#?}");
    ws.lock_folder_now("Journal");
    assert!(!ws.has_locked_overlay());
    assert!(ws.with_notes(|n| n.tasks(false)).iter().all(|(p, _)| *p != day_p));
    assert!(ws.agenda().today.iter().chain(&ws.agenda().overdue).all(|i| i.path != day_p.as_str()));
    assert_eq!(ws.run_view("from: all\nwhere: status = doing", None).as_ref().as_ref().unwrap().rows, []);
    assert!(ws.link_graph(&crate::graph::Scope::All { orphans: true }).nodes.iter().all(|n| n.path != day_p));
    assert_eq!(ws.overlay_backlinks(&np("Plain.md")), []);
    crate::reminders::tick(&mut ws);
    assert!(ws.features.tasks.reminders.schedule.iter().all(|r| r.path != day_p.as_str()));
}

#[test]
fn reminders_of_locked_notes_fire_only_while_unlocked() {
    let soon = dates::fmt_naive(dates::plus_seconds_dt(dates::now_local().datetime(), 3 * 3600), "%Y-%m-%d %H:%M");
    let (_d, root) = vault_dir(&[("Journal/Day.md", &format!("# Day\n- [ ] MARKER-9d1f ship ⏰ {soon}\n")), ("Plain.md", "# Plain\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    until(&mut [&mut ws], "the in-memory index", |w| w[0].has_locked_overlay());
    crate::reminders::tick(&mut ws);
    let st = &mut ws.features.tasks.reminders;
    st.schedule[0].at = dates::plus_seconds_dt(dates::now_local().datetime(), -60);
    st.checked_for_test(dates::plus_seconds_dt(dates::now_local().datetime(), -120));
    let r = st.schedule[0].clone();
    assert!(crate::reminders::tick(&mut ws));
    assert_eq!(ws.features.tasks.reminders.fired.len(), 1);
    assert!(notices(&ws).contains("ship"));
    ws.snooze_reminder(&r);
    ws.lock_folder_now("Journal");
    crate::reminders::tick(&mut ws);
    assert!(ws.features.tasks.reminders.fired.is_empty(), "{:?}", ws.features.tasks.reminders.fired);
    assert_eq!(ws.features.tasks.reminders.active(), Vec::<&quire_plan::reminders::Reminder>::new());
    assert_eq!(files_holding(&root, MARK), Vec::<String>::new());
}

#[test]
fn typed_links_and_hierarchy_cross_the_overlay() {
    let (_d, root) = vault_dir(&[
        ("Plain.md", "---\nup: \"[[Day]]\"\n---\n# Plain\n"),
        ("Journal/Day.md", "# Day\nsupports:: [[Plain]]\n"),
        ("Journal/Kid.md", "---\nup: \"[[Plain]]\"\n---\n# Kid\n"),
    ]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    until(&mut [&mut ws], "the in-memory index", |w| w[0].has_locked_overlay());
    ws.open_note(&np("Plain.md")).unwrap();
    let rel = ws.note_relations();
    let items = |g: &str| -> Vec<String> {
        rel.groups.iter().filter(|x| x.label == g).flat_map(|x| x.items.iter().map(|i| i.path.as_str().to_string())).collect()
    };
    assert_eq!(items("Parents"), ["Journal/Day.md"], "{:?}", rel.groups);
    assert_eq!(items("Children"), ["Journal/Kid.md"], "{:?}", rel.groups);
    assert_eq!(rel.trails, [vec![(np("Journal/Day.md"), "Day".to_string()), (np("Plain.md"), "Plain".to_string())]]);
    let g = ws.link_graph(&crate::graph::Scope::All { orphans: true });
    assert!(g.types.iter().any(|t| t == "supports"), "{:?}", g.types);
    ws.lock_folder_now("Journal");
    let rel = ws.note_relations();
    assert!(rel.groups.iter().all(|g| g.items.iter().all(|i| !i.path.as_str().starts_with("Journal/"))), "{:?}", rel.groups);
    assert!(rel.trails.is_empty(), "{:?}", rel.trails);
}

#[test]
fn pictures_in_locked_folders() {
    let png_with_marker = |extra: &str| {
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        b.extend_from_slice(extra.as_bytes());
        b
    };
    let (dir, root) = vault_dir(&[("Journal/Day.md", "# Day\n![[photo.png]]\n"), ("Plain.md", "# Plain\n")]);
    std::fs::write(root.join("Journal/photo.png"), png_with_marker("MARKER-9d1f photo")).unwrap();
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    assert!(root.join("Journal/photo.png.qenc").exists() && !root.join("Journal/photo.png").exists());
    let src = ws.attachment_source("photo.png").unwrap();
    assert_eq!(src, crate::attach::AttachmentSource::Locked(np("Journal/photo.png")));
    assert!(ws.attachment_path("photo.png").is_none(), "never a path to read as it is");
    assert_eq!(ws.read_locked_attachment(&np("Journal/photo.png")).unwrap(), png_with_marker("MARKER-9d1f photo"));
    ws.open_note(&np("Journal/Day.md")).unwrap();
    let pasted = ws.paste_image(1, 1, &[1, 2, 3, 255]).unwrap();
    assert!(pasted.as_str().starts_with("Journal/attachments/Pasted image "), "{pasted}");
    assert!(root.join(format!("{pasted}.qenc")).exists() && !root.join(pasted.as_str()).exists());
    assert!(!root.join("attachments").exists(), "nothing in the plain attachments folder");
    assert!(ws.active_doc().unwrap().text().contains(&format!("![[{}]]", pasted.file_name())));
    assert!(ws.read_locked_attachment(&pasted).unwrap().starts_with(b"\x89PNG"));
    let outside = dir.path().join("drop.png");
    std::fs::write(&outside, png_with_marker("MARKER-9d1f dropped")).unwrap();
    assert_eq!(ws.import_files(&[outside]), 1);
    assert!(root.join("Journal/attachments/drop.png.qenc").exists());
    assert_eq!(ws.attachment_source("drop.png"), Some(crate::attach::AttachmentSource::Locked(np("Journal/attachments/drop.png"))));
    assert!(super::refuse_export(&mut ws), "the locked note isn't exported");
    ws.save_all();
    ws.history.flush();
    let found = files_holding(&root, MARK);
    assert!(found.is_empty(), "plain text on disk: {found:#?}");
    let plain_pngs: Vec<String> = walk(&root)
        .into_iter()
        .filter(|p| {
            !Path::new(p).extension().is_some_and(|e| e.eq_ignore_ascii_case("qenc"))
                && std::fs::read(p).is_ok_and(|b| b.starts_with(b"\x89PNG"))
        })
        .collect();
    assert!(plain_pngs.is_empty(), "{plain_pngs:?}");
    ws.lock_folder_now("Journal");
    assert!(ws.read_locked_attachment(&np("Journal/photo.png")).is_none());
    ws.open_note(&np("Plain.md")).unwrap();
    assert!(ws.paste_image(1, 1, &[1, 2, 3, 255]).unwrap().as_str().starts_with("attachments/"), "a plain note's go where they did");
}

fn walk(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                todo.push(e.path());
            } else {
                out.push(e.path().display().to_string());
            }
        }
    }
    out
}

#[test]
fn tidy_leaves_notes_in_locked_folders_alone() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\ntext   \n"), ("Plain.md", "# Plain\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    let id = ws.open_note(&np("Journal/Day.md")).unwrap();
    ws.active_doc_mut().unwrap().replace_minimally("# Day\ntext   \nmore   \n");
    ws.lint_active_note();
    assert_eq!(&*ws.active_doc().unwrap().text(), "# Day\ntext   \nmore   \n");
    let mut lint = ws.switch_prefs().lint.clone();
    lint.on_save = true;
    assert!(ws.set_lint_options(lint));
    assert!(ws.save(id));
    assert_eq!(&*ws.vault().unwrap().read(&np("Journal/Day.md")).unwrap(), "# Day\ntext   \nmore   \n");
}

#[test]
fn drawings_in_locked_folders() {
    use quire_canvas::drawing::{Cx, Drawing, Style};
    let note = Drawing::new_empty(true).to_text();
    let file = Drawing::new_empty(false).to_text();
    let (_dir, root) = vault_dir(&[
        ("Journal/Sketch.excalidraw.md", note.as_str()),
        ("Journal/Plan.excalidraw", file.as_str()),
        ("Plain.md", "# Plain\n"),
    ]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    assert!(root.join("Journal/Sketch.excalidraw.md.qenc").exists() && !root.join("Journal/Sketch.excalidraw.md").exists());
    for p in ["Journal/Sketch.excalidraw.md", "Journal/Plan.excalidraw"] {
        let p = np(p);
        let base = crate::drawings::read_drawing(&ws, &p).expect("unlocked: read from memory");
        let mut d = Drawing::parse(&base).unwrap();
        let mut cx = Cx::now();
        let t = d.new_element("text", 0.0, 0.0, &Style::default(), &mut cx);
        let id = d.add(t, &mut cx);
        d.set_text(&id, &format!("{MARK} drawn"), (100.0, 25.0), &mut cx);
        let text = d.to_text();
        assert_eq!(crate::drawings::save_drawing(&ws, &p, &base, &text), crate::drawings::Saved::Written);
        assert_eq!(crate::drawings::read_drawing(&ws, &p).unwrap(), text);
        assert!(root.join(format!("{p}.qenc")).exists() && !root.join(p.as_str()).exists(), "{p} stays encrypted");
        let copy = crate::drawings::copy_path(&ws, &p, "changed elsewhere").unwrap();
        ws.vault().unwrap().write(&copy, &text).unwrap();
        assert!(root.join(format!("{copy}.qenc")).exists() && !root.join(copy.as_str()).exists());
        assert!(matches!(crate::drawings::save_drawing(&ws, &p, &base, &text), crate::drawings::Saved::ChangedElsewhere(_)));
    }
    ws.save_all();
    ws.history.flush();
    let found = files_holding(&root, MARK);
    assert!(found.is_empty(), "plain text on disk: {found:#?}");
    ws.lock_folder_now("Journal");
    let err = crate::drawings::read_drawing(&ws, &np("Journal/Sketch.excalidraw.md")).unwrap_err();
    assert!(err.contains("locked folder"), "{err}");
    assert!(matches!(
        crate::drawings::save_drawing(&ws, &np("Journal/Sketch.excalidraw.md"), "x", "y"),
        crate::drawings::Saved::Failed(_) | crate::drawings::Saved::ChangedElsewhere(_)
    ));
}

#[test]
fn locking_waits_for_a_drawing_with_unwritten_edits() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nMARKER-9d1f\n"), ("Plain.md", "# Plain\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    let flag = ws.features.canvas.register_drawing(&np("Journal/Plan.excalidraw"));
    let other = ws.features.canvas.register_drawing(&np("Elsewhere/Plan.excalidraw"));
    other.set(true);
    assert!(!ws.features.canvas.unsaved_in("Journal"), "another folder's drawing doesn't count");
    flag.set(true);
    let before = ws.features.canvas.save_now;
    assert_eq!(ws.lock_folder_now("Journal"), None);
    assert_eq!(ws.features.canvas.save_now, before + 1, "the editors are asked to save");
    assert!(ws.vault().unwrap().keys().is_unlocked("Journal"), "still unlocked");
    flag.set(false);
    ws.tick(Instant::now());
    assert!(!ws.vault().unwrap().keys().is_unlocked("Journal"), "locked");
    ws.unlock_folder("Journal", PASS, false).unwrap();
    let gone = ws.features.canvas.register_drawing(&np("Journal/Gone.excalidraw"));
    gone.set(true);
    assert_eq!(ws.lock_folder_now("Journal"), None);
    drop(gone);
    ws.tick(Instant::now());
    assert!(!ws.vault().unwrap().keys().is_unlocked("Journal"), "locked once the editor is gone");
}

#[test]
fn idle_locking_with_a_drawing_that_cannot_save_backs_off() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nx\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    let flag = ws.features.canvas.register_drawing(&np("Journal/Plan.excalidraw"));
    flag.set(true);
    ws.settings.security.lock_after_idle_minutes = 1;
    ws.note_user_activity();
    let due = Instant::now() + Duration::from_secs(61);
    ws.tick(due);
    let asked = ws.features.canvas.save_now;
    for _ in 0..5 {
        ws.tick(due);
    }
    assert_eq!(ws.features.canvas.save_now, asked, "the editors are asked once while the wait runs");
    ws.features.secure.lock_waiting[0].1 = Instant::now().checked_sub(Duration::from_secs(6)).unwrap();
    ws.tick(due);
    assert!(ws.is_unlocked("Journal"));
    assert_eq!(notices(&ws).matches("stays unlocked").count(), 1);
    assert!(super::idle_deadline(&ws).unwrap() > Instant::now() + Duration::from_secs(50));
    let asked = ws.features.canvas.save_now;
    for s in [5, 10, 20] {
        ws.tick(Instant::now() + Duration::from_secs(s));
    }
    assert_eq!(ws.features.canvas.save_now, asked, "no write retry each frame");
    assert_eq!(notices(&ws).matches("stays unlocked").count(), 1, "warned once");
}

#[test]
fn a_key_change_that_stops_shows_the_new_key_and_how_to_finish() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nMARKER-9d1f\n")]);
    let mut ws = open(&root);
    let old_rk = lock_and_wait(&mut ws, "Journal");
    let mut bad = std::fs::read(root.join("Journal/Day.md.qenc")).unwrap();
    *bad.last_mut().unwrap() ^= 1;
    std::fs::write(root.join("Journal/Bad.md.qenc"), &bad).unwrap();
    ws.lock_folder_now("Journal");
    ws.start_changing_key("Journal", PASS, "a new passphrase").unwrap();
    until(&mut [&mut ws], "the key change", |w| w[0].lock_job().is_none());
    let text = notices(&ws);
    assert!(text.contains("Changing the key of Journal/ stopped") && text.contains("only with the new passphrase"), "{text}");
    assert!(!text.contains("No plain file was removed"), "{text}");
    let (f, new_rk) = ws.take_recovery_key().expect("the new recovery key is shown although the change stopped");
    assert_eq!(f, "Journal");
    assert_ne!(new_rk, old_rk);
    ws.lock_folder_now("Journal");
    let e = ws.unlock_folder("Journal", PASS, false).unwrap_err();
    assert!(e.starts_with("Wrong passphrase.") && e.contains("didn't finish"), "{e}");
    assert!(ws.unlock_with_recovery_key("Journal", &old_rk, None).unwrap_err().contains("didn't finish"));
    ws.unlock_with_recovery_key("Journal", &new_rk, None).unwrap();
    assert!(ws.vault().unwrap().read(&np("Journal/Day.md")).unwrap().contains(MARK));
    ws.lock_folder_now("Journal");
    ws.unlock_folder("Journal", "a new passphrase", false).unwrap();
    std::fs::remove_file(root.join("Journal/Bad.md.qenc")).unwrap();
    ws.lock_folder_now("Journal");
    ws.start_changing_key("Journal", "a new passphrase", "a third passphrase").unwrap();
    until(&mut [&mut ws], "the key change", |w| w[0].lock_job().is_none());
    let (_, again) = ws.take_recovery_key().expect("shown again");
    assert_eq!(again, new_rk, "the same new key");
    ws.lock_folder_now("Journal");
    assert!(ws.unlock_folder("Journal", "a new passphrase", false).is_err());
    ws.unlock_folder("Journal", "a third passphrase", false).unwrap();
    assert!(ws.vault().unwrap().read(&np("Journal/Day.md")).unwrap().contains(MARK));
    assert!(!ws.vault().unwrap().key_file("Journal").unwrap().1.rotating);
    assert_eq!(files_holding(&root, MARK), Vec::<String>::new());
}

#[test]
fn own_conversions_are_not_read_back_while_they_run() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nx\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    ws.tick(Instant::now());
    let (tx, rx) = crossbeam_channel::bounded(1);
    let job = super::Job { label: "Locking Journal/…".into(), folder: "Journal".into(), what: super::Conversion::Lock, rx };
    ws.features.secure.job = Some(job);
    let before = ws.features.secure.locked_version;
    for p in ["Journal/quire-lock.json", "Journal/Day.md.qenc"] {
        super::vault_event(&mut ws, &quire_vault::VaultEvent::AttachmentChanged(np(p)));
    }
    assert_eq!(ws.features.secure.locked_version, before);
    assert!(ws.features.secure.index_being_built.is_none());
    drop(tx);
    ws.tick(Instant::now());
    assert!(ws.lock_job().is_none());
    let text = notices(&ws);
    assert!(text.contains("Locking Journal/ stopped: it stopped unexpectedly"), "{text}");
    assert!(ws.features.secure.locked_version > before, "read once at the end");
}

#[test]
fn an_unfinished_unlock_for_good_is_reported_and_can_be_finished() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nback to plain\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    ws.shutdown();
    std::fs::rename(root.join("Journal/quire-lock.json"), root.join("Journal/quire-lock.unlocking.json")).unwrap();
    let mut ws = open(&root);
    let text = notices(&ws);
    assert!(text.contains("Unlocking Journal/ for good didn't finish") && text.contains("Stop locking a folder"), "{text}");
    assert!(ws.vault().unwrap().write(&np("Journal/New.md"), "plain").is_err(), "still nothing plain");
    ws.start_unlocking_for_good("Journal", Some(PASS)).unwrap();
    until(&mut [&mut ws], "decrypting", |w| w[0].lock_job().is_none());
    assert_eq!(std::fs::read_to_string(root.join("Journal/Day.md")).unwrap(), "# Day\nback to plain\n");
    ws.vault().unwrap().write(&np("Journal/New.md"), "plain now").unwrap();
    ws.shutdown();
}

struct Gate {
    inner: std::sync::Arc<quire_vault::MemFs>,
    go: std::sync::Mutex<Option<crossbeam_channel::Receiver<()>>>,
}

impl quire_vault::Storage for Gate {
    fn list(&self) -> quire_vault::Result<Vec<NotePath>> {
        self.inner.list()
    }
    fn read_bytes(&self, p: &NotePath) -> quire_vault::Result<Vec<u8>> {
        self.inner.read_bytes(p)
    }
    fn write_bytes_atomic(&self, p: &NotePath, b: &[u8]) -> quire_vault::Result<()> {
        self.inner.write_bytes_atomic(p, b)
    }
    fn write_bytes_if(&self, p: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool, b: &[u8]) -> quire_vault::Result<bool> {
        if quire_vault::lock::is_encrypted_name(p.as_str())
            && let Some(go) = self.go.lock().unwrap().take()
        {
            go.recv().unwrap();
        }
        self.inner.write_bytes_if(p, still, b)
    }
    fn rename(&self, a: &NotePath, b: &NotePath) -> quire_vault::Result<()> {
        self.inner.rename(a, b)
    }
    fn trash(&self, p: &NotePath) -> quire_vault::Result<()> {
        self.inner.trash(p)
    }
    fn exists(&self, p: &NotePath) -> bool {
        self.inner.exists(p)
    }
    fn modified(&self, p: &NotePath) -> quire_vault::Result<std::time::SystemTime> {
        self.inner.modified(p)
    }
    fn absolute(&self, _: &NotePath) -> Option<PathBuf> {
        None
    }
    fn list_under(&self, f: &str) -> quire_vault::Result<Vec<NotePath>> {
        self.inner.list_under(f)
    }
    fn remove(&self, p: &NotePath) -> quire_vault::Result<()> {
        self.inner.remove(p)
    }
    fn set_locked_folders(&self, f: &[String]) {
        self.inner.set_locked_folders(f);
    }
}

#[test]
fn the_new_recovery_key_comes_before_any_file_changes() {
    use quire_vault::Storage as _;
    use quire_vault::lock;
    let fs = std::sync::Arc::new(quire_vault::MemFs::with_files([("Journal/Day.md", "# Day\nMARKER-9d1f\n")]));
    let v = quire_vault::Vault::new(std::sync::Arc::clone(&fs) as std::sync::Arc<dyn quire_vault::Storage>);
    lock::lock_folder(&v, "Journal", Some(PASS), lock::Kdf::TEST, 1).unwrap();
    let before = fs.read_bytes(&np("Journal/Day.md.qenc")).unwrap();
    let (go, wait) = crossbeam_channel::bounded::<()>(0);
    let gated =
        quire_vault::Vault::new(std::sync::Arc::new(Gate { inner: std::sync::Arc::clone(&fs), go: std::sync::Mutex::new(Some(wait)) }));
    gated.unlock("Journal", PASS).unwrap();
    let (tx, rx) = crossbeam_channel::bounded(2);
    let t = std::thread::spawn(move || super::run_key_change(&gated, "Journal".into(), "a new passphrase", false, &tx));
    let first = rx.recv_timeout(Duration::from_secs(30)).unwrap();
    let super::Done::KeyReady { recovery, .. } = first else { panic!("the recovery key comes first") };
    assert_eq!(fs.read_bytes(&np("Journal/Day.md.qenc")).unwrap(), before, "no file changed yet");
    let w = quire_vault::Vault::new(std::sync::Arc::clone(&fs) as std::sync::Arc<dyn quire_vault::Storage>);
    w.unlock_with_key("Journal", lock::FolderKey::from_recovery_key(&recovery).unwrap()).unwrap();
    assert!(w.read(&np("Journal/Day.md")).unwrap().contains(MARK));
    go.send(()).unwrap();
    assert!(matches!(rx.recv_timeout(Duration::from_secs(30)).unwrap(), super::Done::Rekeyed { .. }));
    t.join().unwrap();
}

#[test]
fn a_key_changed_twice_elsewhere_never_seals_with_the_old_key() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nMARKER-9d1f\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    let id = ws.open_note(&np("Journal/Day.md")).unwrap();
    let cli = quire_vault::Vault::open_local(&root).unwrap();
    cli.unlock("Journal", PASS).unwrap();
    quire_vault::lock::change_key(&cli, "Journal", "second passphrase", 9).unwrap();
    quire_vault::lock::change_key(&cli, "Journal", "third passphrase", 10).unwrap();
    assert!(ws.vault().unwrap().write(&np("Journal/New.md"), "with the old key").is_err());
    ws.active_doc_mut().unwrap().replace_minimally("# Day\nMARKER-9d1f edited here\n");
    until(&mut [&mut ws], "the key change to be seen", |w| !w[0].is_unlocked("Journal"));
    let text = notices(&ws);
    assert!(text.contains("got a new key elsewhere"), "{text}");
    assert!(ws.doc(id).is_some_and(crate::document::Document::is_dirty), "the edit stays open");
    ws.unlock_folder("Journal", "third passphrase", false).unwrap();
    assert!(ws.save(id));
    ws.vault().unwrap().write(&np("Journal/New.md"), "written after unlocking again").unwrap();
    let fresh = quire_vault::Vault::open_local(&root).unwrap();
    fresh.unlock("Journal", "third passphrase").unwrap();
    fresh.keys().set_previous("Journal", None);
    assert_eq!(fresh.read(&np("Journal/New.md")).unwrap(), "written after unlocking again");
    assert!(fresh.read(&np("Journal/Day.md")).unwrap().contains("edited here"));
    assert_eq!(files_holding(&root, MARK), Vec::<String>::new());
}

#[test]
fn clearing_the_caches_keeps_the_index_writer_lock() {
    let (_d, root) = vault_dir(&[("A.md", "# A\nalpha\n"), ("B.md", "# B\nbeta\n")]);
    let v = super::open_vault(&root).unwrap();
    let a = quire_index::IndexService::spawn();
    a.load_cached(v.clone(), quire_vault::changes::Manifest::open(&v));
    a.flush();
    a.flush_cache();
    let idx = root.join(".quire/cache/index/records.idx");
    assert!(idx.exists(), "the first process writes");
    super::clear_caches(&root);
    assert!(!idx.exists(), "the cache is gone");
    let b = quire_index::IndexService::spawn();
    b.load_cached(v.clone(), quire_vault::changes::Manifest::open(&v));
    b.flush();
    b.flush_cache();
    assert!(!idx.exists(), "the second process did not become a writer");
    drop(b);
    a.upsert(np("A.md"), "# A\nalpha again\n".into());
    a.flush();
    a.flush_cache();
    assert!(idx.exists(), "the first is still the writer");
}

#[test]
fn caches_that_cant_be_deleted_when_a_folder_locks_are_told() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nx\n")]);
    let mut ws = open(&root);
    std::fs::create_dir_all(root.join(".quire/cache")).unwrap();
    std::fs::write(root.join(".quire/cache/claims"), "x").unwrap();
    lock_and_wait(&mut ws, "Journal");
    let text = notices(&ws);
    assert!(text.contains("couldn't delete") && text.contains("may hold text of the notes in Journal/"), "{text}");
}

#[test]
fn plain_history_that_cant_be_encrypted_on_unlocking_is_told() {
    let (_d, root) = vault_dir(&[("Journal/Day.md", "# Day\nx\n")]);
    let mut ws = open(&root);
    lock_and_wait(&mut ws, "Journal");
    ws.vault().unwrap().snapshot(&np("Journal/Day.md"), "# Day\nx\n", 2_000, true).unwrap();
    let kept = ws.vault().unwrap().history(&np("Journal/Day.md")).remove(0).own_file().unwrap().clone();
    let dir = root.join(kept.folder());
    std::fs::write(dir.join("1000.md.gz"), "plain").unwrap();
    std::fs::create_dir_all(dir.join("1000.md.gz.qenc")).unwrap();
    ws.lock_folder_now("Journal");
    ws.unlock_folder("Journal", PASS, false).unwrap();
    until(&mut [&mut ws], "the notice", |w| notices(w[0]).contains("couldn't be encrypted and are still plain text"));
}

#[test]
fn another_vault_waits_for_a_folder_being_converted() {
    let (_d, root) = vault_dir(&[("A.md", "a\n")]);
    let (_e, other) = vault_dir(&[("B.md", "b\n")]);
    let mut ws = open(&root);
    let (_tx, rx) = crossbeam_channel::bounded(1);
    let job = super::Job { label: "Locking Journal/…".into(), folder: "Journal".into(), what: super::Conversion::Lock, rx };
    ws.features.secure.job = Some(job);
    assert!(ws.open_vault(&other).unwrap_err().contains("Wait for it to finish"));
    assert!(ws.open_single_file(&other.join("B.md")).is_err());
    assert!(ws.vault().unwrap().exists(&np("A.md")) && ws.lock_job().is_some());
    ws.features.secure.job = None;
    ws.open_vault(&other).unwrap();
}
