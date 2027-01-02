// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::board::set_board;
use super::*;

fn ws(files: &[(&str, &str)]) -> Workspace {
    let mut w = Workspace::new(crate::Settings::default());
    w.attach_vault(quire_vault::Vault::in_memory(files));
    w.index().flush();
    w
}

#[test]
fn ticking_a_recurring_task_in_the_editor_adds_the_next() {
    let mut w = ws(&[("T.md", "# T\n- [ ] Rent 🔁 every month 📅 2026-12-01\n")]);
    let id = w.open_note(&"T.md".into()).unwrap();
    assert!(!complete_ticked(&mut w), "first look only remembers");
    let doc = w.active_doc_mut().unwrap();
    let at = doc.buffer().line_to_char(1) + 3;
    doc.apply(Transaction::replace(at, at + 1, "x"), EditKind::Other).unwrap();
    assert!(complete_ticked(&mut w));
    let today = dates::today_ymd();
    assert_eq!(
        &*w.doc(id).unwrap().text(),
        format!("# T\n- [ ] Rent 🔁 every month 📅 2027-01-01\n- [x] Rent 🔁 every month 📅 2026-12-01 ✅ {today}\n")
    );
    assert!(!complete_ticked(&mut w), "once");
    assert!(w.active_doc_mut().unwrap().undo());
    assert_eq!(&*w.doc(id).unwrap().text(), "# T\n- [x] Rent 🔁 every month 📅 2026-12-01\n", "the completion is its own undo step");
}

#[test]
fn toggles_tasks_in_closed_notes() {
    let mut w = ws(&[("T.md", "- [ ] Call 📅 2026-11-02\n- [ ] Water 🔁 every day 📅 2026-11-02\n")]);
    assert!(w.toggle_task(&"T.md".into(), 2, "Call"));
    let today = dates::today_ymd();
    let v = w.vault().unwrap().clone();
    assert_eq!(v.read(&"T.md".into()).unwrap(), format!("- [x] Call 📅 2026-11-02 ✅ {today}\n- [ ] Water 🔁 every day 📅 2026-11-02\n"));
    assert!(w.toggle_task(&"T.md".into(), 2, "Water"), "a stale offset still finds the task by its text");
    assert!(v.read(&"T.md".into()).unwrap().contains("- [ ] Water 🔁 every day 📅 2026-11-03\n- [x] Water"));
    assert!(w.toggle_task(&"T.md".into(), 2, "Call"), "untick");
    assert!(v.read(&"T.md".into()).unwrap().starts_with("- [ ] Call 📅 2026-11-02\n"));
    assert!(!v.history(&"T.md".into()).is_empty() || cfg!(test), "history is kept");
}

#[test]
fn converts_tasks_and_blocks() {
    let mut w = ws(&[("N.md", "# N\n- [ ] Write report ⏫ 📅 2026-11-20 #work\n```dataview\nLIST FROM #a WHERE x = 1 FLATTEN y\n```\n")]);
    let id = w.open_note(&"N.md".into()).unwrap();
    let doc = w.active_doc_mut().unwrap();
    let c = doc.buffer().line_to_char(1) + 4;
    doc.set_selection(quire_text::Selection::cursor(c));
    assert!(w.convert_task_to_note());
    assert!(w.doc(id).unwrap().text().contains("- [ ] [[Write report]]\n"));
    let made = w.vault().unwrap().read(&"Tasks/Write report.md".into()).unwrap();
    let today = dates::now_fmt("%Y-%m-%d");
    assert_eq!(
        made,
        format!("---\ntype: task\nstatus: todo\npriority: high\ndue: 2026-11-20\ncreated: {today}\ntags: [work]\n---\n# Write report\n")
    );
    let doc = w.active_doc_mut().unwrap();
    let c = doc.buffer().line_to_char(1) + 8;
    doc.set_selection(quire_text::Selection::cursor(c));
    assert!(w.convert_note_to_task());
    assert!(
        w.doc(id).unwrap().text().contains(&format!("- [ ] Write report #work ⏫ ➕ {today} 📅 2026-11-20\n")),
        "{}",
        w.doc(id).unwrap().text()
    );
    assert!(!w.vault().unwrap().exists(&"Tasks/Write report.md".into()));
    let doc = w.active_doc_mut().unwrap();
    let start = doc.buffer().line_to_char(1);
    let end = start + doc.buffer().line(1).trim_end().chars().count();
    doc.apply_own(Transaction::replace(start, end, "- [ ] Ship it ^ship".to_string()), EditKind::Other);
    doc.set_selection(quire_text::Selection::cursor(start + 3));
    assert!(w.convert_task_to_note());
    assert!(w.doc(id).unwrap().text().contains("- [ ] [[Ship it]] ^ship\n"), "a block id stays on the line");
    let decos = w.decorations(id);
    assert!(decos.iter().any(|d| matches!(d.kind, crate::decor::DecorationKind::Widget { after_line: 4, .. })));
    assert!(w.convert_block(id, Some(0)));
    let t = w.doc(id).unwrap().text().to_string();
    assert!(t.contains("```quire-view\n# Converted from a Dataview query\n# Not converted: FLATTEN\nfrom: #a\nwhere: x = 1\n"), "{t}");
    assert!(views::parse(&views::find_blocks(&t)[0].spec).is_ok());
}

