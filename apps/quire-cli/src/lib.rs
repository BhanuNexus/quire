// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command-line program: its results go to stdout, its errors and progress to stderr"
)]
#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

mod commands;

const USAGE_MISTAKE: u8 = 2;

use std::process::ExitCode;

fn run(args: &[String]) -> Result<(), String> {
    if args.first().is_some_and(|a| a == "--no-cache") {
        commands::set_no_cache();
        return run(&args[1..]);
    }
    match commands::arg(args, 0)? {
        "--version" | "-V" | "version" => {
            println!("quire-cli {}{}", env!("CARGO_PKG_VERSION"), if cfg!(feature = "typeset") { "" } else { " (Lite)" });
        }
        "--help" | "-h" => println!("{}", commands::usage()),
        "help" => match args.get(1) {
            None => println!("{}", commands::usage()),
            Some(name) => {
                let c = commands::find(name).ok_or_else(|| commands::unknown_command(name))?;
                println!("{}", commands::command_usage(c));
            }
        },
        name => {
            let c = commands::find(name).ok_or_else(|| commands::unknown_command(name))?;
            if args.iter().skip(1).take_while(|a| *a != "--").any(|a| matches!(a.as_str(), "--help" | "-h")) {
                println!("{}", commands::command_usage(c));
                return Ok(());
            }
            let mut rest = commands::take_no_cache(args);
            if let Some(i) = rest.iter().skip(1).position(|a| a == "--") {
                rest.remove(i + 1);
                commands::set_literal_from(i + 1);
            }
            return (c.run)(&rest);
        }
    }
    Ok(())
}

pub fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match quire_app::clipper::browser_caller(&args) {
        Some(caller) => commands::answer_browser(caller),
        None => run(&args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            if commands::was_usage_error() { ExitCode::from(USAGE_MISTAKE) } else { ExitCode::FAILURE }
        }
    }
}
