// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `quire://` links and the one window that follows them.

use std::ffi::OsString;
use std::path::PathBuf;

use quire_app::Workspace;
use quire_app::app_links::{self, AppLink, Place, Show};
use quire_app::handoff::{self, Receiver};
use quire_app::known_vaults::{self, KnownVault};
use quire_app::workspace::NoticeLevel;

/// What Quire was started with.
pub(crate) enum StartWith {
    Nothing,
    Path(PathBuf),
    Link(String),
}

impl StartWith {
    pub(crate) fn from_argument(argument: Option<OsString>) -> Self {
        let Some(argument) = argument else { return Self::Nothing };
        match argument.to_str() {
            Some(text) if app_links::is_app_link(text) => Self::Link(text.to_string()),
            // A desktop file's `%u` can pass a file as its address.
            Some(text) if text.starts_with("file://") => app_links::file_from_url(text).map_or(Self::Nothing, Self::Path),
            _ => Self::Path(argument.into()),
        }
    }

    /// Whether this is a link that a Quire already running took.
    pub(crate) fn was_handed_over(&self) -> bool {
        let Self::Link(link) = self else { return false };
        handoff::dir().is_some_and(|folder| handoff::send(&folder, link).unwrap_or(false))
    }
}

/// Links waiting to be followed, and the vaults they may name.
#[derive(Default)]
pub(crate) struct AppLinks {
    receiver: Option<Receiver>,
    waiting: Option<String>,
    remembered_vault: Option<PathBuf>,
}

/// What the window should do for a link, beyond what the workspace did.
pub(crate) enum Follow {
    ShowNote { path: quire_app::vault::NotePath, place: Option<Place> },
    Search(String),
}

impl AppLinks {
    pub(crate) fn starting_with(link: Option<String>) -> Self {
        Self { waiting: link, ..Self::default() }
    }

    /// After the first frame: receive links from now on.
    pub(crate) fn listen(&mut self, ctx: &egui::Context) {
        let Some(folder) = handoff::dir() else { return };
        let ctx = ctx.clone();
        self.receiver = Receiver::start(&folder, move || ctx.request_repaint()).ok().flatten();
    }

    /// A link that just arrived comes to the front.
    pub(crate) fn receive(&mut self, ctx: &egui::Context) {
        if let Some(link) = self.receiver.as_ref().and_then(Receiver::next) {
            self.waiting = Some(link);
            bring_to_front(ctx);
        }
    }

    /// Follow the waiting link, once nothing typed in a dialog could be lost.
    pub(crate) fn follow(&mut self, ws: &mut Workspace, a_dialog_is_open: bool) -> Option<Follow> {
        if a_dialog_is_open {
            return None;
        }
        let link = self.waiting.take()?;
        follow(ws, &link).unwrap_or_else(|problem| {
            ws.notify(NoticeLevel::Warn, problem);
            None
        })
    }

    /// Put the open vault on the list of vaults links and clips may name.
    pub(crate) fn remember_vault(&mut self, ws: &mut Workspace) {
        if ws.vault_root() == self.remembered_vault.as_deref() {
            return;
        }
        self.remembered_vault = ws.vault_root().map(std::path::Path::to_path_buf);
        if let (Some(root), Some(file)) = (&self.remembered_vault, known_vaults::file())
            && let Err(e) = known_vaults::remember(&file, root)
        {
            ws.notify(NoticeLevel::Warn, format!("Links and the web clipper may not find this vault: {e}"));
        }
    }
}

fn bring_to_front(ctx: &egui::Context) {
    for command in [egui::ViewportCommand::Minimized(false), egui::ViewportCommand::Visible(true), egui::ViewportCommand::Focus] {
        ctx.send_viewport_cmd(command);
    }
}

fn follow(ws: &mut Workspace, link: &str) -> Result<Option<Follow>, String> {
    let AppLink { vault, show } = app_links::parse(link)?;
    if let Some(wanted) = vault {
        switch_vault(ws, &wanted)?;
    }
    Ok(Some(match show {
        Show::Note { path, place } => Follow::ShowNote { path: ws.linked_note(&path)?, place },
        Show::Search(words) => Follow::Search(words),
    }))
}

fn switch_vault(ws: &mut Workspace, wanted: &str) -> Result<(), String> {
    if ws.vault_root().is_some_and(|open| known_vaults::find(&[KnownVault::new(open)], wanted).is_some()) {
        return Ok(());
    }
    let known = known_vaults::file().map_or_default(|f| known_vaults::list(&f, ws.settings.last_vault.as_deref()));
    let vault = known_vaults::find(&known, wanted)
        .ok_or_else(|| format!("This link is for the vault \u{201c}{wanted}\u{201d}, which hasn't been opened on this computer."))?;
    ws.open_vault(&vault.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_argument_is_a_link_a_file_or_a_folder() {
        let start = |s: &str| StartWith::from_argument(Some(s.into()));
        assert!(matches!(start("quire://note/a.md"), StartWith::Link(l) if l == "quire://note/a.md"));
        assert!(matches!(start("/home/me/Notes"), StartWith::Path(p) if p == std::path::Path::new("/home/me/Notes")));
        #[cfg(unix)]
        assert!(matches!(start("file:///home/me/A%20b.md"), StartWith::Path(p) if p == std::path::Path::new("/home/me/A b.md")));
        assert!(!start("/home/me/Notes").was_handed_over());
    }

    #[test]
    fn a_link_waits_for_an_open_dialog_then_shows_the_note() {
        let dir = std::env::temp_dir().join(format!("quire-app-links-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Plan.md"), "# Plan\n\n## Next\n").unwrap();
        let mut ws = Workspace::new(quire_app::Settings::default());
        ws.open_vault(&dir).unwrap();
        let mut links = AppLinks::starting_with(Some("quire://note/Plan.md#Next".into()));
        assert!(links.follow(&mut ws, true).is_none());
        let shown = links.follow(&mut ws, false);
        assert!(
            matches!(shown, Some(Follow::ShowNote { path, place: Some(Place::Section(s)) }) if path.as_str() == "Plan.md" && s == "Next")
        );
        assert!(links.follow(&mut ws, false).is_none(), "once");
        assert!(follow(&mut ws, "quire://note/Gone.md").is_err());
        assert!(!dir.join("Gone.md").exists());
        assert!(follow(&mut ws, "quire://note/Plan.md?vault=no-such-vault-here").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
