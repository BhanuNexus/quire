// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Hunk review in the editor (`docs/design/0.9.md` §7.3): the widget under each
//! suggested change, the bar under a note's title when suggestions wait,
//! and the review banner above the note (`registry::EDITOR_BANNERS`).
//!
//! The lines a hunk replaces are tinted and struck through by the editor
//! (decorations from `quire_app::agent_state`); this file draws what goes
//! under them: the agent's lines, **✓ Accept · × Reject · Edit**, the
//! conflict warning, and the inline editor.

use egui::{Align, Color32, Key, KeyboardShortcut, Layout, Modifiers, RichText, Stroke};
use quire_app::Workspace;
use quire_app::agent::{ChangeOp, Proposal};
use quire_app::agent_state::review::{HunkAct, ReviewSession, decode, display_lines, encode};
use quire_app::agent_state::{TITLE_WIDGET, inbox};
use quire_app::decor::{ActionId, WidgetId};
use quire_app::{Command, Owner};
use quire_base::dates::{self, Strftime};

use crate::design::tokens::{font, inset, radius, space, stroke};
use crate::panels::PanelOut;
use crate::theme::Palette;

/// Proposed text: the theme's `added` colour.
pub(crate) const fn added(pal: &Palette) -> Color32 {
    pal.added
}

fn added_bg(pal: &Palette) -> Color32 {
    added(pal).gamma_multiply(if pal.dark { 0.16 } else { 0.10 })
}

fn conflict_bg(pal: &Palette) -> Color32 {
    pal.warn.gamma_multiply(if pal.dark { 0.18 } else { 0.12 })
}

fn act(gen_: u64, k: usize, a: HunkAct) -> ActionId {
    ActionId { owner: Owner::Agent, id: encode(gen_, k, a) }
}

/// A small text button with a hover hint (and its keys).
fn tool_button(ui: &mut egui::Ui, label: &str, color: Color32, hint: &str) -> bool {
    ui.add(egui::Button::new(RichText::new(label).size(font::SMALL).color(color)).corner_radius(radius::CHIP)).on_hover_text(hint).clicked()
}

/// Draw the review widget `id` under a line. Returns its height and a clicked action.
pub(crate) fn paint_widget(ui: &mut egui::Ui, ws: &Workspace, id: WidgetId, pal: &Palette) -> (f32, Option<ActionId>) {
    if id.id & 0xFFFF_0000 == TITLE_WIDGET && id.id >> 32 == 0 {
        return title_bar(ui, ws, id.id, pal);
    }
    let Some((gen_, k, _)) = decode(id.id) else { return (0.0, None) };
    let Some(r) = ws.features.agent.review.as_ref() else { return (0.0, None) };
    if r.hunk_for(gen_, k).is_none() {
        return (0.0, None);
    }
    hunk_widget(ui, ws, r, gen_, k, pal)
}

/// The bar under a note's first line: an agent suggested changes here.
fn title_bar(ui: &mut egui::Ui, ws: &Workspace, id: u64, pal: &Palette) -> (f32, Option<ActionId>) {
    let i = usize::try_from(id & 0xFFFF).unwrap_or(usize::MAX);
    let Some(p) = ws.features.agent.inbox.pending.get(i) else { return (0.0, None) };
    let mut clicked = None;
    let r = egui::Frame::NONE
        .fill(added_bg(pal))
        .corner_radius(radius::CONTROL)
        .inner_margin(inset::TOOLBAR)
        .outer_margin(egui::Margin { top: 4, bottom: 6, ..egui::Margin::ZERO })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("{} suggested changes to this note", who(p))).color(pal.text).size(font::BODY));
                ui.label(RichText::new(format!("· {}", p.title)).color(pal.muted).size(font::BODY));
                if ui.button(RichText::new("Review").size(font::SMALL)).on_hover_text("Show the changes here, one by one").clicked() {
                    clicked = Some(ActionId { owner: Owner::Agent, id });
                }
            });
        })
        .response;
    (r.rect.height() + 10.0, clicked)
}

