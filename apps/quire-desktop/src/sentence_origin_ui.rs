// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

use egui::{Galley, Id, Label, Pos2, Rect, Response, RichText, Role, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo};
use quire_app::agent::ActorKind;
use quire_app::document::Document;
use quire_app::false_claims::{Concern, Doubt, FalseClaim};
use quire_app::origins::{How, KnownSource, StatementId, StatementOrigin, StatementTrust};
use quire_app::sentence_checks::Checking;
use quire_app::vault::NotePath;
use quire_app::workspace::{NoticeLevel, UiRequest};
use quire_app::{Command, Workspace};

use crate::design::icon::Icon;
use crate::design::parts::{close_button, dialog, focus_ring, panel_title, primary_button};
use crate::design::tokens::{font, height, inset, radius, space, stroke};
use crate::inbox_ui::review_ui::short_time;
use crate::overlays::{OverlayResult, OverlayView};
use crate::panels::PanelOut;
use crate::registry::FeatureUi;
use crate::theme::{Palette, title_font};

const CARD_WIDTH: f32 = 380.0;
const TALLEST_POPUP: f32 = 340.0;
const LONGEST_QUOTE: usize = 160;
const ICON_SIZE: f32 = 15.0;
const MARK_BESIDE_TEXT: f32 = 18.0;
const DASH: f32 = 3.0;
const GAP: f32 = 2.5;
const LINE_BELOW_TEXT: f32 = 1.5;

pub(crate) enum OriginAct {
    Open(NotePath),
    Check { range: Range<usize>, words_read: String },
    SayFalse { range: Range<usize>, words_read: String },
    SeeClaim(FalseClaim),
    StillTrue { claim: FalseClaim, sentence: StatementId },
}

impl OriginAct {
    fn check(range: Range<usize>, text: &str) -> Option<Self> {
        text.get(range.clone()).map(|words| Self::Check { range, words_read: words.to_string() })
    }

    fn say_false(range: Range<usize>, text: &str) -> Option<Self> {
        text.get(range.clone()).map(|words| Self::SayFalse { range, words_read: words.to_string() })
    }
}

pub(crate) fn apply(act: OriginAct, ws: &mut Workspace) {
    match act {
        OriginAct::Open(note) => ws.request_ui(UiRequest::OpenFile(note)),
        OriginAct::Check { range, words_read } => ws.mark_words_checked(range, &words_read),
        OriginAct::SayFalse { range, words_read } => ws.accuse_sentence(range, &words_read),
        OriginAct::SeeClaim(claim) => ws.show_claim(claim),
        OriginAct::StillTrue { claim, sentence } => {
            if let Err(why) = ws.say_sentence_still_true(claim, sentence) {
                ws.notify(NoticeLevel::Error, format!("Couldn't record that: {why}"));
            }
        }
    }
}

pub(crate) struct LineOnScreen<'a> {
    pub number: usize,
    pub galley: &'a Galley,
    pub at: Pos2,
    pub width: f32,
}

pub(crate) struct LineMark {
    pub area: Rect,
    pub act: Option<OriginAct>,
}

