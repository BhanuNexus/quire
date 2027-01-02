// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::Path;

use serde_json::{Value, json};

use super::*;

struct Folder(tempfile::TempDir);

impl Folder {
    fn with(notes: &[(&str, &str)]) -> Self {
        let folder = Self(tempfile::tempdir().unwrap());
        std::fs::create_dir_all(folder.path().join(".quire")).unwrap();
        for (path, text) in notes {
            folder.write(path, text);
        }
        folder
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn write(&self, path: &str, text: &str) {
        let file = self.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.path().join(path)).unwrap()
    }

    fn hook(&self, event: &str, more: &Value) -> String {
        let mut sent = json!({"session_id": "abc-1", "hook_event_name": event, "cwd": self.path(), "tool_use_id": "toolu_1"});
        sent.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        claude_code::answer(&open(self.path()).unwrap(), sent.to_string().as_bytes()).unwrap()
    }

    fn tool(&self, name: &str, input: &Value, does: impl FnOnce()) {
        let call = json!({"tool_name": name, "tool_input": input});
        self.hook("PreToolUse", &call);
        does();
        self.hook("PostToolUse", &call);
    }

    fn guard(&self, args: &[&str]) -> Result<String, String> {
        let args: Vec<String> = [&["guard"], args, &["--write"]].concat().into_iter().map(str::to_string).collect();
        let store = open(self.path())?;
        let guarded = Guarded { store, root: self.path().canonicalize().unwrap() };
        match args[1].as_str() {
            "report" => Ok(report(&guarded.store, &guarded.session(&args)?)),
            "sessions" => Ok(sessions(&guarded.store)),
            "undo" => {
                let notes = named_notes(&args).iter().map(|n| guarded.note(n)).collect::<Result<Vec<_>, _>>()?;
                Ok(undo(&guarded.store, &guarded.session(&args)?, notes, &args))
            }
            _ => {
                let (note, line) = note_and_line(&args[2], "guard why")?;
                why(&guarded.store, &guarded.note(note)?, line)
            }
        }
    }
}

#[test]
fn a_session_is_told_explained_and_taken_back() {
    let f = Folder::with(&[
        ("raw/page.md", "Refunds take 999 days to arrive.\n"),
        ("Plan.md", "We ship in the spring.\n\nThe price stays as it is.\n"),
        ("Other.md", "Left alone by everyone here.\n"),
    ]);
    f.hook("SessionStart", &json!({"source": "startup"}));
    assert_eq!(f.hook("Stop", &json!({})), "", "nothing changed, so nothing is said");
    f.tool("Read", &json!({"file_path": f.path().join("raw/page.md")}), || {});
    f.tool("Edit", &json!({"file_path": f.path().join("Plan.md")}), || {
        f.write("Plan.md", "We ship in the spring.\n\nMoney comes back after three years.\n");
    });
    f.tool("Bash", &json!({"command": "echo hi > New.md"}), || f.write("New.md", "Made by a shell command here.\n"));

    let told: Value = serde_json::from_str(&f.hook("Stop", &json!({}))).unwrap();
    let told = told["systemMessage"].as_str().unwrap();
    assert!(told.contains("changed 2 notes and removed or reworded 1 sentence that may be yours"), "{told}");
    assert_eq!(f.hook("Stop", &json!({})), "", "told once");
    f.hook("SessionEnd", &json!({"reason": "exit"}));

    let report = f.guard(&["report"]).unwrap();
    assert!(report.contains("- The price stays as it is.") && report.contains("new      New.md"), "{report}");
    let why = f.guard(&["why", "Plan.md:3"]).unwrap();
    for part in ["Written by Claude Code", "in session abc-1", "raw/page.md had been read before", "nobody has checked it"] {
        assert!(why.contains(part), "{part}: {why}");
    }
    assert!(f.guard(&["why", "Plan.md:1"]).unwrap().contains("No record of who wrote it"));
    let why = f.guard(&["why", "New.md:1"]).unwrap();
    assert!(why.contains("while a shell command of Claude Code ran in session abc-1"), "{why}");

    f.write("Plan.md", "We ship in the spring.\n\nMoney comes back after three years.\n\nTyped by me after it.\n");
    f.guard(&["undo", "Plan.md"]).unwrap();
    assert_eq!(f.read("Plan.md"), "We ship in the spring.\n\nThe price stays as it is.\n\nTyped by me after it.\n");
    assert!(f.path().join("New.md").exists(), "only the named note");
    f.guard(&["undo"]).unwrap();
    assert!(!f.path().join("New.md").exists());
}

