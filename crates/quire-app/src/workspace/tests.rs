// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::Path;

use quire_base::dates;
use quire_text::{EditKind, Selection, Transaction};
use quire_vault::{NotePath, Vault};

use super::{UiRequest, Workspace, saving::AutoName, title_from_text};
use crate::commands::Command;
use crate::settings::Settings;

#[test]
fn paragraph_links_put_ids_where_they_belong() {
    let mut w = ws();
    let p = NotePath::new("Para.md");
    let src = "Some text\n~~~\ncode\n~~~\n\nThe energy is\n$$\nE=mc^2\n$$\n\n- item\n  more of it\n- next\n\n# Head\n";
    w.vault().unwrap().write(&p, src).unwrap();
    w.open_note(&p).unwrap();
    let link_at = |w: &mut Workspace, needle: &str| {
        let d = w.active_doc_mut().unwrap();
        let at = d.text().find(needle).unwrap();
        let c = d.byte_to_char(at);
        d.set_selection(Selection::cursor(c));
        w.paragraph_link().unwrap()
    };
    let l1 = link_at(&mut w, "Some text");
    let l2 = link_at(&mut w, "The energy");
    let l3 = link_at(&mut w, "item");
    assert_eq!(link_at(&mut w, "Head"), "[[Para#Head]]");
    let text = w.active_doc().unwrap().text().to_string();
    let id = |l: &str| l.trim_end_matches("]]").rsplit('^').next().unwrap().to_string();
    assert!(text.contains(&format!("Some text ^{}\n~~~", id(&l1))), "{text}");
    assert!(text.contains(&format!("The energy is ^{}\n$$", id(&l2))), "{text}");
    assert!(text.contains(&format!("  more of it ^{}\n- next", id(&l3))), "{text}");
    assert_eq!(quire_markdown::blocks::figures(&text).len(), 1, "the fence and the math still close");
    assert_eq!(link_at(&mut w, "The energy"), l2, "asking again reuses the id");
}

#[test]
fn recent_notes_follow_activation_renames_and_sessions() {
    let mut w = ws();
    w.open_note(&NotePath::new("Ideas.md")).unwrap();
    w.track_recent();
    w.open_note(&NotePath::new("Rope Notes.md")).unwrap();
    w.track_recent();
    assert_eq!(w.recent_notes(5), vec![NotePath::new("Ideas.md")], "the active note is left out");
    w.rename_active("Ropes").unwrap();
    w.track_recent();
    w.open_note(&NotePath::new("Ideas.md")).unwrap();
    w.track_recent();
    w.index().flush();
    assert_eq!(w.recent_notes(5), vec![NotePath::new("Ropes.md")], "renames are followed");
    let s = w.session();
    assert_eq!(s.recent, vec!["Ideas.md", "Ropes.md"]);
    let mut w2 = ws();
    w2.vault().unwrap().write(&NotePath::new("Ropes.md"), "x").unwrap();
    w2.index().upsert(NotePath::new("Ropes.md"), "x".into());
    w2.index().flush();
    w2.restore(&s);
    w2.track_recent();
    assert!(w2.recent_notes(5).contains(&NotePath::new("Ropes.md")));
}

#[test]
fn titles_from_first_lines() {
    assert_eq!(title_from_text("# Groceries\nmilk"), Some(("Groceries".into(), 0)));
    assert_eq!(title_from_text("\n\n- [ ] call **Asha**: re [[Plan]]\n"), Some(("call Asha re Plan".into(), 2)));
    assert_eq!(title_from_text("---\ntags: [a]\n---\nMeeting notes / Q4?\n"), Some(("Meeting notes Q4".into(), 3)));
    let long = "word ".repeat(30);
    let (t, _) = title_from_text(&long).unwrap();
    assert!(t.chars().count() <= 60 && !t.ends_with(' '));
    assert_eq!(title_from_text("   \n# \n"), None);
}