/// One hunk: the agent's lines and the toolbar (or the inline editor).
fn hunk_widget(ui: &mut egui::Ui, ws: &Workspace, r: &ReviewSession, gen_: u64, k: usize, pal: &Palette) -> (f32, Option<ActionId>) {
    let Some(h) = r.hunks.get(k) else { return (0.0, None) };
    let current = r.current == k;
    let editing = r.editing == Some(k);
    let size = (ws.settings.font_size * 0.92).clamp(11.0, 22.0);
    let mut clicked = None;
    let stripe = if h.conflict { pal.warn } else { added(pal) };
    let frame = egui::Frame::NONE
        .fill(if h.conflict { conflict_bg(pal) } else { added_bg(pal) })
        .stroke(if current { Stroke::new(stroke::REGULAR, stripe) } else { Stroke::new(stroke::HAIRLINE, stripe.gamma_multiply(0.35)) })
        .corner_radius(radius::CHIP)
        .inner_margin(egui::Margin { left: 10, right: 8, top: 5, bottom: 5 })
        .outer_margin(egui::Margin { top: 2, bottom: 6, ..egui::Margin::ZERO });
    let resp = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        if h.conflict {
            ui.label(
                RichText::new("⚠ You changed this after the agent read it. Accepting replaces your version of these lines.")
                    .size(font::SMALL)
                    .color(pal.warn),
            );
        }
        let old_empty = h.old_lines.is_empty();
        if old_empty && h.range_in_current.start == 0 {
            ui.label(RichText::new("Add at the top of the note:").size(font::SMALL).color(pal.muted));
        }
        if editing {
            edit_box(ui, r, gen_, k, size, pal, &mut clicked);
            return;
        }
        if h.new_lines.is_empty() {
            let n = h.old_lines.len();
            ui.label(
                RichText::new(if n == 1 { "Remove this line".to_string() } else { format!("Remove these {n} lines") })
                    .size(font::SMALL)
                    .color(pal.muted),
            );
        } else {
            for line in display_lines(&h.new_lines) {
                let shown = if line.is_empty() { " ".to_string() } else { line };
                ui.add(egui::Label::new(RichText::new(shown).size(size).color(pal.text)).wrap());
            }
        }
        ui.add_space(space::HAIR);
        ui.horizontal(|ui| {
            let total = r.hunks.len();
            ui.label(RichText::new(format!("{} · {} of {total}", who(&r.proposal), k + 1)).size(font::CAPTION).color(pal.muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if tool_button(ui, "Edit", pal.text, "Change the suggested text before accepting it") {
                    clicked = Some(act(gen_, k, HunkAct::Edit));
                }
                if tool_button(
                    ui,
                    "× Reject",
                    pal.danger,
                    &format!("Keep the note as it is{}", crate::commands_ui::keys_paren(ws, Command::RejectHunk)),
                ) {
                    clicked = Some(act(gen_, k, HunkAct::Reject));
                }
                let keys = crate::commands_ui::keys_paren(ws, Command::AcceptHunk);
                let hint = if h.conflict {
                    format!("Use the agent's version; your edits to these lines are replaced{keys}. Undo brings them back.")
                } else {
                    format!("Put this change into the note{keys}. Undo takes it out again.")
                };
                if tool_button(ui, "✓ Accept", added(pal), &hint) {
                    clicked = Some(act(gen_, k, HunkAct::Accept));
                }
            });
        });
    });
    if !current && clicked.is_none() && resp.response.interact(egui::Sense::click()).clicked() {
        clicked = Some(act(gen_, k, HunkAct::Select));
    }
    (resp.response.rect.height() + 8.0, clicked)
}