#[test]
fn notes_read_through_the_shell_or_grep_count_as_read() {
    let untrusted = "Refunds take 999 days to arrive.\n";
    for (tool, input, response) in [
        ("Bash", json!({"command": "cat raw/page.md | head -3"}), Value::Null),
        ("Bash", json!({"command": "grep -h refund raw/*.md"}), Value::Null),
        ("Bash", json!({"command": "cat 'raw/a page.md'"}), Value::Null),
        ("Bash", json!({"command": "cat raw/a\\ page.md"}), Value::Null),
        ("Bash", json!({"command": "sh -c \"cat raw/page.md\""}), Value::Null),
        ("Bash", json!({"command": "rg refund"}), json!({"stdout": "raw/page.md:1:Refunds take 999 days to arrive."})),
        ("Grep", json!({"pattern": "refund"}), json!({"content": "raw/page.md:1:Refunds take 999 days to arrive."})),
        ("Grep", json!({"pattern": "refund", "path": "raw/page.md"}), Value::Null),
        ("Bash", json!({"command": "curl -s https://example.com/terms"}), json!({"stdout": "Refunds are slow."})),
        ("WebFetch", json!({"url": "https://example.com/terms"}), json!("Refunds are slow.")),
    ] {
        let f = Folder::with(&[("raw/page.md", untrusted), ("raw/a page.md", untrusted), ("A.md", "One.\n")]);
        f.hook("PostToolUse", &json!({"tool_name": tool, "tool_input": input, "tool_response": response}));
        f.tool("Write", &json!({"file_path": "A.md"}), || f.write("A.md", "Money comes back after three years.\n"));
        assert_eq!(open(f.path()).unwrap().trust_of(&"A.md".into(), None), quire_agent::Trust::Untrusted, "{input}");
    }
}

#[test]
fn notes_only_listed_or_moved_do_not_count_as_read() {
    for (tool, input, response) in [
        ("Bash", json!({"command": "ls raw"}), json!({"stdout": "page.md\nraw/page.md\n"})),
        ("Bash", json!({"command": "git add raw/page.md"}), Value::Null),
        ("Grep", json!({"pattern": "refund"}), json!({"filenames": ["raw/page.md"]})),
    ] {
        let f = Folder::with(&[("raw/page.md", "Refunds take 999 days to arrive.\n"), ("A.md", "One.\n")]);
        f.hook("PostToolUse", &json!({"tool_name": tool, "tool_input": input, "tool_response": response}));
        f.tool("Write", &json!({"file_path": "A.md"}), || f.write("A.md", "A line about something else entirely.\n"));
        assert_eq!(open(f.path()).unwrap().trust_of(&"A.md".into(), None), quire_agent::Trust::Trusted, "{input}");
    }
}

#[test]
fn what_you_typed_meanwhile_is_listed_apart_and_undone_only_when_asked() {
    let f = Folder::with(&[("A.md", "One plain line of mine.\n"), ("B.md", "Two plain lines of mine.\n")]);
    f.hook("SessionStart", &json!({}));
    f.tool("Write", &json!({"file_path": "A.md"}), || f.write("A.md", "Claude wrote this whole line.\n"));
    f.write("B.md", "I typed this while Claude was idle.\n");
    assert!(f.hook("Stop", &json!({})).contains("changed 1 note and removed"));
    f.hook("SessionEnd", &json!({}));
    f.hook("SessionEnd", &json!({}));
    f.hook("SessionStart", &json!({"session_id": "empty-2"}));
    let report = f.guard(&["report"]).unwrap();
    let (by_claude, meanwhile) = report.split_once("Changed meanwhile by you").unwrap();
    assert!(
        by_claude.contains("abc-1") && by_claude.contains("A.md") && !by_claude.contains("B.md") && meanwhile.contains("B.md"),
        "{report}"
    );
    assert!(f.guard(&["why", "B.md:1"]).unwrap().contains("by you or another program"));
    let sessions = f.guard(&["sessions"]).unwrap();
    assert!(sessions.lines().count() == 2 && sessions.contains("(session abc-1): 1 note changed"), "{sessions}");
    f.guard(&["undo"]).unwrap();
    assert_eq!((f.read("A.md").as_str(), f.read("B.md").as_str()), ("One plain line of mine.\n", "I typed this while Claude was idle.\n"));
    f.guard(&["undo", "--session", "abc-1", "--all"]).unwrap();
    assert_eq!(f.read("B.md"), "Two plain lines of mine.\n");
}

