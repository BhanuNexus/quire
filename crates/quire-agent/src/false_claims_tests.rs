// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;

use quire_vault::Vault;

use super::*;
use crate::*;

const CLAIM: &str = "Refunds take thirty days to arrive.";
const TRUE: &str = "Refunds take five days to arrive.";

struct Desk {
    vault: Vault,
    store: AgentStore,
    clock: Arc<FixedClock>,
}

impl Desk {
    fn new(notes: &[(&str, &str)]) -> Self {
        let clock = FixedClock::new(1_793_000_000_000);
        let vault = Vault::in_memory(notes);
        let device = DeviceInfo { id: "d_test".into(), name: "Test".into() };
        let store = AgentStore::open(&vault, device, Arc::<FixedClock>::clone(&clock));
        Self { vault, store, clock }
    }

    fn read(&self, path: &str) -> String {
        self.vault.read(&path.into()).unwrap()
    }

    fn writes(&self, path: &str, text: &str, sources: Vec<SourceRef>) {
        self.clock.advance(1_000);
        let (path, text) = (NotePath::new(path), text.to_string());
        let change = if self.vault.exists(&path) { Change::Edit { path, new_text: text } } else { Change::Create { path, text } };
        let done = self.store.submit(&claude(), ChangeSet { sources, ..ChangeSet::one(change) }).unwrap();
        assert!(matches!(done, SubmitOutcome::Applied { .. }), "{done:?}");
    }

    fn mark(&self, path: &str, instead: Option<&str>) -> FalseClaim {
        self.clock.advance(1_000);
        let text = self.read(path);
        let at = text.find("thirty").unwrap();
        self.store.mark_false(&path.into(), &text, at, instead).unwrap()
    }

    fn resting(&self, claim: &FalseClaim) -> Vec<(String, RestsBy, String)> {
        self.store.what_rests_on(claim).into_iter().map(|r| (r.note.to_string(), r.by, r.words)).collect()
    }
}

fn claude() -> Actor {
    Actor::agent("mcp:claude", "Claude", Via::McpStdio, "d_test")
}

fn named(note: &str, quote: Option<&str>) -> SourceRef {
    SourceRef { quote: quote.map(str::to_string), ..SourceRef::note(&note.into()) }
}

fn found(note: &str, by: RestsBy, words: &str) -> (String, RestsBy, String) {
    (note.into(), by, words.into())
}

#[test]
fn what_was_built_on_a_claim_is_found_step_by_step() {
    let d = Desk::new(&[
        ("Facts.md", &format!("{CLAIM}\n\nRopes need care in winter.\n")),
        ("Mine.md", &format!("I wrote: yes.\n\n{CLAIM}\n")),
    ]);
    d.writes("wiki/Plan.md", "We promise customers a month.\n", vec![named("Facts.md", Some(CLAIM))]);
    d.writes("wiki/Budget.md", "Cash must cover the whole month.\n", vec![named("wiki/Plan.md", None)]);
    d.writes("wiki/Support.md", "Say that refunds take a month.\n", vec![named("wiki/Plan.md", None)]);
    d.writes("wiki/Ropes.md", "Store every rope in a dry place.\n", vec![named("Facts.md", Some("Ropes need care in winter."))]);
    let claim = d.mark("Facts.md", None);
    assert_eq!(
        d.resting(&claim),
        [
            found("Facts.md", RestsBy::SameWords, CLAIM),
            found("Mine.md", RestsBy::SameWords, CLAIM),
            found("wiki/Plan.md", RestsBy::NamingIt, "We promise customers a month."),
            found("wiki/Support.md", RestsBy::NamingItsNote, "Say that refunds take a month."),
            found("wiki/Budget.md", RestsBy::NamingItsNote, "Cash must cover the whole month."),
        ]
    );
    let marked = |path: &str| d.store.doubts_in(&path.into(), &d.read(path)).len();
    assert_eq!((marked("wiki/Plan.md"), marked("wiki/Support.md"), marked("wiki/Budget.md")), (1, 1, 0), "a maybe is no mark");
}

#[test]
fn what_was_only_read_counts_when_it_speaks_of_the_same_things() {
    let d = Desk::new(&[("Facts.md", &format!("{CLAIM}\n"))]);
    d.store.gave(&claude(), &"Facts.md".into(), &d.read("Facts.md"));
    d.writes("wiki/A.md", "Tell people that refunds arrive within a month.\n\nOur office is painted blue.\n", vec![]);
    let claim = d.mark("Facts.md", None);
    let may_rest = found("wiki/A.md", RestsBy::ReadingIt, "Tell people that refunds arrive within a month.");
    assert_eq!(d.resting(&claim), [found("Facts.md", RestsBy::SameWords, CLAIM), may_rest]);
    assert_eq!(d.store.doubts_in(&"wiki/A.md".into(), &d.read("wiki/A.md")), [], "a maybe is no mark");
}