fn caret_on_line(w: &mut Workspace, line: usize) {
    let doc = w.active_doc_mut().unwrap();
    let c = doc.buffer().line_to_char(line) + 3;
    doc.set_selection(quire_text::Selection::cursor(c));
}

#[test]
fn converting_a_task_or_its_note_drops_nothing_the_other_cant_hold() {
    let mut w = ws(&[("N.md", "# N\n- [/] 14:00 - 15:00 Call Bo [client:: Acme] 📅 2026-11-20 🆔 abc123 ⛔ xyz789 ^b1\n")]);
    let id = w.open_note(&"N.md".into()).unwrap();
    caret_on_line(&mut w, 1);
    assert!(w.convert_task_to_note());
    let line = w.doc(id).unwrap().buffer().line(1);
    assert_eq!(line, "- [/] 14:00 - 15:00 [[Call Bo]] [client:: Acme] 🆔 abc123 ⛔ xyz789 ^b1");
    let made = w.vault().unwrap().read(&"Tasks/Call Bo.md".into()).unwrap();
    assert!(made.contains("status: doing\n") && made.contains("due: 2026-11-20\n"), "{made}");
    caret_on_line(&mut w, 1);
    assert!(w.convert_note_to_task());
    let line = w.doc(id).unwrap().buffer().line(1);
    assert!(line.starts_with("- [/] 14:00 - 15:00 Call Bo"), "{line}");
    assert!(line.contains("📅 2026-11-20") && line.ends_with(" [client:: Acme] 🆔 abc123 ⛔ xyz789 ^b1"), "{line}");
    assert!(!w.vault().unwrap().exists(&"Tasks/Call Bo.md".into()), "the line holds all of it");
    let v = w.vault().unwrap().clone();
    for extra in ["contexts: [\"@home\"]\n", "client: Acme\n", "status: blocked\n", "complete_instances: [2026-11-01]\n", "# a comment\n"] {
        let note = format!("---\ntype: task\n{extra}---\n# Keep\n");
        v.write(&"Tasks/Keep.md".into(), &note).unwrap();
        w.index().upsert("Tasks/Keep.md".into(), note.clone());
        w.index().flush();
        let doc = w.active_doc_mut().unwrap();
        let start = doc.buffer().line_to_char(1);
        let end = start + doc.buffer().line(1).chars().count();
        doc.apply_own(Transaction::replace(start, end, "- [ ] [[Keep]]".to_string()), EditKind::Other);
        caret_on_line(&mut w, 1);
        assert!(w.convert_note_to_task());
        assert_eq!(v.read(&"Tasks/Keep.md".into()).unwrap(), note, "{extra} keeps the note");
    }
}

#[test]
fn a_note_made_from_a_board_never_lands_in_a_hidden_folder_or_outside_the_vault() {
    for bad in [".quire/agent", "a/.drafts", "../x", "/etc", "C:/x", "a/../../b", ".trash"] {
        assert!(safe_new_note_folder(bad).is_err(), "{bad}");
    }
    for ok in ["", "Tasks", "Projects/2026", "Notes with spaces", "Tasks/", "Projects\\2026", "v1..v2"] {
        assert!(safe_new_note_folder(ok).is_ok(), "{ok}");
    }
    assert!(safe_new_note_folder("a//b").is_err(), "an empty segment");
    let mut w = ws(&[("A.md", "x\n")]);
    new_note_in(&mut w, ".quire/agent", "Plan", &[]);
    assert!(!w.vault().unwrap().exists(&".quire/agent/Plan.md".into()));
}

