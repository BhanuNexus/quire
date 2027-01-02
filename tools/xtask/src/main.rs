// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![expect(clippy::print_stdout, clippy::print_stderr, reason = "a command line tool talks through the terminal")]

mod comment_budget;
mod comment_count;
mod gate;
mod named_tests;
mod repository;
mod rust_code;

use std::process::ExitCode;

const USAGE: &str = "usage: cargo xtask <command>

  gate                      run every check CI runs, on the crates your branch changes or reaches
  gate --all                the same for the whole workspace
  gate [--all] <stage>...   only some of: scripts (seconds, builds nothing), lint, test
  comments                  fail when an area of the repository has more comment lines than its budget
  comments --lower          write today's lower counts into the budget; it never raises one
  comments --strip <path>   delete the comments of the Rust files under a path; first give every reason a new home
  guides                    fail when an AGENTS.md or DECISIONS.md names a test that no longer exists
  same-code <commit>        list the Rust files whose code, not only comments or layout, changed since a commit";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let outcome = match words.as_slice() {
        ["comments"] => check_comments(),
        ["comments", "--lower"] => lower_comment_budget(),
        ["comments", "--strip", path] => strip_comments(path),
        ["guides"] => check_guides(),
        ["gate", choices @ ..] => run_gate(choices),
        ["same-code", commit] => list_changed_code(commit),
        _ => Err(USAGE.to_owned()),
    };
    match outcome {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run_gate(choices: &[&str]) -> Result<String, String> {
    let scope = if choices.contains(&"--all") { gate::Scope::Workspace } else { gate::Scope::ChangedCrates };
    let named: Option<Vec<gate::Stage>> = choices.iter().filter(|word| **word != "--all").map(|word| gate::Stage::named(word)).collect();
    let stages = named.ok_or_else(|| USAGE.to_owned())?;
    gate::run(&repository::root()?, scope, if stages.is_empty() { &gate::Stage::ALL } else { &stages })
}

fn check_comments() -> Result<String, String> {
    let root = repository::root()?;
    let budget = comment_budget::Budget::load(&root)?;
    budget.check(&repository::comment_lines_by_area(&root)?)
}

fn lower_comment_budget() -> Result<String, String> {
    let root = repository::root()?;
    let budget = comment_budget::Budget::load(&root)?;
    budget.lowered_to(&repository::comment_lines_by_area(&root)?).save(&root)
}

fn strip_comments(path: &str) -> Result<String, String> {
    let stripped = repository::strip_rust_comments(&repository::root()?, path)?;
    Ok(format!("removed the comments of {stripped} files; now run `cargo fmt`"))
}

fn check_guides() -> Result<String, String> {
    let missing = repository::tests_named_but_missing(&repository::root()?)?;
    if missing.is_empty() {
        return Ok("ok: every test the guides name exists".to_owned());
    }
    let lines: Vec<String> = missing.iter().map(|missing| format!("{}: no test `{}`", missing.guide, missing.name)).collect();
    Err(format!("{}\nName the test that holds the rule now, or write the missing test.", lines.join("\n")))
}

fn list_changed_code(commit: &str) -> Result<String, String> {
    let changed = repository::rust_files_with_changed_code(&repository::root()?, commit)?;
    if changed.is_empty() { Ok(format!("only comments and layout changed since {commit}")) } else { Ok(changed.join("\n")) }
}
