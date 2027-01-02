// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![cfg(unix)]
#![allow(
    clippy::disallowed_methods,
    clippy::tests_outside_test_module,
    clippy::unwrap_used,
    reason = "an integration test of the built program"
)]

use std::path::Path;
use std::process::{Command, Output};

fn start_installed(name: &str, args: &[&str]) -> Output {
    let built = Path::new(env!("CARGO_BIN_EXE_quire"));
    let folder = tempfile::tempdir_in(built.parent().unwrap()).unwrap();
    std::fs::hard_link(built, folder.path().join("quire")).unwrap();
    std::os::unix::fs::symlink("quire", folder.path().join("quire-cli")).unwrap();
    let home = folder.path().join("home");
    let mut command = Command::new(folder.path().join(name));
    for variable in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"] {
        command.env(variable, &home);
    }
    command.args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[test]
fn a_link_named_quire_cli_is_the_command_line() {
    assert!(text(&start_installed("quire-cli", &["--version"]).stdout).starts_with("quire-cli "));
    assert!(text(&start_installed("quire", &["--version"]).stdout).starts_with("Quire "));
    let unknown = start_installed("quire-cli", &["no-such-command"]);
    assert_eq!(unknown.status.code(), Some(2), "{}", text(&unknown.stderr));
}

#[test]
fn reminders_are_installed_for_the_command_line_not_the_window() {
    let vault = tempfile::tempdir().unwrap();
    let out = start_installed("quire-cli", &["remind", vault.path().to_str().unwrap(), "--status"]);
    let plan = text(&out.stdout);
    let program = plan.lines().find_map(|line| line.trim().strip_prefix("Program: "));
    assert!(program.is_some_and(|program| program.ends_with("/quire-cli")), "{plan}{}", text(&out.stderr));
}

#[test]
fn guard_gives_claude_code_the_command_line_not_the_window() {
    let notes = tempfile::tempdir().unwrap();
    let out = start_installed("quire-cli", &["guard", "on", notes.path().to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let claude = std::fs::read_dir(notes.path().join(".claude")).unwrap();
    let settings: String = claude.map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap()).collect();
    let programs: Vec<&str> = settings.lines().map(str::trim).filter(|line| line.starts_with("\"command\":")).collect();
    assert!(!programs.is_empty() && programs.iter().all(|program| program.contains("/quire-cli\"")), "{settings}");
}
