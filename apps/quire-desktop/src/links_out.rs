// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Every request to open a link with the system passes here.
//!
//! Once a frame (`QuireApp::ui`): the preview's links, a PDF's, a canvas card's. Only
//! web and mail addresses go out ([`quire_app::outside_links::may_open`]);
//! files and folders Quire itself chose (the vault folder, a theme folder,
//! an attachment in the system viewer) go out through [`open_own`]. Any
//! other link is not opened, and a notice says so.

use quire_app::outside_links::may_open;

/// Where this frame's own file and folder links are kept.
fn own_id() -> egui::Id {
    egui::Id::unique("quire-own-links")
}

/// Open a file or folder Quire chose (not a link from a note) with the system.
pub(crate) fn open_own(ctx: &egui::Context, url: String) {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<String>>(own_id()).push(url.clone()));
    ctx.open_url(egui::OpenUrl::new_tab(url));
}

/// Drop this frame's requests to open a link that is neither a web or
/// mail address nor one of Quire's own: the links dropped.
pub(crate) fn filter(ctx: &egui::Context) -> Vec<String> {
    let own: Vec<String> = ctx.data_mut(|d| d.remove_temp::<Vec<String>>(own_id())).unwrap_or_default();
    ctx.output_mut(|o| keep_openable(&mut o.commands, &own))
}

/// [`filter`] on a frame's commands.
fn keep_openable(commands: &mut Vec<egui::OutputCommand>, own: &[String]) -> Vec<String> {
    let mut refused = Vec::new();
    commands.retain(|c| match c {
        egui::OutputCommand::OpenUrl(u) if !own.contains(&u.url) && !may_open(&u.url) => {
            refused.push(u.url.clone());
            false
        }
        _ => true,
    });
    refused
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A note's `file:` or `smb:` link is not opened; a web link and Quire's
    /// own folder are.
    #[test]
    fn only_web_mail_and_own_links_reach_the_system() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx();
            for u in ["https://example.org", "file:///C:/Windows/System32/calc.exe", "smb://evil/share", "mailto:a@b.example"] {
                ctx.open_url(egui::OpenUrl::new_tab(u));
            }
            open_own(ctx, "file:///home/me/Vault".into());
            assert_eq!(filter(ctx), ["file:///C:/Windows/System32/calc.exe", "smb://evil/share"]);
        });
        out.textures_delta.clear();
        let opened: Vec<&str> = out
            .platform_output
            .commands
            .iter()
            .filter_map(|c| match c {
                egui::OutputCommand::OpenUrl(u) => Some(u.url.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(opened, ["https://example.org", "mailto:a@b.example", "file:///home/me/Vault"]);
        // The own list lasts one frame: the same folder from a note is refused next time.
        let mut cmds = vec![egui::OutputCommand::OpenUrl(egui::OpenUrl::new_tab("file:///home/me/Vault"))];
        assert_eq!(keep_openable(&mut cmds, &[]), ["file:///home/me/Vault"]);
        assert!(cmds.is_empty());
    }
}
