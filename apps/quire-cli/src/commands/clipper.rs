// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `quire-cli clipper` (connect browsers), `quire-cli show` (follow a
//! `quire://` link) and the answer to a browser that starts this program.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use quire_app::known_vaults::{self, KnownVault};
use quire_app::vault::NotePath;
use quire_app::{app_links, clipper, handoff};
use quire_import::web::FetchOptions;
use quire_mcp::clip;

use super::CliCommand;

pub(crate) const COMMANDS: &[CliCommand] = &[
    CliCommand {
        name: "clipper",
        rank: 11,
        usage: "  quire-cli clipper   on|off|status            let the Quire browser extension save pages to your vaults",
        run: clipper_command,
    },
    CliCommand {
        name: "show",
        rank: 12,
        usage: "  quire-cli show      <quire://…>              show a note or a search in the Quire app",
        run: show_command,
    },
];

fn clipper_command(args: &[String]) -> Result<(), String> {
    match super::arg(args, 1)? {
        "on" => println!("connected: {}", clipper::connect()?.join(", ")),
        "off" => {
            clipper::disconnect()?;
            println!("no browser is connected");
        }
        "status" => match clipper::connected().as_slice() {
            [] => println!("no browser is connected"),
            names => println!("connected: {}", names.join(", ")),
        },
        other => return Err(format!("{other:?} isn't on, off or status")),
    }
    Ok(())
}

fn show_command(args: &[String]) -> Result<(), String> {
    let link = super::arg(args, 1)?;
    app_links::parse(link)?;
    open_in_app(link)
}

/// Give `link` to the running app, or start the app with it.
fn open_in_app(link: &str) -> Result<(), String> {
    let folder = handoff::dir().ok_or("This system has no config folder.")?;
    if handoff::send(&folder, link).map_err(|e| format!("Couldn't reach Quire: {e}"))? {
        return Ok(());
    }
    start_app(link)
}

#[expect(clippy::disallowed_methods, reason = "Quire's own app, next to this program, when the person asked to see a note in it")]
fn start_app(link: &str) -> Result<(), String> {
    let app = app_program()?;
    let mut command = Command::new(&app);
    command.arg(link).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    outlive_this_process(&mut command);
    command.spawn().map(drop).map_err(|e| format!("Couldn't start {}: {e}", app.display()))
}

/// The app next to this program. An `AppImage` is started again as a whole:
/// its files are gone once this program ends.
fn app_program() -> Result<PathBuf, String> {
    if let Some(image) = std::env::var_os("APPIMAGE") {
        return Ok(image.into());
    }
    let here = std::env::current_exe().map_err(|e| format!("Quire can't find its own program: {e}"))?;
    Ok(here.with_file_name(format!("quire{}", std::env::consts::EXE_SUFFIX)))
}

/// A browser ends the program it started, and what belongs to it.
#[cfg(unix)]
fn outlive_this_process(command: &mut Command) {
    std::os::unix::process::CommandExt::process_group(command, 0);
}

#[cfg(windows)]
fn outlive_this_process(command: &mut Command) {
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    std::os::windows::process::CommandExt::creation_flags(command, CREATE_BREAKAWAY_FROM_JOB);
}

fn open_note(vault: &KnownVault, path: &NotePath) -> Result<(), String> {
    let link = app_links::note_link(Some(&vault.id), path);
    app_links::parse(&link)?;
    open_in_app(&link)
}

/// Serve the browser that started this program. `is_ours`: for Quire's own extension.
pub(crate) fn answer_browser(is_ours: bool) -> Result<(), String> {
    let (input, mut output) = (std::io::stdin().lock(), std::io::stdout().lock());
    let served = if is_ours {
        let last_vault = quire_app::Settings::load().last_vault;
        let vaults = known_vaults::file().map_or_default(|f| known_vaults::list(&f, last_vault.as_deref().map(Path::new)));
        clip::serve(&clip::Host { vaults, fetch: FetchOptions::default(), open: &open_note }, input, output)
    } else {
        clip::refuse(&mut output, "not_allowed", "This extension isn't Quire's own, so Quire doesn't answer it.")
    };
    served.map_err(|e| format!("the browser: {e}"))
}