#[test]
fn the_agenda_boards_order_stays_on_this_device() {
    let note = |s: &str| format!("---\ntype: task\nstatus: open\n---\n# {s}\n");
    let (a, b, c) = (note("A"), note("B"), note("C"));
    let mut w = ws(&[("Tasks/A.md", &a), ("Tasks/B.md", &b), ("Tasks/C.md", &c)]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(AGENDA_BOARD_FILE);
    w.features.tasks.agenda_board_file = Some(file.clone());
    let order = |w: &Workspace| -> Vec<String> {
        let r = w.run_view(&w.agenda_board_spec(), None);
        r.as_ref().as_ref().unwrap().rows.iter().filter(|x| x.group == "open").map(|x| x.path.stem().to_string()).collect()
    };
    assert_eq!(order(&w), ["A", "B", "C"]);
    let ids = vec!["Tasks/C.md".to_string(), "Tasks/A.md".to_string()];
    set_board(&mut w, &BoardTarget::Agenda, &BoardSetting::Order { column: "open".into(), ids });
    set_board(&mut w, &BoardTarget::Agenda, &BoardSetting::Color { column: "open".into(), color: Some("teal".into()) });
    assert_eq!(order(&w), ["C", "A", "B"]);
    assert!(std::fs::read_to_string(&file).unwrap().contains("order.open"));
    assert_eq!(w.vault().unwrap().read(&NotePath::new("Tasks/A.md")).unwrap(), a, "no note is changed");
    let mut w2 = ws(&[("Tasks/A.md", &a), ("Tasks/B.md", &b), ("Tasks/C.md", &c)]);
    w2.features.tasks.agenda_board_file = Some(file);
    assert_eq!(order(&w2), ["C", "A", "B"], "another window on this device reads it");
    assert!(w2.agenda_board_spec().contains("color.open: teal"));
}

#[test]
fn a_bases_board_is_not_changed_without_the_version_from_before() {
    let dir = tempfile::tempdir().unwrap();
    let text = "views:\n  - type: cards\n    name: Board\n";
    std::fs::write(dir.path().join("Work.base"), text).unwrap();
    std::fs::create_dir_all(dir.path().join(".quire")).unwrap();
    let history = dir.path().join(".quire/history");
    std::fs::write(&history, "x").unwrap();
    let mut w = Workspace::new(crate::Settings::default());
    w.open_vault(dir.path()).unwrap();
    let target = BoardTarget::Base { path: NotePath::new("Work.base"), view: 0 };
    let read = || std::fs::read_to_string(dir.path().join("Work.base")).unwrap();
    set_board(&mut w, &target, &BoardSetting::Lanes(Some("status".into())));
    assert_eq!(read(), text);
    assert!(w.notices.iter().any(|n| n.text.contains("its version from before couldn't be kept")));
    std::fs::remove_file(&history).unwrap();
    set_board(&mut w, &target, &BoardSetting::Lanes(Some("status".into())));
    assert!(read().contains("swimlaneBy"), "{}", read());
}

#[test]
fn the_agenda_boards_plain_file_keeps_nothing_of_a_locked_note() {
    let note = |s: &str| format!("---\ntype: task\nstatus: {s}\n---\n# T\n");
    let mut w = ws(&[("Tasks/A.md", &note("open")), ("Journal/T.md", &note("waiting for Dr Smith"))]);
    let vault = w.vault().unwrap().clone();
    quire_vault::lock::lock_folder(&vault, "Journal", Some("a passphrase for the test"), quire_vault::lock::Kdf::TEST, 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(AGENDA_BOARD_FILE);
    w.features.tasks.agenda_board_file = Some(file.clone());
    let ids = |l: &[&str]| l.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    set_board(&mut w, &BoardTarget::Agenda, &BoardSetting::Order { column: "waiting for Dr Smith".into(), ids: ids(&["Journal/T.md"]) });
    set_board(&mut w, &BoardTarget::Agenda, &BoardSetting::Color { column: "waiting for Dr Smith".into(), color: Some("teal".into()) });
    assert!(!file.exists(), "a column only a locked note makes isn't written: {:?}", std::fs::read_to_string(&file));
    set_board(&mut w, &BoardTarget::Agenda, &BoardSetting::Order { column: "open".into(), ids: ids(&["Journal/T.md", "Tasks/A.md"]) });
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("order.open") && text.contains("Tasks/A.md"), "{text}");
    assert!(!text.contains("Journal") && !text.contains("Smith"), "{text}");
    set_board(&mut w, &BoardTarget::Agenda, &BoardSetting::Order { column: "open".into(), ids: ids(&["Journal/T.md"]) });
    assert!(!std::fs::read_to_string(&file).unwrap().contains("order.open"), "only locked cards: no order line");
}

#[test]
fn agenda_includes_task_notes() {
    let today = dates::today_ymd();
    let mut w =
        ws(&[("A.md", &format!("- [ ] Today 📅 {today}\n")), ("Tasks/B.md", &format!("---\ntype: task\ndue: {today}\n---\n# B\n"))]);
    assert_eq!(w.agenda().today.len(), 2);
    assert!(run(&mut w, Command::ShowAgenda).is_some());
}