pub(crate) fn mark_line(ui: &Ui, ws: &Workspace, doc: &Document, line: &LineOnScreen<'_>, pal: &Palette) -> Option<LineMark> {
    let chars = doc.buffer().line_range(line.number);
    let bytes = doc.buffer().char_to_byte(chars.start)..doc.buffer().char_to_byte(chars.end);
    let on_line = ws.sentences_touching(&bytes);
    let here: Vec<&StatementOrigin> = on_line.iter().filter(|sentence| Concern::about(sentence).is_some()).collect();
    let first = here.first()?;
    let concern = here.iter().filter_map(|sentence| Concern::about(sentence)).max()?;
    if here.len() < on_line.len() {
        for sentence in &here {
            let column = |byte: usize| doc.byte_to_char(byte.clamp(bytes.start, bytes.end)) - chars.start;
            underline(ui, line, column(sentence.range.start)..column(sentence.range.end), color_of(Concern::about(sentence), pal));
        }
    }
    let id = Id::unique(("quire-unchecked", doc.id.0, first.range.start, line.number));
    let button = mark_button(ui, line, id, &name_of_mark(&here, concern), (concern, ws.follows_one_marked_alike(first)), pal);
    let popup = egui::Popup::from_toggle_button_response(&button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let act = popup.show(|ui| popup_cards(ui, ws, doc, &here, pal)).and_then(|shown| shown.inner);
    if act.is_some() {
        egui::Popup::close_all(ui.ctx());
    }
    Some(LineMark { area: button.rect, act })
}

fn mark_button(ui: &Ui, line: &LineOnScreen<'_>, id: Id, name: &str, (concern, continues): (Concern, bool), pal: &Palette) -> Response {
    let corner = Pos2::new(line.at.x + line.width + MARK_BESIDE_TEXT, line.at.y);
    let area = Rect::from_min_size(corner, Vec2::new(height::SMALLEST_TARGET, line.galley.size().y));
    let response = ui.interact(area, id, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let (icon, color) = (if concern == Concern::Unchecked { Icon::Shield } else { Icon::Flag }, color_of(Some(concern), pal));
    if response.hovered() {
        ui.painter().rect_filled(area, radius::CONTROL, pal.hover);
    }
    let first_row = line.galley.rows.first().map_or(height::SMALLEST_TARGET, |row| row.size.y);
    let mut bar_top = area.top();
    if !continues {
        icon.paint(ui.painter(), Pos2::new(area.center().x, area.top() + first_row / 2.0), ICON_SIZE, color);
        bar_top += first_row;
    }
    if bar_top < area.bottom() {
        ui.painter().vline(area.center().x, bar_top..=area.bottom(), Stroke::new(stroke::STRONG, color));
    }
    focus_ring(ui, &response, pal);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

const fn color_of(concern: Option<Concern>, pal: &Palette) -> egui::Color32 {
    if matches!(concern, Some(Concern::False)) { pal.danger } else { pal.warn }
}

fn name_of_mark(sentences: &[&StatementOrigin], concern: Concern) -> String {
    let count = sentences.iter().filter(|sentence| Concern::about(sentence) == Some(concern)).count();
    let what = match concern {
        Concern::Unchecked => "nobody has checked",
        Concern::RestsOnFalse => "that may no longer hold",
        Concern::False => "marked false",
    };
    format!("{} {what}", sentences_in_words(count))
}

fn underline(ui: &Ui, line: &LineOnScreen<'_>, columns: Range<usize>, color: egui::Color32) {
    let mut row_start = 0;
    for row in &line.galley.rows {
        let row_end = row_start + row.glyphs.len();
        let (from, to) = (columns.start.max(row_start), columns.end.min(row_end));
        if from < to {
            let x = |column: usize| line.at.x + row.pos.x + row.x_offset(egui::text::CharIndex(column - row_start));
            let y = line.at.y + row.pos.y + row.size.y - LINE_BELOW_TEXT;
            let ends = [Pos2::new(x(from), y), Pos2::new(x(to), y)];
            ui.painter().extend(Shape::dashed_line(&ends, Stroke::new(stroke::REGULAR, color), DASH, GAP));
        }
        row_start = row_end;
    }
}

fn popup_cards(ui: &mut Ui, ws: &Workspace, doc: &Document, sentences: &[&StatementOrigin], pal: &Palette) -> Option<OriginAct> {
    let mut act = None;
    let text = doc.text();
    egui::Frame::NONE.inner_margin(inset::MENU).show(ui, |ui| {
        ui.set_width(CARD_WIDTH);
        egui::ScrollArea::vertical().max_height(TALLEST_POPUP).min_scrolled_height(TALLEST_POPUP).show(ui, |ui| {
            for (position, sentence) in sentences.iter().enumerate() {
                if position > 0 {
                    ui.separator();
                }
                ui.push_id(position, |ui| {
                    act = origin_card(ui, ws, &text, sentence, pal).or_else(|| act.take());
                });
            }
        });
        let all_wait_for_a_check = sentences.iter().all(|sentence| Concern::about(sentence) == Some(Concern::Unchecked));
        if let [first, .., last] = sentences
            && all_wait_for_a_check
        {
            ui.separator();
            if ui.button(format!("I checked all {}", sentences.len())).clicked() {
                act = OriginAct::check(first.range.start..last.range.end, &text);
            }
        }
    });
    act
}

pub(crate) fn origin_on_hover(response: &Response, ws: &Workspace, byte: usize, pal: &Palette) {
    let Some(sentence) = ws.sentences_of_concern().find(|sentence| sentence.range.contains(&byte)) else { return };
    response.clone().on_hover_ui_at_pointer(|ui| {
        egui::Frame::NONE.inner_margin(inset::MENU).show(ui, |ui| {
            ui.set_max_width(CARD_WIDTH);
            explain_origin(ui, ws, sentence, pal);
            ui.label(RichText::new("Press the mark beside the line to act on it.").size(font::CAPTION).color(pal.muted));
        });
    });
}

fn origin_card(ui: &mut Ui, ws: &Workspace, text: &str, sentence: &StatementOrigin, pal: &Palette) -> Option<OriginAct> {
    ui.spacing_mut().item_spacing.y = space::SNUG;
    let quote = shortened(text.get(sentence.range.clone()).unwrap_or_default());
    ui.add(Label::new(RichText::new(format!("“{quote}”")).color(pal.text)).wrap());
    let mut act = explain_origin(ui, ws, sentence, pal);
    if sentence.trust == StatementTrust::Untrusted {
        let button = ui.add(primary_button("I checked this", pal)).on_hover_text("The mark goes, and returns if the sentence changes");
        if button.clicked() {
            act = OriginAct::check(sentence.range.clone(), text);
        }
    }
    ui.horizontal_wrapped(|ui| {
        act = doubt_buttons(ui, text, sentence).or_else(|| act.take());
    });
    act
}

fn doubt_buttons(ui: &mut Ui, text: &str, sentence: &StatementOrigin) -> Option<OriginAct> {
    let holds_anyway = match &sentence.doubt {
        Some(Doubt::RestsOn(claim)) if ui.button("Still true").on_hover_text("It holds without the false sentence").clicked() => {
            Some(OriginAct::StillTrue { claim: claim.clone(), sentence: sentence.id.clone() })
        }
        _ => None,
    };
    let trace = match &sentence.doubt {
        Some(doubt) if ui.button("What rests on the false sentence").clicked() => Some(OriginAct::SeeClaim(doubt.claim().clone())),
        _ => None,
    };
    let is_marked_false = matches!(sentence.doubt, Some(Doubt::False(_)));
    let is_wrong = !is_marked_false && ui.button("This is false…").on_hover_text("Finds what was written from it").clicked();
    let accuse = if is_wrong { OriginAct::say_false(sentence.range.clone(), text) } else { None };
    holds_anyway.or(trace).or(accuse)
}

fn show_trust(ui: &mut Ui, trust: StatementTrust, pal: &Palette) {
    let (icon, color, title) = match trust {
        StatementTrust::Untrusted => (Icon::Shield, pal.warn, "Nobody has checked this"),
        StatementTrust::Checked => (Icon::ShieldCheck, pal.added, "You checked this"),
        StatementTrust::Trusted => (Icon::ShieldCheck, pal.muted, "No reason to doubt this is known"),
    };
    mark_with_title(ui, icon, color, title, pal);
}

fn mark_with_title(ui: &mut Ui, icon: Icon, color: egui::Color32, title: &str, pal: &Palette) {
    ui.horizontal(|ui| {
        paint_mark(ui, icon, color);
        ui.label(RichText::new(title).font(title_font(font::BODY)).color(pal.strong));
    });
}

fn paint_mark(ui: &mut Ui, icon: Icon, color: egui::Color32) {
    let (area, _) = ui.allocate_exact_size(Vec2::splat(ICON_SIZE), Sense::hover());
    icon.paint(ui.painter(), area.center(), ICON_SIZE, color);
}

fn explain_doubt(ui: &mut Ui, doubt: &Doubt, pal: &Palette) {
    let (color, title) = match doubt {
        Doubt::False(_) => (pal.danger, "Marked false"),
        Doubt::RestsOn(_) => (pal.warn, "May no longer hold"),
    };
    mark_with_title(ui, Icon::Flag, color, title, pal);
    if let Doubt::RestsOn(claim) = doubt {
        small(ui, &format!("It was written from a sentence marked false: “{}”", shortened(&claim.words)), pal);
    }
    if let Some(instead) = &doubt.claim().instead {
        small(ui, &format!("True instead: {instead}"), pal);
    }
}

fn explain_origin(ui: &mut Ui, ws: &Workspace, sentence: &StatementOrigin, pal: &Palette) -> Option<OriginAct> {
    ui.spacing_mut().item_spacing.y = space::SNUG;
    if let Some(doubt) = &sentence.doubt {
        explain_doubt(ui, doubt, pal);
    }
    if sentence.doubt.is_none() || sentence.trust == StatementTrust::Untrusted {
        show_trust(ui, sentence.trust, pal);
    }
    if sentence.trust == StatementTrust::Untrusted {
        small(ui, "It rests on a page that came from outside, such as a web page, which can be wrong or misleading.", pal);
    }
    small(ui, &who_wrote(ws, sentence), pal);
    let mut act = None;
    for known in &sentence.sources {
        ui.horizontal_wrapped(|ui| {
            small(ui, how_it_is_known(known), pal);
            let Some(note) = known.source.note_path() else {
                small(ui, &known.source.uri, pal);
                return;
            };
            if ui.link(RichText::new(note.as_str()).size(font::SMALL)).clicked() {
                act = Some(OriginAct::Open(note));
            }
        });
    }
    act
}

fn small(ui: &mut Ui, text: &str, pal: &Palette) {
    ui.add(Label::new(RichText::new(text).size(font::SMALL).color(pal.muted)).wrap());
}

fn who_wrote(ws: &Workspace, sentence: &StatementOrigin) -> String {
    let Some((actor, at)) = &sentence.made_by else { return "Who wrote it isn't known.".into() };
    let who = if actor.kind == ActorKind::Human { "you" } else { &actor.label };
    let when = short_time(*at);
    match &sentence.suggested_by {
        Some(agent) => format!("Suggested by {} and accepted by {who}, {when}.", agent_name(ws, agent)),
        None if actor.kind == ActorKind::Unknown => format!("Written outside Quire, {when}."),
        None => format!("Written by {who}, {when}."),
    }
}

fn agent_name(ws: &Workspace, id: &str) -> String {
    let known = ws.features.agent.activity.iter().find(|run| run.actor_id == id);
    known.map_or_else(|| id.rsplit(':').next().unwrap_or(id).to_string(), |run| run.actor_label.clone())
}

fn how_it_is_known(known: &KnownSource) -> &'static str {
    match known.how {
        Some(How::Copied) => "The same words are in",
        Some(How::Declared) => "The agent named its source:",
        Some(How::Other) => "Linked to",
        None => "Written after reading",
    }
}

pub(crate) fn shortened(quote: &str) -> String {
    let words = quote.split_whitespace().collect::<Vec<_>>().join(" ");
    match words.char_indices().nth(LONGEST_QUOTE) {
        Some((end, _)) => format!("{}…", &words[..end]),
        None => words,
    }
}

fn sentences_in_words(count: usize) -> String {
    if count == 1 { "1 sentence".into() } else { format!("{count} sentences") }
}

pub(crate) fn banner_available(ws: &Workspace) -> bool {
    ws.sentences_just_checked().is_some() || ws.sentences_of_concern().next().is_some()
}

fn doubts_in_words(ws: &Workspace) -> Option<String> {
    let count = |concern| ws.sentence_origins().iter().filter(|sentence| Concern::about(sentence) == Some(concern)).count();
    let (marked, resting) = (count(Concern::False), count(Concern::RestsOnFalse));
    let marked_words = format!("{} here {} marked false.", sentences_in_words(marked), if marked == 1 { "is" } else { "are" });
    let one = if resting == 1 { "was" } else { "were" };
    let resting_words = format!("{} here {one} written from one marked false.", sentences_in_words(resting));
    match (marked, resting) {
        (0, 0) => None,
        (_, 0) => Some(marked_words),
        (0, _) => Some(resting_words),
        _ => Some(format!("{marked_words} {resting_words}")),
    }
}

pub(crate) fn banner(ui: &mut Ui, ws: &mut Workspace, _features: &mut FeatureUi, pal: &Palette) -> PanelOut {
    let mut run = None;
    let doubts = doubts_in_words(ws);
    if let Some(words) = &doubts {
        ui.horizontal_wrapped(|ui| {
            paint_mark(ui, Icon::Flag, pal.danger);
            ui.label(RichText::new(words).color(pal.text));
            if ui.button("Show next").clicked() {
                run = Some(Command::NextUncheckedSentence);
            }
        });
    }
    let waiting = ws.unchecked_sentences().count();
    let just_checked = ws.sentences_just_checked();
    if waiting == 0 && just_checked.is_none() {
        return PanelOut { run, ..PanelOut::default() };
    }
    ui.horizontal_wrapped(|ui| {
        let (icon, color) = if waiting > 0 { (Icon::Shield, pal.warn) } else { (Icon::ShieldCheck, pal.added) };
        paint_mark(ui, icon, color);
        if let Some(count) = just_checked {
            ui.label(RichText::new(format!("You checked {}.", sentences_in_words(count))).color(pal.text));
            if ui.button("Undo").clicked() {
                run = Some(Command::UndoCheck);
            }
        }
        if waiting > 0 {
            let rest = if waiting == 1 { "rests" } else { "rest" };
            let words = match just_checked {
                Some(_) => format!("{waiting} more to check."),
                None => format!("{} here {rest} on pages nobody has checked.", sentences_in_words(waiting)),
            };
            ui.label(RichText::new(words).color(pal.text));
            if doubts.is_none() && ui.button("Show next").clicked() {
                run = Some(Command::NextUncheckedSentence);
            }
            let all = if waiting == 1 { "I checked it" } else { "I checked them all" };
            if just_checked.is_none() && ui.button(all).on_hover_text("The marks go. You can undo this.").clicked() {
                ws.mark_checked(Checking::WholeNote);
            }
        }
        if just_checked.is_some() && close_button(ui, "Hide this message", pal).clicked() {
            ws.dismiss_last_check();
        }
    });
    PanelOut { run, ..PanelOut::default() }
}
pub(crate) struct OriginDialog {
    text: String,
    sentence: Option<StatementOrigin>,
}

impl OriginDialog {
    pub(crate) fn make(ws: &mut Workspace) -> Box<dyn OverlayView> {
        let text = ws.active_doc().map_or_default(|doc| doc.text().to_string());
        Box::new(Self { text, sentence: ws.sentence_at_caret().cloned() })
    }

    #[cfg(test)]
    pub(crate) fn sample() -> Self {
        use quire_app::agent::{Actor, SourceRef, Via, statements};
        let text = "Refunds take 999 days to arrive, says a page that was captured from the web.".to_string();
        let source = KnownSource { source: SourceRef::uri("quire://note/raw/refunds.md"), how: Some(How::Copied), statement: None };
        let read = KnownSource { source: SourceRef::uri("https://example.com/terms"), how: None, statement: None };
        let sentence = statements(&text).into_iter().next().map(|statement| StatementOrigin {
            id: statement.id,
            range: statement.range,
            made_by: Some((Actor::agent("mcp:claude", "Claude Code", Via::McpStdio, "device"), 1_790_000_000_000)),
            suggested_by: None,
            sources: vec![source, read],
            trust: StatementTrust::Untrusted,
            doubt: None,
        });
        Self { text, sentence }
    }
}

impl OverlayView for OriginDialog {
    fn show(&mut self, ctx: &egui::Context, ws: &mut Workspace, pal: &Palette) -> OverlayResult {
        let mut act = None;
        let mut close = self.sentence.is_none();
        dialog(ctx, "quire-sentence-origin", pal).show(ctx, |ui| {
            ui.set_width(CARD_WIDTH.min(ctx.content_rect().width() - space::PAGE * 2.0));
            panel_title(ui, "Where this sentence comes from", pal, |ui| close |= close_button(ui, "Close", pal).clicked());
            ui.add_space(space::BASE);
            if let Some(sentence) = &self.sentence {
                act = origin_card(ui, ws, &self.text, sentence, pal);
            }
        });
        if let Some(act) = act {
            apply(act, ws);
            close = true;
        }
        OverlayResult { close, ..OverlayResult::default() }
    }

    fn yields_to_capture(&self) -> bool {
        true
    }
}
