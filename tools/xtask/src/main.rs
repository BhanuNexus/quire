// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![expect(clippy::print_stdout, clippy::print_stderr, reason = "a command line tool talks through the terminal")]

mod comment_budget;
mod comment_count;
mod repository;

use std::process::ExitCode;

const USAGE: &str = "usage: cargo xtask comments [--lower]

  comments          fail when an area of the repository has more comment lines than its budget
  comments --lower  write today's lower counts into the budget; it never raises one";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let outcome = match words.as_slice() {
        ["comments"] => check_comments(),
        ["comments", "--lower"] => lower_comment_budget(),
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
