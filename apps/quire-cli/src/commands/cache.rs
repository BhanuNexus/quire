// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::{CliCommand, arg};

pub(crate) const COMMANDS: &[CliCommand] = &[CliCommand {
    name: "cache",
    rank: 20,
    usage: "  quire-cli cache     clear <vault>           remove Quire's caches for a vault (your notes don't change; the next start reads every note)
                      while Quire or `quire-cli mcp`/`serve` runs on the vault, it may write rows that the next start parses again",
    run,
}];

fn run(args: &[String]) -> Result<(), String> {
    match arg(args, 1)? {
        "clear" => clear(arg(args, 2)?),
        other => Err(super::unknown_subcommand(args, "subcommand", other)),
    }
}

fn clear(vault: &str) -> Result<(), String> {
    let root = std::path::Path::new(vault);
    quire_mcp::require_folder(root)?;
    let before = bytes_under(&root.join(".quire").join("cache"));
    quire_app::secure_state::clear_caches(root);
    let manifest = root.join(quire_app::vault::changes::CACHE_PATH);
    match std::fs::remove_file(&manifest) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("couldn't remove {}: {e}", manifest.display())),
    }
    let after = bytes_under(&root.join(".quire").join("cache"));
    println!("Removed {:.1} MB of caches from {}. Your notes are unchanged.", before.saturating_sub(after) as f64 / 1e6, root.display());
    if after > 0 {
        println!("Kept {:.1} MB: settings and caches that hold no note text.", after as f64 / 1e6);
    }
    Ok(())
}

fn bytes_under(dir: &std::path::Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(_) => total += e.metadata().map_or(0, |m| m.len()),
                Err(_) => {}
            }
        }
    }
    total
}