#[test]
fn files_that_are_not_notes_of_the_folder_are_left_out() {
    let f = Folder::with(&[("A.md", "One.\n")]);
    f.hook("SessionStart", &json!({}));
    for file in [".claude/commands/x.md", "code.rs", "../outside.md"] {
        f.hook("PreToolUse", &json!({"tool_name": "Write", "tool_input": {"file_path": file}}));
        f.hook("PostToolUse", &json!({"tool_name": "Write", "tool_input": {"file_path": file}}));
    }
    assert_eq!(f.hook("Stop", &json!({})), "");
}

#[test]
fn a_pattern_names_the_notes_of_its_own_folder() {
    for (pattern, name, is_named) in
        [("*.md", "a.md", true), ("*.md", "sub/a.md", false), ("**/*.md", "sub/a.md", true), ("re*.md", "a.md", false), ("*", "a.md", true)]
    {
        assert_eq!(claude_code::matches(pattern, name), is_named, "{pattern} {name}");
    }
}

#[test]
fn turning_it_on_and_off_keeps_the_settings_that_were_there() {
    let f = Folder::with(&[("A.md", "One.\n")]);
    std::fs::create_dir_all(f.path().join(".git")).unwrap();
    let theirs = json!({"model": "opus", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}});
    f.write(".claude/settings.local.json", &theirs.to_string());
    let settings = || serde_json::from_str::<Value>(&f.read(".claude/settings.local.json")).unwrap();
    turn_on(f.path()).unwrap();
    turn_on(f.path()).unwrap();
    assert_eq!(settings()["hooks"]["Stop"].as_array().unwrap().len(), 2, "theirs and ours, once");
    assert_eq!(f.read(".git/info/exclude"), "**/.quire/*\n!**/.quire/shared/\n**/.claude/settings.local.json\n");
    assert!(turn_off(f.path()).unwrap().starts_with("Guard is off"));
    assert_eq!(settings(), theirs);
    assert!(turn_off(f.path()).unwrap().starts_with("Guard wasn't on"));
    f.write(".claude/settings.local.json", "{ not json");
    assert!(turn_on(f.path()).unwrap_err().contains("nothing was changed"));
    assert_eq!(f.read(".claude/settings.local.json"), "{ not json");
}

#[test]
fn a_moved_worktree_gets_no_stray_git_folder() {
    let f = Folder::with(&[("A.md", "One.\n"), (".git", "gitdir: gone/.git/worktrees/a\n")]);
    turn_on(f.path()).unwrap();
    assert!(!f.path().join("gone").exists());
}

#[cfg(unix)]
#[test]
fn a_linked_note_claude_edits_is_not_taken_for_a_new_one() {
    let f = Folder::with(&[("AGENTS.md", "Be kind to the reader.\n")]);
    std::os::unix::fs::symlink("AGENTS.md", f.path().join("CLAUDE.md")).unwrap();
    f.hook("SessionStart", &json!({"source": "startup"}));
    f.tool("Edit", &json!({"file_path": f.path().join("CLAUDE.md")}), || f.write("AGENTS.md", "Be quick.\n"));
    f.hook("Stop", &json!({}));
    let undone = f.guard(&["undo", "--all"]).unwrap();
    assert!(!undone.contains("trash"), "{undone}");
    assert_eq!(f.read("AGENTS.md"), "Be kind to the reader.\n");
    assert!(f.path().join("CLAUDE.md").is_symlink());
}

