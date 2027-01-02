// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test; it builds fixtures with std directly"
)]

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

const RAN_AND_FAILED: i32 = 1;
const USAGE_MISTAKE: i32 = 2;

fn cli_with_stdin(vault: &Path, args: &[&str], stdin: &str) -> Output {
    let home = vault.parent().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_quire-cli"))
        .args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("APPDATA", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

fn cli(vault: &Path, args: &[&str]) -> Output {
    cli_with_stdin(vault, args, "")
}

fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

fn vault_with_a_note(dir: &Path) -> std::path::PathBuf {
    let vault = dir.join("notes");
    std::fs::create_dir_all(&vault).unwrap();
    std::fs::write(vault.join("Rope.md"), "# Rope\n\nUndo is cheap with ropes.\n").unwrap();
    vault
}

#[test]
fn a_tool_call_prints_its_result_as_json() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_a_note(dir.path());
    let v = vault.to_str().unwrap();
    let found = cli(&vault, &["mcp", "call", v, "search", r#"{"query": "cheap undo"}"#]);
    assert!(found.status.success(), "{found:?}");
    assert_eq!(json(&found)["hits"][0]["path"], "Rope.md");
    let from_stdin = cli_with_stdin(&vault, &["mcp", "call", v, "view", "-"], r#"{"path": "Rope.md"}"#);
    assert!(from_stdin.status.success(), "{from_stdin:?}");
    let as_text = cli(&vault, &["mcp", "call", v, "view", r#"{"path": "Rope.md"}"#, "--text"]);
    assert!(String::from_utf8_lossy(&as_text.stdout).contains("Undo is cheap with ropes."));
}

#[test]
fn a_call_that_fails_says_why_as_json_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_a_note(dir.path());
    let v = vault.to_str().unwrap();
    let mistyped = cli(&vault, &["mcp", "call", v, "search", r#"{"query": "undo", "foldr": "a/"}"#]);
    assert_eq!(mistyped.status.code(), Some(RAN_AND_FAILED));
    assert_eq!(json(&mistyped)["error"], "invalid_args");
    assert!(json(&mistyped)["message"].as_str().unwrap().contains("Did you mean `folder`?"));
    let read_only = cli(&vault, &["mcp", "call", v, "create", r##"{"path": "New.md", "content": "# New"}"##]);
    assert_eq!(read_only.status.code(), Some(RAN_AND_FAILED));
    assert_eq!(json(&read_only)["error"], "denied_by_policy");
    assert!(!vault.join("New.md").exists());
}

#[test]
fn a_mistake_in_the_command_itself_is_a_usage_mistake() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_a_note(dir.path());
    let v = vault.to_str().unwrap();
    for args in
        [vec!["mcp", "call", v, "no_such_tool"], vec!["mcp", "call", v, "search", "query=undo"], vec!["mcp", "tools", "no_such_tool"]]
    {
        let out = cli(&vault, &args);
        assert_eq!(out.status.code(), Some(USAGE_MISTAKE), "{args:?}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    }
}

#[test]
fn the_tools_are_listed_with_their_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let all = json(&cli(dir.path(), &["mcp", "tools"]));
    assert!(all.as_array().unwrap().iter().any(|tool| tool["name"] == "search"));
    let one = json(&cli(dir.path(), &["mcp", "tools", "search"]));
    assert_eq!(one["inputSchema"]["required"][0], "query");
}
