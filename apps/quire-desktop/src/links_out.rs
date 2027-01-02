// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_app::outside_links::{file_url, openable, refused_notice};

fn own_id() -> egui::Id {
    egui::Id::unique("quire-own-links")
}

fn failed_id() -> egui::Id {
    egui::Id::unique("quire-own-links-failed")
}

pub(crate) fn open_own_path(ctx: &egui::Context, path: &std::path::Path) {
    match file_url(path) {
        Some(url) => open_own(ctx, url),
        None => ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Vec<String>>(failed_id()).push(format!("Couldn't open {}: it isn't a full path.", path.display()));
        }),
    }
}

fn open_own(ctx: &egui::Context, url: String) {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<String>>(own_id()).push(url.clone()));
    ctx.open_url(egui::OpenUrl::new_tab(url));
}

pub(crate) fn filter(ctx: &egui::Context) -> Vec<String> {
    let own: Vec<String> = ctx.data_mut(|d| d.remove_temp::<Vec<String>>(own_id())).unwrap_or_default();
    let mut notices: Vec<String> = ctx.data_mut(|d| d.remove_temp::<Vec<String>>(failed_id())).unwrap_or_default();
    notices.extend(ctx.output_mut(|o| keep_openable(&mut o.commands, &own)).iter().map(|u| refused_notice(u)));
    notices
}

fn keep_openable(commands: &mut Vec<egui::OutputCommand>, own: &[String]) -> Vec<String> {
    let mut refused = Vec::new();
    commands.retain_mut(|c| match c {
        egui::OutputCommand::OpenUrl(u) if !own.contains(&u.url) => {
            if let Some(parsed) = openable(&u.url) {
                u.url = parsed;
                true
            } else {
                refused.push(u.url.clone());
                false
            }
        }
        _ => true,
    });
    refused
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_mail_and_own_links_reach_the_system() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx();
            for u in [
                "https://example.org",
                "file:///C:/Windows/System32/calc.exe",
                "smb://evil/share",
                "mailto:a@b.example",
                "ht\u{a0}tps://x.org",
            ] {
                ctx.open_url(egui::OpenUrl::new_tab(u));
            }
            open_own(ctx, "file:///home/me/Vault".into());
            open_own_path(ctx, std::path::Path::new("relative/folder"));
            let want: Vec<String> = ["file:///C:/Windows/System32/calc.exe", "smb://evil/share", "ht\u{a0}tps://x.org"]
                .iter()
                .map(|u| refused_notice(u))
                .collect();
            let notices = filter(ctx);
            assert_eq!(notices[0], "Couldn't open relative/folder: it isn't a full path.");
            assert_eq!(notices[1..], want[..]);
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
        assert_eq!(opened, ["https://example.org/", "mailto:a@b.example", "file:///home/me/Vault"]);
        let mut cmds = vec![egui::OutputCommand::OpenUrl(egui::OpenUrl::new_tab("file:///home/me/Vault"))];
        assert_eq!(keep_openable(&mut cmds, &[]), ["file:///home/me/Vault"]);
        assert!(cmds.is_empty(), "{cmds:?}");
    }
}
