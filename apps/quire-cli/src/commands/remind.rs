// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_base::dates;
use std::path::PathBuf;

use quire_app::remind_bg::{self, Env, FiredLog};

use super::CliCommand;

pub(crate) const COMMANDS: &[CliCommand] = &[CliCommand {
    name: "remind",
    rank: 42,
    usage: "  quire-cli remind    <vault> [--dry-run | --install | --uninstall | --status]\n                                              show due task reminders as desktop notifications, once each; --install runs this every minute",
    run: remind,
}];

fn this_command_line() -> Result<PathBuf, String> {
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    if program.file_stem().is_none_or(|name| name != "quire") {
        return Ok(program);
    }
    let link = program.with_file_name("quire-cli");
    if link.is_file() { Ok(link) } else { Err(format!("{} is missing, and reminders need it. Install Quire again.", link.display())) }
}

fn remind(args: &[String]) -> Result<(), String> {
    let root = PathBuf::from(super::arg(args, 1)?);
    quire_mcp::require_folder(&root)?;
    let root = root.canonicalize().map_err(|e| format!("{}: {e}", root.display()))?;
    let flag = |f: &str| super::has_flag(args, f);
    if flag("--install") || flag("--uninstall") || flag("--status") {
        let env = Env::current().ok_or("no home folder")?;
        let backend = remind_bg::detect();
        if flag("--status") {
            let on = remind_bg::installed(backend, &root, &env);
            println!("{} for {}", if on { "Installed" } else { "Not installed" }, root.display());
            for l in remind_bg::describe(backend, &remind_bg::plan_install(backend, &this_command_line()?, &root, &env)?) {
                println!("  {l}");
            }
            return Ok(());
        }
        let plan = if flag("--install") {
            remind_bg::install(backend, &this_command_line()?, &root, &env)?
        } else {
            remind_bg::uninstall(backend, &root, &env)?
        };
        println!("{} {}", if flag("--install") { "Installed" } else { "Removed" }, backend.label());
        for l in remind_bg::describe(backend, &plan) {
            println!("  {l}");
        }
        return Ok(());
    }
    let vault = quire_app::secure_state::open_vault(&root)?;
    let all = remind_bg::vault_reminders(&vault);
    let now = dates::now_local().datetime();
    let reminders_lock = remind_bg::lock(&root);
    let mut log = FiredLog::load(&root);
    let first = log.fresh;
    if let Some(copy) = &log.damaged_copy {
        eprintln!("quire: the record of shown reminders was damaged, so some may show again. The old file is {}", copy.display());
    }
    let due = remind_bg::take_due(&all, &mut log, now);
    if !flag("--dry-run") {
        log.save(now).map_err(|e| e.to_string())?;
    }
    drop(reminders_lock);
    for r in &due {
        println!("{}  {}  ({})", dates::fmt_naive(r.at, "%Y-%m-%d %H:%M"), r.text, r.path);
        if !flag("--dry-run") {
            remind_bg::notify(r);
        }
    }
    if first {
        println!("Started keeping track of reminders for {} (ones already due aren't shown).", root.display());
    }
    Ok(())
}
