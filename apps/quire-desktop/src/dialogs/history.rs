// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use crossbeam_channel::Receiver;
use egui::RichText;
use quire_app::history_ops::{DiffKind, diff, diff_stats};
use quire_app::vault::Snapshot;
use quire_app::{Command, Workspace};
use quire_base::dates;

use super::{modal, modal_body_height, modal_width};
use crate::design::tokens::{font, radius, space};
use crate::theme::Palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum HistoryView {
    #[default]
    Local,
    AllDevices,
    Git,
}

pub(crate) struct HistoryState {
    snapshots: Vec<Snapshot>,
    selected: usize,
    loaded: Option<(usize, String)>,
    provenance: std::collections::HashMap<usize, Option<quire_app::agent::Provenance>>,
    view: HistoryView,
    git: crate::git_ui::GitUi,
    sync_rx: Option<Receiver<Result<Vec<quire_app::vault_sync::SyncVersion>, String>>>,
    sync: Option<Result<Vec<quire_app::vault_sync::SyncVersion>, String>>,
    sync_selected: usize,
    diffed: Option<Diffed>,
}

struct Diffed {
    key: u64,
    lines: Vec<quire_app::history_ops::DiffLine>,
    stats: (usize, usize),
}

impl HistoryState {
    #[cfg(test)]
    pub(crate) fn all_devices(ws: &Workspace, versions: Result<Vec<quire_app::vault_sync::SyncVersion>, String>) -> Self {
        Self { view: HistoryView::AllDevices, sync: Some(versions), ..Self::new(ws) }
    }

    pub(crate) fn new(ws: &Workspace) -> Self {
        let snapshots = ws.note_history();
        let current = ws.active_doc().map(|d| d.text().to_string());
        let same = snapshots.first().and_then(|s| ws.snapshot_text(s)) == current;
        let selected = usize::from(same && snapshots.len() > 1);
        Self {
            snapshots,
            selected,
            loaded: None,
            provenance: std::collections::HashMap::new(),
            view: HistoryView::Local,
            git: crate::git_ui::GitUi::default(),
            sync_rx: None,
            sync: None,
            sync_selected: 0,
            diffed: None,
        }
    }
}