/// The inline editor: Enter accepts the edited text, Shift+Enter starts a
/// new line, Escape cancels.
fn edit_box(ui: &mut egui::Ui, r: &ReviewSession, gen_: u64, k: usize, size: f32, pal: &Palette, clicked: &mut Option<ActionId>) {
    let rows = r.edit_text.borrow().lines().count().clamp(1, 12);
    let te_id = egui::Id::unique(("quire-hunk-edit", gen_, k));
    let resp = {
        let mut text = r.edit_text.borrow_mut();
        ui.add(
            egui::TextEdit::multiline(&mut *text)
                .id(te_id)
                .desired_rows(rows)
                .desired_width(f32::INFINITY)
                .font(egui::FontId::proportional(size))
                .return_key(Some(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))),
        )
    };
    if r.edit_focus.replace(false) {
        resp.request_focus();
    }
    let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter) && !i.modifiers.shift, i.key_pressed(Key::Escape)));
    if resp.has_focus() && enter {
        *clicked = Some(act(gen_, k, HunkAct::ConfirmEdit));
    } else if (resp.has_focus() || resp.lost_focus()) && esc {
        *clicked = Some(act(gen_, k, HunkAct::CancelEdit));
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new("Enter accepts · Shift+Enter new line · Esc cancels").size(font::CAPTION).color(pal.muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if tool_button(ui, "Cancel", pal.text, "Back to the suggestion (Esc)") {
                *clicked = Some(act(gen_, k, HunkAct::CancelEdit));
            }
            if tool_button(ui, "✓ Accept edited", added(pal), "Put your version into the note (Enter)") {
                *clicked = Some(act(gen_, k, HunkAct::ConfirmEdit));
            }
        });
    });
}

/// What one change of a proposal is, in words.
pub(crate) fn change_words(c: &quire_app::agent::proposal::ProposalChange) -> String {
    let name = |p: Option<&quire_app::vault::NotePath>| p.map_or_else(String::new, |p| p.as_str().to_string());
    match c.op {
        ChangeOp::Edit => format!("Edit {}", name(c.path.as_ref())),
        ChangeOp::Create => format!("New note {}", name(c.path.as_ref())),
        ChangeOp::Rename => format!("Rename {} → {}", name(c.from.as_ref()), name(c.to.as_ref())),
        ChangeOp::Delete => format!("Delete {}", name(c.path.as_ref())),
    }
}

/// The agent's reason, shown as plain text, never interpreted (P8).
pub(crate) fn rationale(ui: &mut egui::Ui, p: &Proposal, pal: &Palette) {
    if p.rationale.trim().is_empty() {
        return;
    }
    let mut text: String = p.rationale.trim().chars().take(600).collect();
    if p.rationale.trim().chars().count() > 600 {
        text.push('…');
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = space::TIGHT;
        ui.label(RichText::new("Why:").size(font::SMALL).color(pal.muted).italics());
        ui.add(egui::Label::new(RichText::new(text).size(font::SMALL).color(pal.text)).wrap().selectable(true));
    });
}

/// The red chip on suggestions based on untrusted content.
pub(crate) fn untrusted_chip(ui: &mut egui::Ui, p: &Proposal, pal: &Palette) {
    let Some(src) = &p.untrusted_source else { return };
    let instructions = p.changes.iter().any(|c| {
        c.paths().iter().any(|x| quire_app::agent::instructions::is_instructions_name(x) || x.file_name().eq_ignore_ascii_case("SKILL.md"))
    });
    let text = if instructions {
        format!("⚠ Changes agent instructions and is based on untrusted content ({src})")
    } else {
        format!("Based on untrusted content ({src})")
    };
    egui::Frame::NONE.fill(pal.danger.gamma_multiply(0.15)).corner_radius(radius::DIALOG).inner_margin(inset::CHIP).show(ui, |ui| {
        ui.label(RichText::new(text).size(font::CAPTION).color(pal.danger));
    });
}

/// Something to do with the workspace after drawing.
type Later = Box<dyn FnOnce(&mut Workspace)>;

/// Whether the review banner shows: a suggestion is under review in the
/// note on screen (or only its new notes, renames and deletions are left).
pub(crate) fn banner_available(ws: &Workspace) -> bool {
    let active = ws.active_doc().map(|a| a.id);
    ws.features.agent.review.as_ref().is_some_and(|r| match r.doc {
        Some(d) => Some(d) == active,
        None => r.path.is_none(),
    })
}