#[test]
fn new_notes_take_their_first_line_as_name() {
    let mut w = ws();
    let id = w.new_note(None).unwrap();
    assert_eq!(w.active_doc().unwrap().path.as_ref().unwrap().as_str(), "Untitled.md");
    w.insert_text("# Ideas");
    w.save(id);
    w.auto_name(id, AutoName::OnceTheCaretLeftTheTitle);
    let path_while_typing = w.active_doc().unwrap().path.clone().unwrap();
    assert_eq!(path_while_typing.as_str(), "Untitled.md", "not renamed while the caret is on the title line");
    w.insert_text("\nbody");
    w.save(id);
    w.auto_name(id, AutoName::OnceTheCaretLeftTheTitle);
    let named_path = w.active_doc().unwrap().path.clone().unwrap();
    assert_eq!(named_path.as_str(), "Ideas 1.md", "“Ideas” exists already");
    let v = w.vault().unwrap();
    assert!(!v.exists(&NotePath::new("Untitled.md")));
    assert_eq!(v.read(&NotePath::new("Ideas 1.md")).unwrap(), "# Ideas\nbody");
    w.active_doc_mut().unwrap().set_selection(Selection::cursor(2));
    w.insert_text("Big ");
    w.active_doc_mut().unwrap().set_selection(Selection::cursor(13));
    w.save(id);
    w.auto_name(id, AutoName::OnceTheCaretLeftTheTitle);
    let path_after_title_edit = w.active_doc().unwrap().path.clone().unwrap();
    assert_eq!(path_after_title_edit.as_str(), "Big Ideas.md", "the name follows title edits until the person renames");
    w.rename_active("Mine").unwrap();
    w.close(id);
    assert!(w.vault().unwrap().exists(&NotePath::new("Mine.md")), "a hand-picked name sticks");
}

#[test]
fn closing_names_a_note_even_mid_title() {
    let mut w = ws();
    let id = w.new_note(None).unwrap();
    w.insert_text("Shopping list");
    w.close(id);
    assert!(w.vault().unwrap().exists(&NotePath::new("Shopping list.md")));
    assert!(!w.vault().unwrap().exists(&NotePath::new("Untitled.md")));
}

#[test]
fn closing_an_empty_new_note_keeps_its_placeholder_name() {
    let mut w = ws();
    let id = w.new_note(None).unwrap();
    w.close(id);
    assert!(w.vault().unwrap().exists(&NotePath::new("Untitled.md")));
}

fn ws() -> Workspace {
    workspace_with(&[
        ("Ideas.md", "# Ideas\nWrite about Rope Notes.\n- [ ] first\n"),
        ("Rope Notes.md", "# Rope Notes\nRopes are trees.\n"),
    ])
}

fn type_at_end(w: &mut Workspace, s: &str) {
    let d = w.active_doc_mut().unwrap();
    let end = d.buffer().len_chars();
    d.set_selection(Selection::cursor(end));
    let new = format!("{}{s}", d.text());
    d.apply_widget_text(&new, Selection::cursor(end + s.chars().count()));
}

#[test]
fn smart_enter_continues_lists_and_calculates() {
    let mut w = ws();
    w.open_note(&NotePath::new("Ideas.md")).unwrap();
    let d = w.active_doc_mut().unwrap();
    let end_of_task = d.text().find("first").unwrap() + 5;
    d.set_selection(Selection::cursor(end_of_task));
    assert!(w.smart_enter());
    assert!(w.active_doc().unwrap().text().contains("- [ ] first\n- [ ] \n"));

    type_at_end(&mut w, "\nrent = 1200\nrent * 12 =");
    assert!(w.smart_enter());
    assert!(w.active_doc().unwrap().text().ends_with("rent * 12 = 14,400"));
}

#[test]
fn a_typed_date_becomes_a_link_and_a_suggestion_links_a_mention() {
    let mut w = ws();
    w.open_note(&NotePath::new("Ideas.md")).unwrap();
    type_at_end(&mut w, "Due @tomorrow");
    assert!(w.smart_space());
    let tomorrow = dates::ymd(dates::plus_days(dates::today(), 1));
    assert!(w.active_doc().unwrap().text().ends_with(&format!("Due [[{tomorrow}]] ")));

    let ins = w.insights();
    assert_eq!(ins.link_suggestions.len(), 1);
    let s = ins.link_suggestions[0].clone();
    w.apply_link_suggestion(&s);
    assert!(w.active_doc().unwrap().text().contains("Write about [[Rope Notes]]."));
}

#[test]
fn save_reindexes_and_unresolved_links_create_notes() {
    let mut w = ws();
    w.open_note(&NotePath::new("Ideas.md")).unwrap();
    type_at_end(&mut w, "See [[Brand New]]");
    let id = w.active_doc().unwrap().id;
    assert!(w.save(id));
    w.index().flush();
    assert_eq!(w.index().read().graph().unresolved()[0].0, "Brand New");
    w.open_link("Brand New", None).unwrap();
    assert_eq!(w.active_doc().unwrap().path.as_ref().unwrap().as_str(), "Brand New.md");
    assert!(w.active_doc().unwrap().text().starts_with("# Brand New"));
}