#[test]
fn a_rewording_from_before_still_counts_and_a_correction_does_not() {
    let d = Desk::new(&[]);
    d.writes("wiki/A.md", &format!("{CLAIM}\n"), vec![]);
    let text = d.read("wiki/A.md");
    d.writes("wiki/A.md", "All refunds take thirty days to arrive here.\n", vec![]);
    d.clock.advance(1_000);
    let claim = d.store.mark_false(&"wiki/A.md".into(), &text, 3, None).unwrap();
    assert_eq!(d.resting(&claim), [found("wiki/A.md", RestsBy::Reworded, "All refunds take thirty days to arrive here.")]);
    d.writes("wiki/A.md", "All refunds take five days to arrive here.\n", vec![]);
    assert_eq!(d.resting(&claim), []);
}

#[test]
fn an_agent_is_told_and_cannot_write_the_claim_again() {
    let d = Desk::new(&[("Facts.md", &format!("{CLAIM}\n"))]);
    d.writes("wiki/Plan.md", "We promise customers a month.\n", vec![named("Facts.md", Some(CLAIM))]);
    let claim = d.mark("Facts.md", Some(TRUE));
    let doubts = |path: &str| d.store.doubts_in(&path.into(), &d.read(path)).into_iter().map(|(_, doubt)| doubt).collect::<Vec<_>>();
    assert_eq!(doubts("Facts.md"), [Doubt::False(claim.clone())]);
    assert_eq!(doubts("wiki/Plan.md"), [Doubt::RestsOn(claim.clone())]);
    let again = Change::Create { path: "wiki/B.md".into(), text: format!("# B\n\n{CLAIM}\n") };
    let refused = d.store.submit(&claude(), ChangeSet::one(again.clone())).unwrap_err();
    assert_eq!((refused.code(), refused.to_json()["instead"].as_str()), ("false_claim", Some(TRUE)));
    d.store.take_back_claim(&claim).unwrap();
    assert!(d.store.submit(&claude(), ChangeSet::one(again)).is_ok());
    assert_eq!((doubts("wiki/Plan.md"), d.store.false_claims()), (vec![], vec![]));
}

#[test]
fn the_person_can_say_a_sentence_still_holds() {
    let d = Desk::new(&[("Facts.md", &format!("{CLAIM}\n"))]);
    d.writes("wiki/Plan.md", "We promise customers a month.\n", vec![named("Facts.md", Some(CLAIM))]);
    let claim = d.mark("Facts.md", None);
    let plan = d.store.what_rests_on(&claim).pop().unwrap();
    d.store.say_still_true(&claim, &plan.note, &plan.statement).unwrap();
    assert_eq!(d.resting(&claim), [found("Facts.md", RestsBy::SameWords, CLAIM)]);
    assert_eq!(d.store.doubts_in(&"wiki/Plan.md".into(), &d.read("wiki/Plan.md")), []);
}

#[test]
fn a_command_can_raise_doubt_and_cannot_end_the_persons() {
    let d = Desk::new(&[("Facts.md", &format!("{CLAIM}\n"))]);
    let by_person = d.mark("Facts.md", None);
    d.store.decided_from_command_line();
    assert!(d.store.take_back_claim(&by_person).is_err());
    assert!(d.store.mark_false(&"Facts.md".into(), CLAIM, 0, None).is_err(), "nor replace it with one of its own");
    let d = Desk::new(&[("Facts.md", &format!("{CLAIM}\n"))]);
    d.store.decided_from_command_line();
    let by_command = d.mark("Facts.md", None);
    assert!(by_command.said_by.unverified);
    d.store.take_back_claim(&by_command).unwrap();
    assert_eq!(d.store.false_claims(), []);
}

#[test]
fn the_correction_is_a_suggestion_and_leaves_sources_alone() {
    let facts = format!("# Facts\n\n- {CLAIM}\n- Ropes hold.\n");
    let d = Desk::new(&[("Facts.md", &facts), ("raw/page.md", &format!("{CLAIM}\n"))]);
    for (instead, after) in [(Some(TRUE), format!("# Facts\n\n- {TRUE}\n- Ropes hold.\n")), (None, "# Facts\n\n- Ropes hold.\n".into())] {
        let claim = d.mark("Facts.md", instead);
        let id = d.store.suggest_correction(&claim).unwrap().unwrap();
        assert_eq!(d.read("Facts.md"), facts, "only suggested");
        let suggested = d.store.proposal(&id).unwrap();
        assert_eq!((suggested.changes.len(), suggested.changes[0].new_text.as_deref()), (1, Some(after.as_str())));
    }
}

