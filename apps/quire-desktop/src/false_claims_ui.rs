// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::Duration;

use egui::{Label, RichText, Ui};
use quire_app::false_claims::{Accused, ClaimStep, ClaimTopic, ClaimTrace, ClaimWork, FalseClaim, Resting, RestsBy};
use quire_app::{Command, Workspace};

use crate::design::access::Access as _;
use crate::design::icon::Icon;
use crate::design::parts::{close_button, dialog, empty_state, hint, panel_title, primary_button, section_title};
use crate::design::tokens::{font, space};
use crate::inbox_ui::review_ui::short_time;
use crate::overlays::{OverlayResult, OverlayView};
use crate::sentence_origin_ui::shortened;
use crate::theme::Palette;

const WIDTH: f32 = 560.0;
const LIST_HEIGHT: f32 = 340.0;
const LOOK_FOR_RESULT_EVERY: Duration = Duration::from_millis(60);

type Group = (&'static str, fn(&Resting) -> bool);

const GROUPS: &[Group] = &[
    ("The same sentence stands in", |resting| resting.by == RestsBy::SameWords),
    ("Written from it", |resting| resting.by != RestsBy::SameWords && !resting.is_a_maybe),
    ("May be written from it", |resting| resting.is_a_maybe),
];

enum Stage {
    Accusing { accused: Accused, instead: String },
    Tracing(FalseClaim),
    Traced { trace: ClaimTrace, correction: Correction },
    LoadingList,
    Listing(Vec<FalseClaim>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Correction {
    NotAsked,
    Suggested,
    NothingToCorrect,
}

enum Press {
    MarkFalse,
    Trace(Box<FalseClaim>),
    Open(Resting),
    StillTrue(Resting),
    Suggest,
    OpenInbox,
    TakeBack,
    ShowAll,
}

pub(crate) struct FalseClaimsDialog {
    stage: Stage,
    work: ClaimWork,
    problem: Option<String>,
}

impl FalseClaimsDialog {
    pub(crate) fn make(ws: &mut Workspace) -> Box<dyn OverlayView> {
        let mut dialog = Self::at(Stage::LoadingList);
        match ws.take_claim_topic() {
            Some(ClaimTopic::Accuse(accused)) => dialog.stage = Stage::Accusing { accused, instead: String::new() },
            Some(ClaimTopic::Trace(claim)) => dialog.trace(ws, *claim),
            None => dialog.list(ws),
        }
        Box::new(dialog)
    }

    const fn at(stage: Stage) -> Self {
        Self { stage, work: ClaimWork::new(), problem: None }
    }

    fn trace(&mut self, ws: &Workspace, claim: FalseClaim) {
        ws.trace_claim(claim.clone(), &mut self.work);
        self.stage = Stage::Tracing(claim);
    }

    fn list(&mut self, ws: &Workspace) {
        ws.list_false_claims(&mut self.work);
        self.stage = if self.work.busy() { Stage::LoadingList } else { Stage::Listing(Vec::new()) };
    }

    fn take_finished(&mut self, ws: &mut Workspace) {
        let Some(finished) = ws.finished_claim_step(&mut self.work) else { return };
        self.problem = None;
        match finished {
            Ok(ClaimStep::Traced(trace)) => self.stage = Stage::Traced { trace: *trace, correction: Correction::NotAsked },
            Ok(ClaimStep::CorrectionSuggested) => self.correction_is(Correction::Suggested),
            Ok(ClaimStep::NothingToCorrect) => self.correction_is(Correction::NothingToCorrect),
            Ok(ClaimStep::Listed(claims)) => self.stage = Stage::Listing(claims),
            Err(why) => self.problem = Some(why),
        }
    }

    const fn correction_is(&mut self, now: Correction) {
        if let Stage::Traced { correction, .. } = &mut self.stage {
            *correction = now;
        }
    }

    const fn title(&self) -> &'static str {
        match self.stage {
            Stage::Accusing { .. } => "This sentence is false",
            Stage::Tracing(_) | Stage::Traced { .. } => "What rests on this false sentence",
            Stage::LoadingList | Stage::Listing(_) => "Sentences marked false",
        }
    }

    fn content(&mut self, ui: &mut Ui, pal: &Palette) -> Option<Press> {
        match &mut self.stage {
            Stage::Accusing { accused, instead } => ask_what_is_true(ui, accused, instead, pal),
            Stage::Tracing(claim) => {
                show_claim(ui, claim, pal);
                hint(ui, "Looking through your notes…", pal);
                None
            }
            Stage::Traced { trace, correction } => show_trace(ui, trace, *correction, pal),
            Stage::LoadingList => {
                hint(ui, "Loading…", pal);
                None
            }
            Stage::Listing(claims) => list_claims(ui, claims, pal),
        }
    }

    fn act(&mut self, press: Press, ws: &mut Workspace) -> OverlayResult {
        let mut result = OverlayResult::default();
        match (press, &self.stage) {
            (Press::MarkFalse, Stage::Accusing { accused, instead }) => ws.mark_false(accused.clone(), instead.clone(), &mut self.work),
            (Press::StillTrue(resting), Stage::Traced { trace, .. }) => ws.say_still_true(trace.claim.clone(), resting, &mut self.work),
            (Press::Suggest, Stage::Traced { trace, .. }) => ws.suggest_correction(trace.claim.clone(), &mut self.work),
            (Press::TakeBack, Stage::Traced { trace, .. }) => ws.take_back_claim(trace.claim.clone(), &mut self.work),
            (Press::Trace(claim), _) => self.trace(ws, *claim),
            (Press::ShowAll, _) => self.list(ws),
            (Press::OpenInbox, _) => result = OverlayResult { close: true, run: Some(Command::OpenInbox), ..OverlayResult::default() },
            (Press::Open(resting), _) if ws.open_note(&resting.note).is_some() => {
                ws.jump_to_byte(resting.range.start);
                result = OverlayResult { close: true, jumped: true, ..OverlayResult::default() };
            }
            _ => {}
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn samples() -> Vec<(&'static str, Self)> {
        let (claims, resting) = sample_claims();
        let accused = Accused { note: "Refunds.md".into(), text: claims[0].words.clone(), range: 0..claims[0].words.len() };
        let trace = |resting: &[Resting]| ClaimTrace { claim: claims[0].clone(), resting: resting.to_vec() };
        let traced = |resting: &[Resting], correction| Self::at(Stage::Traced { trace: trace(resting), correction });
        vec![
            ("a false sentence: what is true?", Self::at(Stage::Accusing { accused, instead: String::new() })),
            ("a false sentence: what rests on it", traced(&resting, Correction::NotAsked)),
            ("a false sentence: correction suggested", traced(&resting[..1], Correction::Suggested)),
            ("a false sentence: nothing rests on it", traced(&[], Correction::NotAsked)),
            ("sentences marked false", Self::at(Stage::Listing(claims))),
            ("sentences marked false: none", Self::at(Stage::Listing(Vec::new()))),
        ]
    }
}

fn ask_what_is_true(ui: &mut Ui, accused: &Accused, instead: &mut String, pal: &Palette) -> Option<Press> {
    quote(ui, accused.words(), pal);
    ui.add_space(space::BASE);
    ui.label(RichText::new("What is true instead?").color(pal.text));
    let field =
        egui::TextEdit::multiline(instead).hint_text("Leave it empty if you don't know").desired_rows(2).desired_width(f32::INFINITY);
    ui.add(field).named("What is true instead?");
    ui.add_space(space::SNUG);
    hint(ui, "Your text stays as it is. Agents see the mark when they read this sentence, and can't write it again.", pal);
    ui.add_space(space::BASE);
    ui.add(primary_button("Mark as false", pal)).clicked().then_some(Press::MarkFalse)
}

fn show_claim(ui: &mut Ui, claim: &FalseClaim, pal: &Palette) {
    quote(ui, &claim.words, pal);
    if let Some(instead) = &claim.instead {
        ui.add(Label::new(RichText::new(format!("True instead: {instead}")).color(pal.added)).wrap());
    }
    let by = if claim.said_by.unverified { "Marked false by a command" } else { "You marked this false" };
    hint(ui, &format!("{by}, {}. {}", short_time(claim.at), claim.note), pal);
}

fn show_trace(ui: &mut Ui, trace: &ClaimTrace, correction: Correction, pal: &Palette) -> Option<Press> {
    show_claim(ui, &trace.claim, pal);
    let mut press = None;
    let list_height = LIST_HEIGHT.min(ui.ctx().content_rect().height() * 0.5);
    egui::ScrollArea::vertical().max_height(list_height).auto_shrink([false, true]).show(ui, |ui| {
        for (title, belongs) in GROUPS {
            let of_kind: Vec<&Resting> = trace.resting.iter().filter(|resting| belongs(resting)).collect();
            if of_kind.is_empty() {
                continue;
            }
            section_title(ui, title, pal);
            for (place, resting) in of_kind.into_iter().enumerate() {
                ui.push_id((title, place), |ui| press = show_resting(ui, resting, pal).or_else(|| press.take()));
            }
        }
    });
    ui.add_space(space::BASE);
    let limits = "Quire follows what was written while it kept a record. Older text is found only when it has the same words.";
    hint(ui, if trace.resting.is_empty() { "Nothing in your notes is known to rest on it." } else { limits }, pal);
    ui.add_space(space::BASE);
    ui.horizontal_wrapped(|ui| {
        press = footer(ui, trace, correction, pal).or_else(|| press.take());
    });
    press
}

fn footer(ui: &mut Ui, trace: &ClaimTrace, correction: Correction, pal: &Palette) -> Option<Press> {
    let mut press = None;
    let can_be_replaced = trace.resting.iter().any(|resting| resting.by == RestsBy::SameWords);
    match correction {
        Correction::NotAsked if can_be_replaced => {
            let label = if trace.claim.instead.is_some() { "Suggest the correction" } else { "Suggest removing it" };
            let button = ui.add(primary_button(label, pal)).on_hover_text("You review it in the Inbox before anything changes");
            press = button.clicked().then_some(Press::Suggest);
        }
        Correction::NotAsked => {}
        Correction::Suggested => {
            hint(ui, "The correction waits in the Inbox.", pal);
            press = ui.add(primary_button("Review it", pal)).clicked().then_some(Press::OpenInbox);
        }
        Correction::NothingToCorrect => {
            hint(ui, "It stands only where Quire doesn't replace text: sources in raw, tables, code or properties.", pal);
        }
    }
    if ui.button("It isn't false").on_hover_text("Takes the mark back").clicked() {
        press = Some(Press::TakeBack);
    }
    if ui.button("All marked sentences").clicked() {
        press = Some(Press::ShowAll);
    }
    press
}

fn show_resting(ui: &mut Ui, resting: &Resting, pal: &Palette) -> Option<Press> {
    let mut press = None;
    ui.spacing_mut().item_spacing.y = space::HAIR;
    ui.horizontal_wrapped(|ui| {
        if ui.link(RichText::new(format!("{}, line {}", resting.note, resting.line)).size(font::SMALL)).clicked() {
            press = Some(Press::Open(resting.clone()));
        }
        let can_still_hold = resting.by != RestsBy::SameWords;
        if can_still_hold && ui.small_button("Still true").on_hover_text("It holds without the false sentence").clicked() {
            press = Some(Press::StillTrue(resting.clone()));
        }
    });
    ui.add(Label::new(RichText::new(shortened(&resting.words)).color(pal.text)).wrap());
    ui.add_space(space::SNUG);
    press
}

fn list_claims(ui: &mut Ui, claims: &[FalseClaim], pal: &Palette) -> Option<Press> {
    if claims.is_empty() {
        let how = "Put the caret in a wrong sentence and choose “This sentence is false…”. Quire finds what was written from it.";
        empty_state(ui, Icon::Flag, "Nothing is marked false", how, pal);
        return None;
    }
    let mut press = None;
    let list_height = LIST_HEIGHT.min(ui.ctx().content_rect().height() * 0.5);
    egui::ScrollArea::vertical().max_height(list_height).auto_shrink([false, true]).show(ui, |ui| {
        for (place, claim) in claims.iter().enumerate() {
            if place > 0 {
                ui.separator();
            }
            ui.push_id(place, |ui| {
                show_claim(ui, claim, pal);
                if ui.button("What rests on it").clicked() {
                    press = Some(Press::Trace(Box::new(claim.clone())));
                }
            });
        }
    });
    press
}

fn quote(ui: &mut Ui, words: &str, pal: &Palette) {
    ui.add(Label::new(RichText::new(format!("“{}”", shortened(words))).color(pal.strong)).wrap());
}

impl OverlayView for FalseClaimsDialog {
    fn show(&mut self, ctx: &egui::Context, ws: &mut Workspace, pal: &Palette) -> OverlayResult {
        self.take_finished(ws);
        if self.work.busy() {
            ctx.request_repaint_after(LOOK_FOR_RESULT_EVERY);
        }
        let (mut close, mut press) = (false, None);
        dialog(ctx, "quire-false-claims", pal).show(ctx, |ui| {
            ui.set_width(WIDTH.min(ctx.content_rect().width() - space::PAGE * 2.0));
            panel_title(ui, self.title(), pal, |ui| close = close_button(ui, "Close", pal).clicked());
            ui.add_space(space::BASE);
            if let Some(problem) = &self.problem {
                ui.add(Label::new(RichText::new(problem).color(pal.danger)).wrap());
            }
            let waiting = self.work.busy();
            press = ui.add_enabled_ui(!waiting, |ui| self.content(ui, pal)).inner;
        });
        let mut result = press.map_or_default(|press| self.act(press, ws));
        result.close |= close;
        result
    }

    fn yields_to_capture(&self) -> bool {
        true
    }
}

#[cfg(test)]
fn sample_claims() -> (Vec<FalseClaim>, Vec<Resting>) {
    use quire_app::agent::{Actor, AgentStore, Change, ChangeSet, DeviceInfo, FixedClock, SourceRef, Via};
    let claim = "Refunds take thirty days to arrive.";
    let vault = quire_app::vault::Vault::in_memory(&[
        ("Refunds.md", &format!("# Refunds\n\n{claim}\n")),
        ("Ropes.md", "A rope is always slower than a gap buffer, whatever the size of the text is.\n"),
    ]);
    let clock = FixedClock::new(1_790_000_000_000);
    let device = DeviceInfo { id: "device".into(), name: "Device".into() };
    let store = AgentStore::open(&vault, device, std::sync::Arc::<FixedClock>::clone(&clock));
    let agent = Actor::agent("mcp:claude", "Claude Code", Via::McpStdio, "device");
    let write = |path: &str, text: &str, sources: Vec<SourceRef>| {
        clock.advance(10_000);
        let change = Change::Create { path: path.into(), text: text.into() };
        store.submit(&agent, ChangeSet { sources, ..ChangeSet::one(change) }).unwrap();
    };
    let refunds = || SourceRef { quote: Some(claim.into()), ..SourceRef::note(&"Refunds.md".into()) };
    write("wiki/Customer promises.md", "We tell customers that their money is back within a month of the return.\n", vec![refunds()]);
    store.gave(&agent, &"Refunds.md".into(), &vault.read(&"Refunds.md".into()).unwrap());
    write("wiki/Support answers.md", "Say that refunds need up to thirty days, and longer around the holidays.\n", vec![]);
    let mark = |path: &str, words: &str, instead: Option<&str>| {
        let text = vault.read(&path.into()).unwrap();
        store.mark_false(&path.into(), &text, text.find(words).unwrap(), instead).unwrap()
    };
    let refunds = mark("Refunds.md", claim, Some("Refunds take five days to arrive."));
    let resting = store.what_rests_on(&refunds);
    (vec![refunds, mark("Ropes.md", "A rope", None)], resting)
}