#[test]
fn a_save_tells_the_manifest_then_the_index() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Ideas.md"), "# Ideas\nfirst\n").unwrap();
    let mut w = Workspace::new(Settings::default());
    w.open_vault(dir.path()).unwrap();
    w.index().flush();
    w.open_note(&NotePath::new("Ideas.md")).unwrap();
    type_at_end(&mut w, "savedword");
    let id = w.active_doc().unwrap().id;
    assert!(w.save(id));
    let bytes = std::fs::read(dir.path().join("Ideas.md")).unwrap();
    let row = w.manifest().expect("opened").get(&NotePath::new("Ideas.md")).expect("listed");
    assert_eq!(row.hash, quire_vault::changes::FileHash::of(&bytes));
    w.index().flush();
    assert_eq!(w.index().read().search("savedword", 5).len(), 1);
}

fn index_cache(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<(String, Vec<u8>)> = std::fs::read_dir(root.join(".quire/cache/index"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap_or_default()))
        .collect();
    v.sort();
    v
}

#[test]
fn a_vault_switch_writes_nothing_more_of_the_last_vault() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(a.path().join("Shared.md"), "# Shared\nfrom a\n").unwrap();
    std::fs::write(b.path().join("Shared.md"), "# Shared\nfrom b\n").unwrap();
    let mut w = Workspace::new(Settings::default());
    w.open_vault(a.path()).unwrap();
    w.index().flush();
    w.index().flush_cache();
    w.open_note(&NotePath::new("Shared.md")).unwrap();
    type_at_end(&mut w, "pendingword");
    let id = w.active_doc().unwrap().id;
    assert!(w.save(id));
    w.index().flush();
    let before = index_cache(a.path());
    assert!(!before.is_empty(), "{before:?}");
    w.open_vault_deferred(b.path()).unwrap();
    w.open_note(&NotePath::new("Shared.md")).unwrap();
    type_at_end(&mut w, "bnewword");
    let id = w.active_doc().unwrap().id;
    assert!(w.save(id));
    w.index().flush();
    assert!(w.index().read().search("bnewword", 5).is_empty(), "not into the last vault's index");
    w.index().flush_cache();
    assert_eq!(index_cache(a.path()), before, "nothing more written under the last vault");
    w.start_deferred();
    w.index().flush();
    assert_eq!(w.index().read().search("bnewword", 5).len(), 1);
    drop(w);
    assert_eq!(index_cache(a.path()), before);
}

#[test]
fn rename_updates_open_docs_and_links() {
    let mut w = ws();
    w.open_note(&NotePath::new("Ideas.md")).unwrap();
    type_at_end(&mut w, "Link: [[Rope Notes]]");
    w.save(w.active_doc().unwrap().id);
    w.open_note(&NotePath::new("Rope Notes.md")).unwrap();
    w.rename_active("Text Ropes").unwrap();
    assert_eq!(w.active_doc().unwrap().path.as_ref().unwrap().as_str(), "Text Ropes.md");
    w.set_active(0);
    assert!(w.active_doc().unwrap().text().contains("[[Text Ropes]]"));
}

#[test]
fn a_front_matter_title_that_repeats_the_name_follows_a_rename() {
    let mut w = ws();
    w.open_note(&NotePath::new("Ideas.md")).unwrap();
    let d = w.active_doc_mut().unwrap();
    d.apply(Transaction::insert(0, "---\ntitle: Ideas\nstatus: draft\n---\n"), EditKind::Other).unwrap();
    w.rename_active("Big Ideas").unwrap();
    let t = w.active_doc().unwrap().text().to_string();
    assert!(t.starts_with("---\ntitle: Big Ideas\nstatus: draft\n---\n"), "{t}");
    w.open_note(&NotePath::new("Rope Notes.md")).unwrap();
    w.rename_active("Ropes").unwrap();
    assert!(!w.active_doc().unwrap().text().contains("title:"), "no title is added when there was none");
}

#[test]
fn bold_wraps_the_selection_and_undo_takes_it_back() {
    let mut w = ws();
    w.open_note(&NotePath::new("Rope Notes.md")).unwrap();
    let d = w.active_doc_mut().unwrap();
    let s = d.text().find("Ropes are").unwrap();
    d.set_selection(Selection::new(s, s + 5));
    w.run(Command::Bold);
    assert!(w.active_doc().unwrap().text().contains("**Ropes** are"));
    w.run(Command::Undo);
    assert!(w.active_doc().unwrap().text().contains("\nRopes are"));
}

#[test]
fn a_command_that_needs_a_picker_asks_the_frontend() {
    assert_eq!(ws().run(Command::QuickOpen), Some(UiRequest::QuickOpen));
}

fn workspace_with(notes: &[(&str, &str)]) -> Workspace {
    let mut w = Workspace::new(Settings::default());
    w.attach_vault(Vault::in_memory(notes));
    w.index().flush();
    w
}

