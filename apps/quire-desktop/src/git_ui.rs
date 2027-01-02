// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Git tab of the right panel (`docs/design/0.9.md` §F.5): the working tree, commit,
//! pull and push, the vault's git settings, and the git history of the
//! open note next to Quire's own version history; and the confirmation for
//! trusting a repository, without which Quire runs no git in it.

use egui::{RichText, Stroke, Ui};
use quire_app::git::{self, GitPrefs, LogEntry};
use quire_app::vault::NotePath;
use quire_app::{Command, Workspace};

use crate::design::parts::section_title;
use crate::design::tokens::{font, inset, radius, space, stroke};
use crate::overlays::{OverlayResult, OverlayView};
use crate::panels::PanelOut;
use crate::registry::FeatureUi;
use crate::theme::Palette;

/// UI state of the Git tab.
#[derive(Default)]
pub(crate) struct GitUi {
    /// The note whose history was asked for.
    log_for: Option<NotePath>,
    /// The commit whose change is shown.
    open: Option<String>,
    show_files: bool,
    /// Settings being edited (saved when they change).
    prefs: Option<GitPrefs>,
}

/// Offered for a vault in a git repository, trusted or not (an untrusted
/// one shows why git is off and how to trust it).
pub(crate) const fn available(ws: &Workspace) -> bool {
    ws.features.git.found.is_some()
}

pub(crate) fn label(ws: &Workspace) -> String {
    match ws.features.git.status.as_ref().map(|s| s.changed.len()) {
        Some(n) if n > 0 => format!("Git · {n}"),
        _ => "Git".into(),
    }
}

fn section(ui: &mut Ui, pal: &Palette, title: &str) {
    section_title(ui, title, pal);
}

pub(crate) fn show(ui: &mut Ui, ws: &mut Workspace, st: &mut FeatureUi, pal: &Palette) -> PanelOut {
    let st = &mut st.git;
    let mut out = PanelOut::default();
    let g = &ws.features.git;
    if git::untrusted(ws) {
        ui.add(egui::Label::new(RichText::new(git::NOT_TRUSTED).color(pal.muted)).wrap());
        ui.add_space(space::SNUG);
        if ui.button("Trust this repository…").clicked() {
            out.run = Some(Command::GitTrust);
        }
        return out;
    }
    if !g.repo {
        ui.label(RichText::new(g.unavailable.clone().unwrap_or_else(|| "This vault isn't in a git repository.".into())).color(pal.muted));
        return out;
    }
    egui::ScrollArea::vertical().id_salt("quire-git").auto_shrink([false, false]).show(ui, |ui| {
        let g = &ws.features.git;
        if let Some(s) = &g.status {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&s.branch).strong().color(pal.strong));
                if let Some(u) = &s.upstream {
                    ui.label(RichText::new(format!("→ {u}")).size(font::SMALL).color(pal.muted));
                }
                if s.ahead > 0 {
                    ui.label(RichText::new(format!("↑{}", s.ahead)).size(font::SMALL).color(pal.muted)).on_hover_text("Commits to push");
                }
                if s.behind > 0 {
                    ui.label(RichText::new(format!("↓{}", s.behind)).size(font::SMALL).color(pal.muted)).on_hover_text("Commits to pull");
                }
            });
            let n = s.changed.len();
            let summary =
                if n == 0 { "Nothing to commit".to_string() } else { format!("{n} changed file{}", if n == 1 { "" } else { "s" }) };
            if n == 0 {
                ui.label(RichText::new(summary).size(font::SMALL).color(pal.muted));
            } else if ui.link(RichText::new(summary).size(font::SMALL)).on_hover_text("Show the files").clicked() {
                st.show_files = !st.show_files;
            }
            if st.show_files {
                for f in s.changed.iter().take(200) {
                    ui.label(RichText::new(f).size(font::CAPTION).color(pal.muted));
                }
            }
        }
        for b in &g.busy {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(font::SMALL));
                ui.label(RichText::new(*b).size(font::SMALL).color(pal.muted));
            });
        }
        if let Some((msg, err)) = &g.last {
            ui.add(egui::Label::new(RichText::new(msg).size(font::SMALL).color(if *err { pal.danger } else { pal.muted })).wrap());
        }
        let can_remote = git::can_pull_push(ws);
        ui.horizontal_wrapped(|ui| {
            let changed = ws.features.git.status.as_ref().is_some_and(|s| !s.changed.is_empty());
            if ui.add_enabled(changed, egui::Button::new("Commit now")).clicked() {
                out.run = Some(Command::GitCommitNow);
            }
            let why = if can_remote { "" } else { git::SYNC_ON };
            if ui.add_enabled(can_remote, egui::Button::new("Pull")).on_disabled_hover_text(why).clicked() {
                out.run = Some(Command::GitPull);
            }
            if ui.add_enabled(can_remote, egui::Button::new("Push")).on_disabled_hover_text(why).clicked() {
                out.run = Some(Command::GitPush);
            }
        });
        if !can_remote {
            ui.label(RichText::new("Pull and push are off while Quire Sync is on.").size(font::CAPTION).color(pal.muted));
        }

        settings(ui, ws, st, pal);
        history(ui, ws, st, pal);
    });
    out
}