/// The review banner above the note while a suggestion is under review:
/// who and why, where you are, Accept all / Reject all / Done, and the
/// suggestion's other changes (new notes, renames, deletions).
pub(crate) fn banner(ui: &mut egui::Ui, ws: &mut Workspace, st: &mut crate::registry::FeatureUi, pal: &Palette) -> PanelOut {
    let out = PanelOut::default();
    let preview = &mut st.inbox.preview;
    let Some(r) = ws.features.agent.review.as_ref() else { return out };
    let p = r.proposal.clone();
    let (n, current, conflicts, path) = (r.hunks.len(), r.current, r.conflicts(), r.path.clone());
    let pending = p.pending_changes().count();
    let mut action: Option<Later> = None;
    let total: usize = n + p.pending_changes().filter(|c| c.path != path || !matches!(c.op, ChangeOp::Edit)).count();
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!("{} suggests {} change{}", who(&p), total.max(1), if total <= 1 { "" } else { "s" }))
                .strong()
                .color(pal.strong),
        );
        ui.label(RichText::new(format!("· {}", p.title)).color(pal.muted));
        untrusted_chip(ui, &p, pal);
        ui.add_space(space::BASE);
        if n > 0 {
            if ui
                .button("◀ Prev")
                .on_hover_text(format!("Previous change{}", crate::commands_ui::keys_paren(ws, Command::PrevHunk)))
                .clicked()
            {
                action = Some(Box::new(|ws: &mut Workspace| ws.review_step(-1)));
            }
            ui.label(RichText::new(format!("{} of {n}", current + 1)).color(pal.muted));
            if ui.button("Next ▶").on_hover_text(format!("Next change{}", crate::commands_ui::keys_paren(ws, Command::NextHunk))).clicked()
            {
                action = Some(Box::new(|ws: &mut Workspace| ws.review_step(1)));
            }
            if ui
                .button("Accept all")
                .on_hover_text(format!(
                    "Every change in this note except conflicts{}",
                    crate::commands_ui::keys_paren(ws, Command::AcceptAllInFile)
                ))
                .clicked()
            {
                action = Some(Box::new(|ws: &mut Workspace| ws.review_all_in_file(true)));
            }
            if ui.button("Reject all").on_hover_text("Keep this note as it is").clicked() {
                action = Some(Box::new(|ws: &mut Workspace| ws.review_all_in_file(false)));
            }
        }
        if ui.button("Done").on_hover_text("Stop reviewing; what's left stays in the Inbox").clicked() {
            action = Some(Box::new(Workspace::end_review));
        }
    });
    rationale(ui, &p, pal);
    if conflicts > 0 {
        ui.label(
            RichText::new(format!("{conflicts} of them conflict with your edits (amber); Accept all leaves those for you"))
                .size(font::SMALL)
                .color(pal.warn),
        );
    }
    if pending > 1 || path.is_none() {
        egui::ScrollArea::vertical().id_salt("quire-review-banner-changes").max_height(150.0).show(ui, |ui| {
            for c in p.pending_changes() {
                let Some(subject) = c.subject().cloned() else { continue };
                let here = path.as_ref() == Some(&subject);
                let shown = subject.clone();
                ui.horizontal_wrapped(|ui| {
                    let words = change_words(c);
                    let label = if here { RichText::new(format!("• {words}")).strong() } else { RichText::new(format!("• {words}")) };
                    ui.label(label.size(font::SMALL).color(pal.text));
                    let id = p.id.clone();
                    match c.op {
                        ChangeOp::Edit if !here => {
                            if ui.small_button("Review").clicked() {
                                action = Some(Box::new(move |ws: &mut Workspace| {
                                    ws.start_review(&id, Some(&subject));
                                }));
                            }
                        }
                        ChangeOp::Edit => {}
                        _ => {
                            if c.op == ChangeOp::Create
                                && ui.small_button(if preview.as_deref() == Some(subject.as_str()) { "Hide" } else { "Preview" }).clicked()
                            {
                                *preview = if preview.as_deref() == Some(subject.as_str()) { None } else { Some(subject.to_string()) };
                            }
                            let (s1, s2, id2) = (subject.clone(), subject.clone(), id.clone());
                            if ui.small_button("Accept").clicked() {
                                action = Some(Box::new(move |ws: &mut Workspace| ws.resolve_one_change(&id, &s1, true)));
                            }
                            if ui.small_button("Reject").clicked() {
                                action = Some(Box::new(move |ws: &mut Workspace| ws.resolve_one_change(&id2, &s2, false)));
                            }
                        }
                    }
                });
                if c.op == ChangeOp::Create && preview.as_deref() == Some(shown.as_str()) {
                    create_preview(ui, c.text.as_deref().unwrap_or_default(), pal);
                }
            }
        });
        ui.horizontal(|ui| {
            let (a, b) = (p.id.clone(), p.id.clone());
            if ui.button("Accept everything").on_hover_text("Every change of this suggestion, except conflicts").clicked() {
                action = Some(Box::new(move |ws: &mut Workspace| ws.resolve_whole_proposal(&a, true)));
            }
            if ui.button("Reject everything").clicked() {
                action = Some(Box::new(move |ws: &mut Workspace| ws.resolve_whole_proposal(&b, false)));
            }
        });
    }
    if let Some(f) = action {
        f(ws);
    }
    out
}