#[test]
fn a_new_note_goes_in_the_open_notes_folder_unless_set_to_the_top() {
    let mut w = workspace_with(&[("Calls/Kickoff.md", "# Kickoff\n")]);
    w.open_note(&NotePath::new("Calls/Kickoff.md")).unwrap();
    assert_eq!(w.run(Command::NewNote), None);
    assert_eq!(w.active_doc().unwrap().path.as_ref().unwrap().folder(), "Calls");
    w.settings.editing.new_note_folder = "root".into();
    w.run(Command::NewNote);
    assert_eq!(w.active_doc().unwrap().path.as_ref().unwrap().folder(), "");
}

#[test]
fn a_folder_link_opens_the_folders_note_and_never_makes_one() {
    let mut w = workspace_with(&[("Projects/Projects.md", "# All projects\n"), ("Areas/x.md", "x")]);
    assert!(w.open_link("Projects/", None).is_some());
    assert_eq!(w.active_doc().unwrap().path.as_ref().unwrap().as_str(), "Projects/Projects.md");
    assert!(w.open_link("Areas/", None).is_none());
    assert!(!w.vault().unwrap().exists(&NotePath::new("Areas.md")));
}

#[test]
fn a_typed_title_wins_over_the_templates_name() {
    let template = "---\nquire-template:\n  applies_to: [Calls]\n  name: \"Call {{prompt:Who}}\"\n---\n# Call\n";
    let mut w = workspace_with(&[("Calls/Kickoff.md", "# Kickoff\n"), ("Templates/Call.md", template)]);
    let id = w
        .new_note_from_template_titled(
            &NotePath::new("Templates/Call.md"),
            Some("Board sync"),
            None,
            &std::collections::HashMap::new(),
            &[],
        )
        .unwrap();
    assert_eq!(w.doc(id).unwrap().path.as_ref().unwrap().stem(), "Board sync");
}

const ADA: &str = "---\ntitle: Ada Lovelace\nauthor:\n  name: Ada\n  born: 1815\n---\nBody\n";

#[test]
fn a_nested_property_is_edited_in_place() {
    let mut w = workspace_with(&[("People/Ada.md", ADA)]);
    w.open_note(&NotePath::new("People/Ada.md")).unwrap();
    assert!(w.set_property_path(&["author", "born"], &quire_markdown::Value::Str("1816".into())));
    assert!(w.active_doc().unwrap().text().contains("  born: 1816\n"));
    assert!(w.remove_property_path(&["author", "name"]));
    assert!(!w.active_doc().unwrap().text().contains("name: Ada"));
}

#[test]
fn ui_requests_wait_until_the_frontend_takes_them() {
    let mut w = workspace_with(&[]);
    w.request_ui(UiRequest::RevealCaret);
    assert!(w.ui_requested());
    assert_eq!(w.take_ui_requests(), vec![UiRequest::RevealCaret]);
    assert!(!w.ui_requested());
}

#[test]
fn the_graph_shows_file_names_unless_titles_are_on() {
    let mut w = workspace_with(&[("People/Ada.md", ADA)]);
    let everything = crate::graph::Scope::All { orphans: true };
    assert!(w.link_graph(&everything).nodes.iter().any(|n| n.title == "Ada"));
    w.settings.editing.display_titles = true;
    assert!(w.link_graph(&everything).nodes.iter().any(|n| n.title == "Ada Lovelace"));
}

#[test]
fn accepted_suggestions_carry_provenance_into_history() {
    let mut w = Workspace::new(Settings::default());
    w.attach_vault(Vault::in_memory(&[("Rope.md", "# Rope\nOne.\n")]));
    let store = w.agent_store().unwrap().clone();
    let agent = quire_agent::Actor::agent("mcp:claude-code", "Claude Code", quire_agent::Via::McpStdio, "d");
    let cs = quire_agent::ChangeSet::one(quire_agent::Change::Edit { path: "Rope.md".into(), new_text: "# Rope\nOne!\n".into() });
    let quire_agent::SubmitOutcome::Proposed { id, .. } = store.submit(&agent, cs).unwrap() else { panic!("a human note gets a proposal") };
    assert!(w.start_review(&id, Some(&NotePath::new("Rope.md"))));
    w.review_all_in_file(true);
    w.history.flush();
    assert_eq!(&*w.active_doc().unwrap().text(), "# Rope\nOne!\n");
    let newest = w.note_history().into_iter().next().unwrap();
    let prov = w.snapshot_provenance(&newest).expect("accepted versions say who");
    assert_eq!(prov.accepted_from.map(|a| a.id), Some("mcp:claude-code".to_string()));
    assert!(w.features.agent.review.is_none(), "nothing left to review");
}