#[test]
fn taking_a_sentence_out_leaves_no_gap() {
    for (text, cut, left) in [
        ("One is here. Two is here. Three.\n", "Two is here.", "One is here. Three.\n"),
        ("One is here. Two is here.\n", "Two is here.", "One is here.\n"),
        ("Two is here. Three.\n", "Two is here.", "Three.\n"),
        ("A.\n\nTwo is here.\n\nB.\n", "Two is here.", "A.\n\nB.\n"),
        ("1. Two is here.\n2. B.\n", "Two is here.", "2. B.\n"),
        ("Two is here.", "Two is here.", ""),
        ("- [x] Two is here.\n- B.\n", "Two is here.", "- B.\n"),
        ("> 1. Two is here.\n> 2. B.\n", "Two is here.", "> 2. B.\n"),
    ] {
        let start = text.find(cut).unwrap();
        assert_eq!(without(text, start..start + cut.len()), left, "{text:?}");
    }
}

#[test]
fn a_rewording_is_on_record_even_when_its_writer_had_read_the_claim() {
    let d = Desk::new(&[("Facts.md", &format!("{CLAIM}\n"))]);
    d.writes("wiki/Plan.md", "We promise all our customers a month.\n", vec![named("Facts.md", Some(CLAIM))]);
    d.store.gave(&claude(), &"Facts.md".into(), &d.read("Facts.md"));
    d.writes("wiki/Plan.md", "We promise all our kind customers a month.\n", vec![]);
    let claim = d.mark("Facts.md", None);
    let reworded = found("wiki/Plan.md", RestsBy::Reworded, "We promise all our kind customers a month.");
    assert_eq!(d.resting(&claim), [found("Facts.md", RestsBy::SameWords, CLAIM), reworded]);
}

#[test]
fn saying_later_what_is_true_keeps_the_mark_and_what_was_repaired() {
    let d = Desk::new(&[]);
    d.writes("wiki/A.md", &format!("{CLAIM}\n"), vec![]);
    let text = d.read("wiki/A.md");
    let claim = d.mark("wiki/A.md", None);
    d.writes("wiki/A.md", &format!("{TRUE}\n"), vec![]);
    d.clock.advance(1_000);
    let again = d.store.mark_false(&"wiki/A.md".into(), &text, 3, Some(TRUE)).unwrap();
    assert_eq!((&again.id, again.at, again.instead.as_deref()), (&claim.id, claim.at, Some(TRUE)));
    assert_eq!(d.resting(&again), []);
}

#[test]
fn a_mark_follows_its_note_when_the_note_is_renamed() {
    let d = Desk::new(&[]);
    d.writes("wiki/Facts.md", "Takes thirty days.\n", vec![]);
    d.mark("wiki/Facts.md", None);
    let (from, to) = (NotePath::new("wiki/Facts.md"), NotePath::new("wiki/Old facts.md"));
    d.store.submit(&claude(), ChangeSet::one(Change::Rename { from, to: to.clone(), update_links: false })).unwrap();
    assert_eq!(d.store.false_claims()[0].note, to);
    assert_eq!(d.store.doubts_in(&to, &d.read(to.as_str())).len(), 1);
}

#[test]
fn a_correction_keeps_front_matter_tables_and_code_as_they_are() {
    let claim = "Refunds take thirty days to arrive.";
    for untouched in [format!("---\nsummary: {claim}\n---\n"), format!("| {claim} | yes |\n"), format!("```\n{claim}\n```\n")] {
        let d = Desk::new(&[("A.md", &untouched)]);
        let marked = d.mark("A.md", Some(TRUE));
        assert_eq!(d.store.suggest_correction(&marked).unwrap(), None, "{untouched}");
    }
}

#[test]
fn the_second_of_two_sentences_without_a_space_between_can_be_marked() {
    let text = "绳子不会断。退款需要三十天。\n";
    let d = Desk::new(&[("A.md", text)]);
    let claim = d.store.mark_false(&"A.md".into(), text, text.find('退').unwrap(), None).unwrap();
    assert_eq!(claim.words, "退款需要三十天。");
}

#[test]
fn the_true_sentence_never_rests_on_the_false_one() {
    let d = Desk::new(&[("raw/Facts.md", &format!("{CLAIM}\n"))]);
    d.writes("wiki/Corrected.md", &format!("{CLAIM}\n"), vec![]);
    d.writes("wiki/Corrected.md", &format!("{TRUE}\n"), vec![]);
    d.writes("wiki/Plan.md", "We promise customers a month.\n", vec![named("raw/Facts.md", Some(CLAIM))]);
    let claim = d.mark("raw/Facts.md", Some(TRUE));
    d.writes("wiki/Plan.md", &format!("{TRUE}\n"), vec![named("raw/Facts.md", Some(CLAIM))]);
    assert_eq!(d.resting(&claim), [found("raw/Facts.md", RestsBy::SameWords, CLAIM)]);
    for note in ["wiki/Corrected.md", "wiki/Plan.md"] {
        assert_eq!(d.store.doubts_in(&note.into(), &d.read(note)), [], "{note}");
    }
}