fn settings(ui: &mut Ui, ws: &mut Workspace, st: &mut GitUi, pal: &Palette) {
    section(ui, pal, "Settings for this vault");
    let current = ws.features.git.prefs.clone();
    let p = st.prefs.get_or_insert_with(|| current.clone());
    let mut changed = false;
    changed |= ui
        .checkbox(&mut p.auto_commit, "Commit by itself")
        .on_hover_text("When notes have changed and you've stopped typing for a while")
        .changed();
    ui.add_enabled_ui(p.auto_commit, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("after").size(font::SMALL));
            let mut mins = (p.commit_after_idle_s / 60).max(1);
            if ui.add(egui::DragValue::new(&mut mins).range(1..=1440).suffix(" min")).changed() {
                p.commit_after_idle_s = mins * 60;
                changed = true;
            }
            ui.label(RichText::new("without edits").size(font::SMALL));
        });
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("Message").size(font::SMALL));
        let r = ui.add(egui::TextEdit::singleline(&mut p.message).desired_width(160.0)).on_hover_text("{{count}} is the number of files");
        changed |= r.lost_focus() && p.message != current.message;
    });
    let sync = ws.sync.config.is_some();
    ui.add_enabled_ui(!sync, |ui| {
        changed |= ui.checkbox(&mut p.pull_on_start, "Pull when the vault opens").changed();
        changed |= ui.checkbox(&mut p.push_after_commit, "Push after each commit").changed();
    });
    if changed && *p != current {
        let p = p.clone();
        if let Err(e) = git::set_prefs(ws, &p) {
            ws.notify(quire_app::NoticeLevel::Error, format!("Couldn't save the git settings: {e}"));
        }
        st.prefs = None;
    }
    if !git::gitignore_ok(ws) {
        ui.add_space(space::TIGHT);
        ui.label(
            RichText::new("Quire's caches and history (.quire/) don't belong in git, but its vault settings (.quire/shared/) do.")
                .size(font::CAPTION)
                .color(pal.muted),
        );
        if ui.small_button("Add that to .gitignore").clicked()
            && let Err(e) = git::add_gitignore(ws)
        {
            ws.notify(quire_app::NoticeLevel::Error, format!("Couldn't write .gitignore: {e}"));
        }
    }
    ui.add_space(space::SNUG);
    if ui
        .small_button("Stop trusting this repository")
        .on_hover_text("Quire then runs no git here, on this computer, until you trust it again")
        .clicked()
        && let Err(e) = git::untrust(ws)
    {
        ws.notify(quire_app::NoticeLevel::Error, format!("Couldn't stop trusting the repository: {e}"));
    }
}

/// The open note's git history (the Git tab and Version history → Git).
pub(crate) fn history(ui: &mut Ui, ws: &mut Workspace, st: &mut GitUi, pal: &Palette) {
    let Some(path) = ws.active_doc().and_then(|d| d.path.clone()) else { return };
    section(ui, pal, &format!("Git history of {}", path.stem()));
    if st.log_for.as_ref() != Some(&path) {
        st.log_for = Some(path.clone());
        st.open = None;
        git::request_log(ws, &path);
    }
    let log = ws.features.git.log.clone();
    let entries: Vec<LogEntry> = match log {
        Some((p, Ok(e))) if p == path => e,
        Some((p, Err(e))) if p == path => {
            ui.label(RichText::new(e).size(font::SMALL).color(pal.danger));
            return;
        }
        _ => {
            ui.label(RichText::new("Reading…").size(font::SMALL).color(pal.muted));
            return;
        }
    };
    if entries.is_empty() {
        ui.label(RichText::new("Not committed yet.").size(font::SMALL).color(pal.muted));
    }
    if ui.small_button("Refresh").clicked() {
        git::request_log(ws, &path);
    }
    for e in &entries {
        let open = st.open.as_deref() == Some(e.hash.as_str());
        let when = quire_app::local_time_fmt(e.at * 1000);
        let r = ui
            .horizontal_wrapped(|ui| {
                let r = ui.selectable_label(open, RichText::new(&e.subject).size(font::SMALL));
                ui.label(RichText::new(format!("{} · {} · {}", e.short, when, e.author)).size(font::CAPTION).color(pal.muted));
                r
            })
            .inner;
        if r.clicked() {
            if open {
                st.open = None;
            } else {
                st.open = Some(e.hash.clone());
                git::request_show(ws, e);
            }
        }
        if open {
            diff_view(ui, ws, &e.hash, pal);
        }
    }
}