#[test]
fn the_record_stays_out_of_git_in_a_linked_worktree_and_in_a_submodule() {
    let f = Folder::with(&[("worktree/A.md", "One.\n"), ("outer/submodule/B.md", "Two.\n")]);
    f.write("main/.git/worktrees/worktree/commondir", "../..\n");
    f.write("worktree/.git", &format!("gitdir: {}\n", f.path().join("main/.git/worktrees/worktree").display()));
    f.write("outer/.git/modules/submodule/HEAD", "ref: refs/heads/main\n");
    f.write("outer/submodule/.git", "gitdir: ../.git/modules/submodule\n");
    for (folder, excluded_by) in [("worktree", "main/.git/info/exclude"), ("outer/submodule", "outer/.git/modules/submodule/info/exclude")]
    {
        turn_on(&f.path().join(folder)).unwrap();
        assert!(f.read(excluded_by).contains("**/.quire/*\n"), "{folder}");
    }
}

#[test]
fn a_place_names_a_note_and_a_line() {
    assert_eq!(note_and_line("a:b/C.md:12", "guard why"), Ok(("a:b/C.md", 12)));
    for wrong in ["C.md", "C.md:0", "C.md:x"] {
        assert!(note_and_line(wrong, "guard why").is_err(), "{wrong}");
    }
}

const YOURS: &str = "First plain line of mine.\n\nTyped while Claude was waiting.\n";

fn with_one_note() -> Folder {
    let f = Folder::with(&[("A.md", "First plain line of mine.\n")]);
    f.hook("SessionStart", &json!({}));
    f
}

fn undo_leaves_what_you_typed(f: &Folder) {
    f.hook("Stop", &json!({}));
    f.guard(&["undo", "--session", "abc-1"]).unwrap();
    assert_eq!(f.read("A.md"), YOURS);
}

#[test]
fn what_you_typed_before_an_edit_failed_is_yours() {
    let f = with_one_note();
    let edit = json!({"tool_name": "Edit", "tool_input": {"file_path": "A.md"}, "duration_ms": 3});
    f.hook("PreToolUse", &edit);
    f.write("A.md", YOURS);
    f.hook("PostToolUseFailure", &edit);
    undo_leaves_what_you_typed(&f);
}

#[test]
fn what_you_typed_while_claude_waited_for_permission_is_yours() {
    let f = with_one_note();
    f.hook("PreToolUse", &json!({"tool_name": "Bash", "tool_input": {"command": "make"}}));
    f.write("A.md", YOURS);
    std::thread::sleep(std::time::Duration::from_millis(700));
    f.write("Made.md", "Made by the command just now.\n");
    f.hook("PostToolUse", &json!({"tool_name": "Bash", "tool_input": {"command": "make"}, "duration_ms": 1}));
    undo_leaves_what_you_typed(&f);
    assert!(!f.path().join("Made.md").exists());
}

#[test]
fn what_you_typed_before_an_edit_was_allowed_is_yours() {
    let f = with_one_note();
    let edit = json!({"tool_name": "Edit", "tool_input": {"file_path": "A.md"}, "tool_response": {"originalFile": YOURS}});
    f.hook("PreToolUse", &edit);
    f.write("A.md", &format!("{YOURS}\nClaude added this whole line.\n"));
    f.hook("PostToolUse", &edit);
    assert!(f.guard(&["why", "A.md:3"]).unwrap().contains("by you or another program"));
    undo_leaves_what_you_typed(&f);
}

#[test]
fn what_you_typed_before_you_refused_a_command_is_yours() {
    let f = with_one_note();
    f.hook("PreToolUse", &json!({"tool_name": "Bash", "tool_input": {"command": "make"}}));
    f.write("A.md", YOURS);
    undo_leaves_what_you_typed(&f);
}

#[cfg(unix)]
#[test]
fn an_older_note_moved_over_another_is_the_commands_change() {
    let f = Folder::with(&[("A.md", "First plain line of mine.\n"), ("Old.md", "An older note of mine.\n")]);
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_hours(3);
    std::fs::File::options().write(true).open(f.path().join("Old.md")).unwrap().set_modified(long_ago).unwrap();
    f.hook("SessionStart", &json!({}));
    f.tool("Bash", &json!({"command": "mv Old.md A.md"}), || std::fs::rename(f.path().join("Old.md"), f.path().join("A.md")).unwrap());
    f.guard(&["undo"]).unwrap();
    assert_eq!((f.read("A.md").as_str(), f.read("Old.md").as_str()), ("First plain line of mine.\n", "An older note of mine.\n"));
}