pub(crate) fn history(ctx: &egui::Context, st: &mut HistoryState, ws: &mut Workspace, pal: &Palette) -> (bool, Option<Command>) {
    let mut close = false;
    let mut restore = None;
    let mut restore_sync: Option<(String, String)> = None;
    let current = ws.active_doc().map_or_default(|d| d.text().to_string());
    let title = ws.active_doc().map_or_default(quire_app::Document::title);
    let syncing = ws.sync.config.is_some();
    if let Some(rx) = &st.sync_rx {
        match rx.try_recv() {
            Ok(r) => {
                st.sync = Some(r.map(|mut v| {
                    v.reverse();
                    v
                }));
                st.sync_rx = None;
            }
            Err(_) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
        }
    }
    if st.view == HistoryView::AllDevices
        && st.sync.is_none()
        && st.sync_rx.is_none()
        && let Some(p) = ws.active_doc().and_then(|d| d.path.clone())
    {
        st.sync_rx = ws.fetch_sync_history(&p);
    }
    if st.loaded.as_ref().is_none_or(|(i, _)| *i != st.selected)
        && let Some(s) = st.snapshots.get(st.selected)
    {
        st.loaded = ws.snapshot_text(s).map(|t| (st.selected, t));
    }
    let when = |ms: i64, fmt: &str| dates::fmt_local_ms(ms, fmt).unwrap_or_default();
    let shown: Option<String> = if st.view == HistoryView::AllDevices {
        match &st.sync {
            Some(Ok(v)) => v.get(st.sync_selected).filter(|x| !x.deleted).map(|x| x.text.clone()),
            _ => None,
        }
    } else if st.view == HistoryView::Local {
        st.loaded.as_ref().map(|(_, t)| t.clone())
    } else {
        None
    };
    let git_repo = ws.features.git.repo;
    let mut run: Option<Command> = None;
    modal(ctx, "quire-history", pal).show(ctx, |ui| {
        let w = modal_width(ctx, 820.0);
        let body_h = modal_body_height(ctx, 440.0, 200.0);
        ui.set_width(w);
        ui.set_max_width(w);
        ui.horizontal(|ui| {
            ui.heading(format!("Version history · {title}"));
            if syncing || git_repo {
                ui.add_space(space::ROOMY);
                ui.selectable_value(&mut st.view, HistoryView::Local, "This device");
                if syncing {
                    ui.selectable_value(&mut st.view, HistoryView::AllDevices, "All devices");
                }
                if git_repo {
                    ui.selectable_value(&mut st.view, HistoryView::Git, "Git");
                }
            }
        });
        let note = match st.view {
            HistoryView::AllDevices => {
                "Every version Quire Sync holds, from every device, including ones that lost a race. Restoring is undoable."
            }
            HistoryView::Local => "Saved automatically in the vault's .quire folder. Restoring is undoable.",
            HistoryView::Git => "The commits that changed this note.",
        };
        ui.label(RichText::new(note).size(font::SMALL).color(pal.muted));
        ui.separator();
        if st.view == HistoryView::Git {
            egui::ScrollArea::vertical().id_salt("hist-git").max_height(body_h).auto_shrink([false, false]).show(ui, |ui| {
                crate::git_ui::history(ui, ws, &mut st.git, pal);
            });
            ui.separator();
            if ui.button("Close").clicked() {
                close = true;
            }
            return;
        }
        if st.view == HistoryView::Local && st.snapshots.is_empty() {
            ui.label(RichText::new("No earlier versions yet. Versions are kept as you edit and save.").color(pal.muted));
        }
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), body_h), egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.set_height(body_h);
            ui.vertical(|ui| {
                ui.set_width(200.0);
                egui::ScrollArea::vertical().id_salt("hist-list").max_height(body_h).show(ui, |ui| {
                    if st.view == HistoryView::AllDevices {
                        match &st.sync {
                            None => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(RichText::new("Fetching…").color(pal.muted));
                                });
                            }
                            Some(Err(e)) => {
                                ui.label(RichText::new(e).color(pal.danger).size(font::SMALL));
                            }
                            Some(Ok(v)) if v.is_empty() => {
                                ui.label(RichText::new("This note hasn't synced yet.").color(pal.muted));
                            }
                            Some(Ok(v)) => {
                                for (i, x) in v.iter().enumerate() {
                                    let date = if x.at > 0 { when(x.at, "%b %-d · %H:%M:%S") } else { "Earlier".to_string() };
                                    let device = if x.deleted { format!("{} · deleted", x.device) } else { x.device.clone() };
                                    let r = crate::design::parts::row(ui, &date, i == st.sync_selected, 40.0, pal, |painter, rect| {
                                        let left = rect.left() + 8.0;
                                        painter.text(
                                            egui::pos2(left, rect.top() + 12.0),
                                            egui::Align2::LEFT_CENTER,
                                            &date,
                                            egui::FontId::proportional(font::BODY),
                                            pal.text,
                                        );
                                        painter.text(
                                            egui::pos2(left, rect.top() + 28.0),
                                            egui::Align2::LEFT_CENTER,
                                            &device,
                                            egui::FontId::proportional(font::CAPTION),
                                            pal.muted,
                                        );
                                    });
                                    if r.clicked() {
                                        st.sync_selected = i;
                                    }
                                }
                            }
                        }
                    } else {
                        for (i, s) in st.snapshots.iter().enumerate() {
                            let label = when(s.at_ms, "%b %-d · %H:%M:%S");
                            let prov = st.provenance.entry(i).or_insert_with(|| ws.snapshot_provenance(s));
                            let who = prov.as_ref().map(provenance_words);
                            let r = crate::design::parts::row(
                                ui,
                                &label,
                                i == st.selected,
                                if who.is_some() { 40.0 } else { 26.0 },
                                pal,
                                |painter, rect| {
                                    let left = rect.left() + 8.0;
                                    let y = if who.is_some() { rect.top() + 12.0 } else { rect.center().y };
                                    painter.text(
                                        egui::pos2(left, y),
                                        egui::Align2::LEFT_CENTER,
                                        &label,
                                        egui::FontId::proportional(font::BODY),
                                        pal.text,
                                    );
                                    if let Some(w) = &who {
                                        let mut job = egui::text::LayoutJob::simple_singleline(
                                            w.clone(),
                                            egui::FontId::proportional(font::CAPTION),
                                            pal.muted,
                                        );
                                        job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 16.0);
                                        let galley = painter.layout_job(job);
                                        painter.galley(egui::pos2(left, rect.top() + 28.0 - galley.size().y / 2.0), galley, pal.muted);
                                    }
                                },
                            );
                            if r.clicked() {
                                st.selected = i;
                            }
                        }
                    }
                });
            });
            ui.separator();
            ui.vertical(|ui| {
                if st.view == HistoryView::Local
                    && let Some(Some(p)) = st.provenance.get(&st.selected)
                {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(provenance_words(p)).size(font::SMALL).color(pal.text));
                        if p.actor.kind != quire_app::agent::ActorKind::Human || p.accepted_from.is_some() {
                            if p.trust == quire_app::agent::Trust::Untrusted {
                                ui.label(RichText::new("· based on untrusted content").size(font::SMALL).color(pal.danger));
                            }
                            if ui.small_button("Agent activity").on_hover_text("What this agent did, and undo it").clicked() {
                                run = Some(Command::ShowAgentActivity);
                            }
                        }
                    });
                }
                if st.view == HistoryView::AllDevices
                    && let Some(Ok(v)) = &st.sync
                    && v.get(st.sync_selected).is_some_and(|x| x.deleted)
                {
                    ui.label(RichText::new("This version deleted the note.").color(pal.muted));
                }
                if let Some(old) = &shown {
                    let key = {
                        use std::hash::{Hash, Hasher};
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        (old, &current).hash(&mut h);
                        h.finish()
                    };
                    if st.diffed.as_ref().is_none_or(|d| d.key != key) {
                        st.diffed = Some(Diffed { key, lines: diff(old, &current, 3), stats: diff_stats(old, &current) });
                    }
                    let d = st.diffed.as_ref().expect("just set");
                    let (added, removed) = d.stats;
                    ui.label(
                        RichText::new(format!("Changes since this version: +{added} −{removed} lines")).size(font::SMALL).color(pal.muted),
                    );
                    if d.lines.iter().all(|l| l.kind == DiffKind::Same) {
                        ui.label(RichText::new("Identical to the current text.").color(pal.muted));
                    }
                    let font = egui::FontId::monospace(font::SMALL);
                    let row_h = 19.0;
                    egui::ScrollArea::vertical().id_salt("hist-diff").max_height(body_h - 44.0).auto_shrink([false, true]).show_rows(
                        ui,
                        row_h,
                        d.lines.len(),
                        |ui, range| {
                            for l in &d.lines[range] {
                                let (prefix, color, bg) = match l.kind {
                                    DiffKind::Same => (" ", pal.text, egui::Color32::TRANSPARENT),
                                    DiffKind::Added => ("+", pal.text, pal.accent.gamma_multiply(0.18)),
                                    DiffKind::Removed => ("−", pal.text, pal.danger.gamma_multiply(0.18)),
                                    DiffKind::Gap => ("", pal.faint, egui::Color32::TRANSPARENT),
                                };
                                let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h), egui::Sense::hover());
                                let painter = ui.painter_at(rect);
                                painter.rect_filled(rect.shrink2(egui::vec2(0.0, 1.0)), radius::CHIP, bg);
                                painter.text(
                                    egui::pos2(rect.left() + 4.0, rect.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    format!("{prefix} {}", l.text),
                                    font.clone(),
                                    color,
                                );
                            }
                        },
                    );
                    ui.label(
                        RichText::new("+ lines are in your current text, − lines only in this version.")
                            .size(font::CAPTION)
                            .color(pal.muted),
                    );
                }
            });
        });
        ui.separator();
        ui.horizontal(|ui| {
            if ui.add_enabled(shown.is_some(), egui::Button::new("Restore this version")).clicked() {
                if st.view == HistoryView::AllDevices {
                    if let (Some(text), Some(Ok(v))) = (&shown, &st.sync)
                        && let Some(x) = v.get(st.sync_selected)
                    {
                        let what = if x.at > 0 {
                            format!("the version from {} on {}", when(x.at, "%b %-d, %H:%M"), x.device)
                        } else {
                            format!("an earlier version from {}", x.device)
                        };
                        restore_sync = Some((text.clone(), what));
                    }
                } else {
                    restore = st.snapshots.get(st.selected).cloned();
                }
            }
            if ui.button("Close").clicked() {
                close = true;
            }
        });
    });
    if let Some(s) = restore
        && ws.restore_snapshot(&s)
    {
        close = true;
    }
    if let Some((text, what)) = restore_sync
        && ws.restore_text(&text, &what)
    {
        close = true;
    }
    (close || run.is_some(), run)
}

fn provenance_words(p: &quire_app::agent::Provenance) -> String {
    use quire_app::agent::{ActorKind, Op};
    if let Some(from) = &p.accepted_from {
        return format!("You accepted {}'s suggestion", from.label);
    }
    match (p.actor.kind, p.op) {
        (_, Op::Revert) => "An agent's change, undone".into(),
        (ActorKind::Agent, _) => format!("Written by {}", p.actor.label),
        (ActorKind::Import, _) => format!("Imported ({})", p.actor.label),
        (ActorKind::Job, _) => format!("Quire ({})", p.actor.label),
        (ActorKind::Human, _) => "You".into(),
        (ActorKind::Unknown, _) => "Changed outside Quire".into(),
    }
}