#[test]
fn short_words_named_in_another_note_are_another_sentence() {
    let d = Desk::new(&[("A.md", "Takes thirty days.\n"), ("B.md", "Takes thirty days.\n")]);
    d.writes("wiki/Ropes.md", "Drying a rope needs a month.\n", vec![named("B.md", Some("Takes thirty days."))]);
    d.writes("wiki/Refunds.md", "Money comes back in a month.\n", vec![named("A.md", Some("Takes thirty days."))]);
    let claim = d.mark("A.md", None);
    let notes: Vec<String> = d.resting(&claim).into_iter().map(|(note, ..)| note).collect();
    assert_eq!(notes, ["A.md", "wiki/Refunds.md"]);
}

#[test]
fn what_rests_on_a_sentence_that_still_holds_is_left_alone() {
    let d = Desk::new(&[("Facts.md", &format!("{CLAIM}\n"))]);
    let promise = "We promise all our customers a month.";
    d.writes("wiki/Plan.md", &format!("{promise}\n"), vec![named("Facts.md", Some(CLAIM))]);
    d.writes("wiki/Budget.md", "Cash must cover the whole month.\n", vec![named("wiki/Plan.md", Some(promise))]);
    let claim = d.mark("Facts.md", None);
    let resting = d.store.what_rests_on(&claim);
    assert_eq!(resting.len(), 3);
    let plan = resting.iter().find(|r| r.note.as_str() == "wiki/Plan.md").unwrap();
    d.store.say_still_true(&claim, &plan.note, &plan.statement).unwrap();
    assert_eq!(d.resting(&claim), [found("Facts.md", RestsBy::SameWords, CLAIM)]);
    assert_eq!(d.store.doubts_in(&"wiki/Budget.md".into(), &d.read("wiki/Budget.md")), []);
}

#[test]
fn a_heading_is_neither_what_a_quote_names_nor_what_rests_on_it() {
    let d = Desk::new(&[("Facts.md", &format!("# Refunds\n\n{CLAIM}\n"))]);
    d.writes("wiki/Plan.md", "# Our promises\n\nWe promise customers a month.\n", vec![named("Facts.md", Some(CLAIM))]);
    let claim = d.mark("Facts.md", None);
    let plan = found("wiki/Plan.md", RestsBy::NamingIt, "We promise customers a month.");
    assert_eq!(d.resting(&claim), [found("Facts.md", RestsBy::SameWords, CLAIM), plan]);
}

#[test]
fn a_sentence_below_a_line_that_ends_in_a_hash_is_no_heading() {
    let d = Desk::new(&[("Facts.md", &format!("{CLAIM}\n"))]);
    for (note, above) in [("wiki/A.md", "## Promises ##\n\n"), ("wiki/B.md", "We use C#\n\n")] {
        d.writes(note, &format!("{above}We promise customers a month.\n"), vec![named("Facts.md", Some(CLAIM))]);
    }
    d.mark("Facts.md", None);
    for note in ["wiki/A.md", "wiki/B.md"] {
        let text = d.read(note);
        let doubtful: Vec<&str> = d.store.doubts_in(&note.into(), &text).into_iter().map(|(range, _)| &text[range]).collect();
        assert!(doubtful.contains(&"We promise customers a month."), "{note}: {doubtful:?}");
    }
}

#[test]
fn what_named_a_note_is_found_after_the_note_is_renamed() {
    let d = Desk::new(&[]);
    d.writes("wiki/Facts.md", "Takes thirty days.\n", vec![]);
    d.writes("wiki/Plan.md", "We promise customers a month.\n", vec![named("wiki/Facts.md", Some("Takes thirty days."))]);
    d.writes("wiki/Support.md", "It takes thirty days at most.\n", vec![named("wiki/Facts.md", None)]);
    let (from, to) = (NotePath::new("wiki/Facts.md"), NotePath::new("wiki/Old facts.md"));
    d.store.submit(&claude(), ChangeSet::one(Change::Rename { from, to, update_links: false })).unwrap();
    let claim = d.mark("wiki/Old facts.md", None);
    let notes: Vec<String> = d.resting(&claim).into_iter().map(|(note, ..)| note).collect();
    assert_eq!(notes, ["wiki/Old facts.md", "wiki/Plan.md", "wiki/Support.md"]);
}