fn diff_view(ui: &mut Ui, ws: &Workspace, hash: &str, pal: &Palette) {
    match &ws.features.git.shown {
        Some((h, Ok(diff))) if h == hash => {
            egui::Frame::NONE.fill(pal.code_bg).corner_radius(radius::CONTROL).inner_margin(inset::CARD).show(ui, |ui| {
                egui::ScrollArea::both().id_salt(("quire-git-diff", hash)).max_height(320.0).show(ui, |ui| {
                    for line in diff.lines().skip_while(|l| !l.starts_with("@@")).take(2000) {
                        let color = if line.starts_with('+') {
                            pal.added
                        } else if line.starts_with('-') {
                            pal.danger
                        } else if line.starts_with("@@") {
                            pal.muted
                        } else {
                            pal.text
                        };
                        ui.label(RichText::new(line).monospace().size(font::CAPTION).color(color));
                    }
                });
            });
        }
        Some((h, Err(e))) if h == hash => {
            ui.label(RichText::new(e).size(font::SMALL).color(pal.danger));
        }
        _ => {
            ui.label(RichText::new("Reading…").size(font::SMALL).color(pal.muted));
        }
    }
}

/// "Trust this git repository?": what trusting means, and what the vault's
/// own settings (which travel with it) will then make Quire do by itself.
pub(crate) struct TrustDialog {
    root: String,
    /// The git folder and common folder, when outside `root`.
    outside: Vec<String>,
    automatic: Vec<&'static str>,
    error: Option<String>,
}

impl TrustDialog {
    pub(crate) fn make(ws: &mut Workspace) -> Box<dyn OverlayView> {
        let g = &ws.features.git;
        Box::new(Self {
            root: g.found.as_ref().map_or_default(|f| f.root().display().to_string()),
            outside: g.found.as_ref().map_or_default(|f| f.outside_root().iter().map(|p| p.display().to_string()).collect()),
            automatic: g.prefs.automatic(),
            error: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn sample(automatic: bool, error: bool, outside: bool) -> Self {
        Self {
            root: "/home/someone/Documents/A rather long folder name/Notes".into(),
            outside: if outside {
                vec!["/home/someone/Projects/work/.git/worktrees/Notes".into(), "/home/someone/Projects/work/.git".into()]
            } else {
                Vec::new()
            },
            automatic: if automatic { vec!["commit by itself", "pull when the vault opens", "push after each commit"] } else { Vec::new() },
            error: error.then(|| "Couldn't write /home/someone/.config/quire/git-trust.toml: permission denied".into()),
        }
    }
}

impl OverlayView for TrustDialog {
    fn show(&mut self, ctx: &egui::Context, ws: &mut Workspace, pal: &Palette) -> OverlayResult {
        let mut res = OverlayResult::default();
        crate::design::parts::dialog(ctx, "quire-git-trust", pal).show(ctx, |ui| {
            let w = 520.0_f32.min(ctx.content_rect().width() - 48.0);
            ui.set_width(w);
            ui.set_max_width(w);
            ui.label(RichText::new("Trust this git repository?").size(font::HEADING).strong().color(pal.strong));
            ui.add_space(space::TIGHT);
            ui.add(egui::Label::new(RichText::new(&self.root).monospace().size(font::SMALL).color(pal.muted)).wrap());
            if !self.outside.is_empty() {
                ui.add_space(space::BASE);
                egui::Frame::NONE.fill(pal.warn.gamma_multiply(0.12)).stroke(Stroke::new(stroke::HAIRLINE, pal.warn)).corner_radius(radius::CARD).inner_margin(inset::CARD).show(
                    ui,
                    |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "This folder uses the git repository at the path below, outside it. Trusting lets Quire commit, pull and push in that repository, with its settings and hooks.",
                                )
                                .color(pal.text),
                            )
                            .wrap(),
                        );
                        for p in &self.outside {
                            ui.add(egui::Label::new(RichText::new(p).monospace().size(font::SMALL).color(pal.strong)).wrap());
                        }
                    },
                );
            }
            ui.add_space(space::BASE);
            ui.add(egui::Label::new(RichText::new(git::TRUST_WARNING).color(pal.text)).wrap());
            if !self.automatic.is_empty() {
                ui.add_space(space::BASE);
                egui::Frame::NONE.fill(pal.warn.gamma_multiply(0.12)).stroke(Stroke::new(stroke::HAIRLINE, pal.warn)).corner_radius(radius::CARD).inner_margin(inset::CARD).show(
                    ui,
                    |ui| {
                        ui.set_width(ui.available_width());
                        let text = format!(
                            "This vault's own settings, which travel with it, tell Quire to {}. Once you trust the repository, Quire does that without asking (pulling starts the next time the vault opens). You can turn these off in the Git tab first.",
                            self.automatic.join(", ")
                        );
                        ui.add(egui::Label::new(RichText::new(text).color(pal.text)).wrap());
                    },
                );
            }
            ui.add_space(space::SNUG);
            ui.add(
                egui::Label::new(
                    RichText::new("Trust is kept on this computer only. You can take it back in the Git tab.").size(font::SMALL).color(pal.muted),
                )
                .wrap(),
            );
            if let Some(e) = &self.error {
                ui.add_space(space::TIGHT);
                ui.add(egui::Label::new(RichText::new(e).size(font::SMALL).color(pal.danger)).wrap());
            }
            ui.add_space(space::ROOMY);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    res.close = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(RichText::new("Trust").strong()).clicked() {
                        match git::trust(ws) {
                            Ok(()) => res.close = true,
                            Err(e) => self.error = Some(e),
                        }
                    }
                });
            });
        });
        res
    }
}