/// A new note's text, read-only.
pub(crate) fn create_preview(ui: &mut egui::Ui, text: &str, pal: &Palette) {
    egui::Frame::NONE
        .fill(pal.bg)
        .stroke(Stroke::new(stroke::HAIRLINE, pal.border))
        .corner_radius(radius::CONTROL)
        .inner_margin(inset::CARD)
        .show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt(("quire-create-preview", text.len())).max_height(220.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(egui::Label::new(RichText::new(text).monospace().size(font::SMALL).color(pal.text)).wrap().selectable(true));
            });
        });
}

/// How a group of suggestions is introduced: "Claude Code · 14:02".
pub(crate) fn group_line(g: &inbox::Group<'_>) -> String {
    match g.device_id {
        Some(id) => {
            format!(
                "{} · on {} · {}",
                g.actor_label,
                quire_app::agent::device_label(id, g.device_name.unwrap_or_default()),
                short_time(g.at_ms)
            )
        }
        None => format!("{} · {}", g.actor_label, short_time(g.at_ms)),
    }
}

/// Who suggested `p`: "Claude", or "Claude · on “home server”
/// (self-reported name, device d_…)" when its agent ran on another device
/// (shared review history; the name is what that device says it is).
pub(crate) fn who(p: &Proposal) -> String {
    match p.origin() {
        Some((id, name)) => format!("{} · on {}", p.actor.label, quire_app::agent::device_label(id, name)),
        None => p.actor.label.clone(),
    }
}

/// "14:02" today, "Mon 14:02" this week, else the date.
pub(crate) fn short_time(ms: i64) -> String {
    let Some(t) = dates::local_from_ms(ms) else { return String::new() };
    let days = dates::days_between(t.date(), dates::today());
    if days == 0 {
        t.render("%H:%M")
    } else if (1..7).contains(&days) {
        t.render("%a %H:%M")
    } else {
        t.render("%Y-%m-%d")
    }
}

#[cfg(test)]
mod tests {
    use quire_app::agent::{Actor, Change, ChangeSet, Via};
    use quire_app::vault::{NotePath, Vault};

    use super::*;

    #[test]
    fn widgets_draw_in_both_themes() {
        let mut ws = Workspace::new(quire_app::Settings::default());
        ws.attach_vault(Vault::in_memory(&[("Rope.md", "# Rope\nOne.\nTwo.\n")]));
        let store = ws.agent_store().unwrap().clone();
        let agent = Actor::agent("mcp:claude-code", "Claude Code", Via::McpStdio, "d");
        let cs = ChangeSet {
            rationale: "Because.".into(),
            ..ChangeSet::one(Change::Edit { path: "Rope.md".into(), new_text: "# Rope\nOne!\nTwo.\nThree.\n".into() })
        };
        let quire_app::agent::SubmitOutcome::Proposed { id, .. } = store.submit(&agent, cs).unwrap() else { panic!() };
        assert!(ws.start_review(&id, Some(&NotePath::new("Rope.md"))));
        let r = ws.features.agent.review.as_ref().unwrap();
        assert_eq!(r.hunks.len(), 2);
        let gen_ = r.generation & 0xFF_FFFF;
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        for pal in [&crate::theme::DARK, &crate::theme::LIGHT] {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                for k in 0..2 {
                    let (h, c) = paint_widget(ui, &ws, WidgetId { owner: Owner::Agent, id: encode(gen_, k, HunkAct::Select) }, pal);
                    assert!(h > 20.0 && c.is_none());
                }
                let (h, _) = paint_widget(ui, &ws, WidgetId { owner: Owner::Agent, id: encode(gen_ + 1, 0, HunkAct::Select) }, pal);
                assert!(h < 0.01, "an old generation draws nothing");
            });
            out.textures_delta.clear();
        }
    }
}
