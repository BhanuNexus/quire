// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::Duration;

use egui::{Align, Label, Layout, RichText, Ui, Vec2};
use quire_app::agent_state::Bg;
use quire_app::read_log::{DAYS_KEPT, NoteRead};
use quire_app::workspace::{NoticeLevel, UiRequest};
use quire_app::{Command, Workspace};

use crate::design::icon::Icon;
use crate::design::parts::{close_button, danger_button, dialog, empty_state, hint, row};
use crate::design::tokens::{font, height, space};
use crate::inbox_ui::review_ui::short_time;
use crate::overlays::{OverlayResult, OverlayView};
use crate::panels::PanelOut;
use crate::registry::FeatureUi;
use crate::theme::Palette;

const WIDTH: f32 = 560.0;
const LIST_HEIGHT: f32 = 340.0;
const LOOK_FOR_RESULT_EVERY: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(crate) struct ReadLogDialog {
    loading: Bg<Vec<NoteRead>>,
    reads: Option<Vec<NoteRead>>,
    filter: String,
    confirming_erase: bool,
}

impl ReadLogDialog {
    pub(crate) fn make(ws: &mut Workspace) -> Box<dyn OverlayView> {
        let mut dialog = Self::default();
        ws.load_read_log(&mut dialog.loading);
        Box::new(dialog)
    }

    #[cfg(test)]
    pub(crate) fn sample(confirming_erase: bool) -> Self {
        let read = |position: usize| NoteRead {
            agent: if position.is_multiple_of(3) { "Codex".into() } else { "Claude Code".into() },
            note: quire_app::vault::NotePath::new(format!("Projects/A note with a rather long name {position}.md")),
            day: String::new(),
            last_at: 1_790_000_000_000 - i64::try_from(position).expect("a small number") * 3_600_000,
            times: position % 4 + 1,
        };
        Self { reads: Some((0..60).map(read).collect()), confirming_erase, ..Self::default() }
    }

    fn list(&mut self, ui: &mut Ui, pal: &Palette) -> Option<NoteRead> {
        let Some(reads) = &self.reads else {
            hint(ui, "Loading…", pal);
            return None;
        };
        if reads.is_empty() {
            empty_state(ui, Icon::Agent, "Nothing here yet", "When an agent reads a note of this vault, the note is listed here.", pal);
            return None;
        }
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Find a note or an agent").desired_width(f32::INFINITY));
        ui.add_space(space::SNUG);
        let wanted = self.filter.to_lowercase();
        let matches = |read: &&NoteRead| read.note.as_str().to_lowercase().contains(&wanted) || read.agent.to_lowercase().contains(&wanted);
        let found: Vec<&NoteRead> = reads.iter().filter(matches).collect();
        let mut opened = None;
        let list_height = LIST_HEIGHT.min(ui.ctx().content_rect().height() * 0.5);
        egui::ScrollArea::vertical().max_height(list_height).auto_shrink([false, true]).show_rows(
            ui,
            height::ROW,
            found.len(),
            |ui, shown| {
                for read in &found[shown] {
                    if read_row(ui, read, pal) {
                        opened = Some((*read).clone());
                    }
                }
            },
        );
        if found.is_empty() {
            hint(ui, "No agent read a note like that.", pal);
        }
        opened
    }

    fn erase_controls(&mut self, ui: &mut Ui, ws: &mut Workspace, pal: &Palette) {
        if !self.confirming_erase {
            self.confirming_erase = ui.button("Erase this list…").clicked();
            return;
        }
        hint(ui, "Erase it for good? Marks on sentences stay.", pal);
        if ui.add(danger_button("Erase", pal)).clicked() {
            match ws.erase_read_log() {
                Ok(_) => self.reads = Some(Vec::new()),
                Err(why) => ws.notify(NoticeLevel::Error, format!("Couldn't erase the list: {why}")),
            }
            self.confirming_erase = false;
        }
        if ui.button("Keep it").clicked() {
            self.confirming_erase = false;
        }
    }
}

fn read_row(ui: &mut Ui, read: &NoteRead, pal: &Palette) -> bool {
    let times = if read.times > 1 { format!(" · {} times", read.times) } else { String::new() };
    let who_and_when = format!("{}{times} · {}", read.agent, short_time(read.last_at));
    let name = format!("{}, {who_and_when}", read.note);
    let response = row(ui, &name, false, height::ROW, pal, |_, _| {});
    let inside = response.rect.shrink2(Vec2::new(space::BASE, 0.0));
    let mut content = ui.new_child(egui::UiBuilder::new().max_rect(inside).layout(Layout::right_to_left(Align::Center)));
    content.add(Label::new(RichText::new(who_and_when).size(font::SMALL).color(pal.muted)).selectable(false));
    content.with_layout(Layout::left_to_right(Align::Center), |ui| {
        ui.add(Label::new(RichText::new(read.note.as_str()).color(pal.text)).truncate().selectable(false));
    });
    response.clicked()
}

impl OverlayView for ReadLogDialog {
    fn show(&mut self, ctx: &egui::Context, ws: &mut Workspace, pal: &Palette) -> OverlayResult {
        if let Some(reads) = self.loading.poll() {
            self.reads = Some(reads);
        }
        if self.loading.busy() {
            ctx.request_repaint_after(LOOK_FOR_RESULT_EVERY);
        }
        let mut close = false;
        dialog(ctx, "quire-read-log", pal).show(ctx, |ui| {
            ui.set_width(WIDTH.min(ctx.content_rect().width() - space::PAGE * 2.0));
            ui.heading("What agents have read");
            hint(ui, &format!("The last {DAYS_KEPT} days, kept on this device only."), pal);
            ui.add_space(space::BASE);
            if let Some(read) = self.list(ui, pal) {
                ws.request_ui(UiRequest::OpenFile(read.note));
                close = true;
            }
            ui.add_space(space::BASE);
            ui.horizontal_wrapped(|ui| {
                close |= ui.button("Close").clicked();
                if self.reads.as_ref().is_some_and(|reads| !reads.is_empty()) {
                    self.erase_controls(ui, ws, pal);
                }
            });
        });
        OverlayResult { close, ..OverlayResult::default() }
    }
}

pub(crate) fn notice(ui: &mut Ui, ws: &mut Workspace, _features: &mut FeatureUi, pal: &Palette) -> PanelOut {
    let mut out = PanelOut::default();
    ui.horizontal_wrapped(|ui| {
        let words = format!("Quire now lists which notes agents read, for {DAYS_KEPT} days and on this device only.");
        ui.label(RichText::new(words).color(pal.text));
        if ui.button("See the list").clicked() {
            out.run = Some(Command::ShowReadLog);
            ws.dismiss_read_log_notice();
        }
        if ui.button("Turn it off").clicked() {
            match ws.set_read_log(false) {
                Ok(()) => ws.notify(NoticeLevel::Info, "Off. Settings → Agents turns it on again."),
                Err(why) => ws.notify(NoticeLevel::Error, format!("Couldn't turn it off: {why}")),
            }
            ws.dismiss_read_log_notice();
        }
        if close_button(ui, "Keep it and hide this message", pal).clicked() {
            ws.dismiss_read_log_notice();
        }
    });
    out
}
