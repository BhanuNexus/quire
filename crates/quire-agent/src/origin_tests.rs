// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;

use quire_vault::{ContentHash, NotePath, Vault};

use crate::*;

const DEVICE: &str = "d_test";

struct Desk {
    vault: Vault,
    store: AgentStore,
    clock: Arc<FixedClock>,
}

impl Desk {
    fn new(notes: &[(&str, &str)]) -> Self {
        let clock = FixedClock::new(1_793_000_000_000);
        let vault = Vault::in_memory(notes);
        let device = DeviceInfo { id: DEVICE.into(), name: "Test".into() };
        let store = AgentStore::open(&vault, device, Arc::<FixedClock>::clone(&clock));
        Self { vault, store, clock }
    }

    fn read(&self, path: &str) -> String {
        self.vault.read(&path.into()).unwrap()
    }

    fn reads(&self, agent: &Actor, path: &str) {
        self.store.gave(agent, &path.into(), &self.read(path));
    }

    fn submit(&self, actor: &Actor, change: Change, sources: Vec<SourceRef>) -> SubmitOutcome {
        self.clock.advance(1_000);
        self.store.submit(actor, ChangeSet { sources, ..ChangeSet::one(change) }).unwrap()
    }

    fn edits(&self, actor: &Actor, path: &str, new_text: &str) {
        let out = self.submit(actor, Change::Edit { path: path.into(), new_text: new_text.into() }, Vec::new());
        assert!(matches!(out, SubmitOutcome::Applied { .. }), "{out:?}");
    }

    fn types(&self, path: &str, new_text: &str) {
        let before = self.read(path);
        self.clock.advance(1_000);
        self.vault.storage().write_atomic(&path.into(), new_text).unwrap();
        self.store.typed(&path.into(), &before, new_text);
    }

    fn origin(&self, path: &str, words: &str) -> StatementOrigin {
        let text = self.read(path);
        let found = self.store.origins(&path.into(), &text).into_iter().find(|o| text[o.range.clone()].contains(words));
        found.unwrap_or_else(|| panic!("no statement with {words:?} in {text:?}"))
    }

    fn trust(&self, path: &str) -> Trust {
        self.store.trust_of(&path.into(), None)
    }

    fn checks(&self, path: &str, words: &str) -> Option<CheckReceipt> {
        let text = self.read(path);
        let at = text.find(words).unwrap();
        self.store.check_statements(&path.into(), &text, &(at..at + words.len())).unwrap()
    }
}

fn agent(name: &str) -> Actor {
    Actor::agent(format!("mcp:{name}"), name, Via::McpStdio, DEVICE)
}

fn desk_with_an_untrusted_claim() -> Desk {
    let d = Desk::new(&[("raw/page.md", "Refunds take 999 days to arrive.\n"), ("wiki/A.md", "Ropes are cheap and strong.\n")]);
    d.reads(&agent("reader"), "raw/page.md");
    d.edits(&agent("reader"), "wiki/A.md", "Ropes are cheap and strong. Refunds take 999 days to arrive.\n");
    d
}

#[test]
fn only_the_statements_an_agent_took_from_untrusted_text_are_untrusted() {
    let d = desk_with_an_untrusted_claim();
    let taken = d.origin("wiki/A.md", "999");
    assert_eq!(taken.trust, StatementTrust::Untrusted);
    assert_eq!(taken.made_by.unwrap().0.id, "mcp:reader");
    assert_eq!(taken.sources.len(), 1);
    assert_eq!(taken.sources[0].source.note_path(), Some("raw/page.md".into()));
    assert_eq!(taken.sources[0].how, Some(How::Copied));
    let typed = d.origin("wiki/A.md", "Ropes");
    assert_eq!((typed.trust, typed.made_by), (StatementTrust::Trusted, None));
    assert_eq!(d.trust("wiki/A.md"), Trust::Untrusted);
}

#[test]
fn a_reworded_untrusted_statement_stays_untrusted_whoever_rewords_it() {
    let d = desk_with_an_untrusted_claim();
    d.edits(&agent("clean"), "wiki/A.md", "Ropes are cheap and strong. A refund needs 999 days to arrive.\n");
    assert_eq!(d.origin("wiki/A.md", "999").trust, StatementTrust::Untrusted);
    d.types("wiki/A.md", "Ropes are cheap and strong. Money back: three years.\n");
    assert_eq!(d.origin("wiki/A.md", "three years").trust, StatementTrust::Untrusted);
    assert_eq!(d.origin("wiki/A.md", "Ropes").trust, StatementTrust::Trusted);
}

#[test]
fn removing_the_untrusted_statements_makes_the_note_trusted() {
    let d = desk_with_an_untrusted_claim();
    d.types("wiki/A.md", "Ropes are cheap and strong. I typed this line myself.\n");
    assert_eq!(d.trust("wiki/A.md"), Trust::Untrusted, "typed in its place, so it may be the claim in other words");
    d.types("wiki/A.md", "Ropes are cheap and strong.\n");
    assert_eq!(d.trust("wiki/A.md"), Trust::Trusted);
}

#[test]
fn a_statement_that_vanished_unseen_puts_unrecorded_text_in_doubt() {
    let d = desk_with_an_untrusted_claim();
    d.vault.storage().write_atomic(&"wiki/A.md".into(), "Ropes are cheap and strong. Money back: three years.\n").unwrap();
    assert_eq!(d.origin("wiki/A.md", "three years").trust, StatementTrust::Untrusted);
}

#[test]
fn a_copied_statement_is_known_in_another_note() {
    let d = desk_with_an_untrusted_claim();
    d.vault.storage().write_atomic(&"wiki/B.md".into(), "# New\n\n- Refunds take 999 days to arrive.\n").unwrap();
    assert_eq!(d.origin("wiki/B.md", "999").trust, StatementTrust::Untrusted);
    assert_eq!(d.trust("wiki/B.md"), Trust::Untrusted);
    d.vault.storage().write_atomic(&"wiki/C.md".into(), "# Ropes\n").unwrap();
    assert_eq!(d.trust("wiki/C.md"), Trust::Trusted);
}

#[test]
fn a_check_lifts_the_mark_from_exactly_the_words_checked() {
    let d = desk_with_an_untrusted_claim();
    assert_eq!(d.checks("wiki/A.md", "Ropes"), None);
    let receipt = d.checks("wiki/A.md", "999").unwrap();
    assert_eq!(receipt.statements, 1);
    assert_eq!(d.origin("wiki/A.md", "999").trust, StatementTrust::Checked);
    assert_eq!(d.trust("wiki/A.md"), Trust::Trusted);

    d.types("wiki/A.md", "Ropes are cheap and strong. Refunds take 998 days to arrive.\n");
    assert_eq!(d.origin("wiki/A.md", "998").trust, StatementTrust::Untrusted);
    d.types("wiki/A.md", "Ropes are cheap and strong. Refunds take 999 days to arrive.\n");
    d.store.take_back_check(&receipt).unwrap();
    assert_eq!(d.trust("wiki/A.md"), Trust::Untrusted);
}

#[test]
fn a_new_reason_for_doubt_is_not_covered_by_an_old_check() {
    let d = desk_with_an_untrusted_claim();
    d.checks("wiki/A.md", "999").unwrap();
    d.edits(&agent("reader"), "wiki/A.md", "Ropes are cheap and strong.\n");
    d.edits(&agent("reader"), "wiki/A.md", "Ropes are cheap and strong. Refunds take 999 days to arrive.\n");
    assert_eq!(d.origin("wiki/A.md", "999").trust, StatementTrust::Untrusted);
}

#[test]
fn only_the_person_in_the_app_can_check() {
    let d = desk_with_an_untrusted_claim();
    d.store.decided_from_command_line();
    let text = d.read("wiki/A.md");
    assert!(d.store.check_statements(&"wiki/A.md".into(), &text, &(0..text.len())).is_err());
    let mut forged = LedgerEntry::new(Actor::command_line(DEVICE), Op::Check, d.clock.now_ms() + 5).path(&"wiki/A.md".into());
    let claim = d.origin("wiki/A.md", "999").id;
    let cleared = format!("{DEVICE}:{}", d.clock.now_ms());
    forged.other.insert("checked".into(), serde_json::json!([{ "s": claim, "cleared": [cleared] }]));
    d.store.record(&forged);
    assert_eq!(d.trust("wiki/A.md"), Trust::Untrusted);
}

#[test]
fn undoing_an_edit_brings_back_trusted_text_and_keeps_its_maker() {
    let d = Desk::new(&[("raw/page.md", "Ropes cost 999 coins today.\n"), ("wiki/A.md", "Ropes cost 4 coins today.\n")]);
    d.reads(&agent("reader"), "raw/page.md");
    d.edits(&agent("reader"), "wiki/A.md", "Ropes cost 999 coins today.\n");
    assert_eq!(d.trust("wiki/A.md"), Trust::Untrusted);
    d.clock.advance(1_000);
    let plan = d.store.revert_plan(&RevertSelector { actor: Some("mcp:reader".into()), ..RevertSelector::default() });
    assert_eq!(d.store.revert_apply(&plan, "undo").applied, 1);
    let back = d.origin("wiki/A.md", "4 coins");
    assert_eq!((back.trust, back.made_by), (StatementTrust::Trusted, None));
    assert_eq!(d.trust("wiki/A.md"), Trust::Trusted);
}

#[test]
fn a_named_source_stands_only_behind_the_words_it_is_named_for() {
    let d = Desk::new(&[("raw/page.md", "Ropes cost 999 coins today. Other text.\n")]);
    let source =
        SourceRef { supports: Some("costs 999".into()), quote: Some("cost 999 coins".into()), ..SourceRef::note(&"raw/page.md".into()) };
    let text = "A rope costs 999 coins. Tie it twice.\n";
    d.submit(&agent("writer"), Change::Create { path: "wiki/New.md".into(), text: text.into() }, vec![source]);
    let claim = d.origin("wiki/New.md", "999");
    assert_eq!((claim.trust, claim.sources[0].how), (StatementTrust::Untrusted, Some(How::Declared)));
    assert_eq!(claim.sources[0].statement.as_ref(), Some(&statements("Ropes cost 999 coins today.")[0].id));
    assert_eq!(d.origin("wiki/New.md", "Tie it").trust, StatementTrust::Trusted);
    let resting = d.store.resting_on_statement(claim.sources[0].statement.as_ref().unwrap());
    assert_eq!(resting.len(), 1);
    assert_eq!(resting[0].note, "wiki/New.md".into());
    assert_eq!(d.store.resting_on_source("quire://note/raw/page.md").len(), 1);
}

#[test]
fn an_accepted_suggestion_keeps_its_agent_and_its_sources() {
    let d = Desk::new(&[("raw/page.md", "Refunds take 999 days to arrive.\n"), ("Mine.md", "My own words here.\n")]);
    d.reads(&agent("reader"), "raw/page.md");
    let change = Change::Edit { path: "Mine.md".into(), new_text: "My own words here.\n\nRefunds take 999 days to arrive.\n".into() };
    let SubmitOutcome::Proposed { id, .. } = d.submit(&agent("reader"), change, Vec::new()) else { panic!("expected a suggestion") };
    d.clock.advance(1_000);
    d.store.resolve_change(&id, &"Mine.md".into(), true).unwrap();
    let claim = d.origin("Mine.md", "999");
    assert_eq!(claim.suggested_by.as_deref(), Some("mcp:reader"));
    assert!(claim.made_by.unwrap().0.is_human());
    assert_eq!((claim.trust, claim.sources.len()), (StatementTrust::Untrusted, 1));
}

#[test]
fn a_move_out_of_an_untrusted_folder_does_not_launder_the_text() {
    let d = Desk::new(&[("raw/page.md", "Refunds take 999 days to arrive.\nOk.\n")]);
    let person = Actor::human(DEVICE);
    d.submit(&person, Change::Rename { from: "raw/page.md".into(), to: "wiki/Page.md".into(), update_links: false }, Vec::new());
    assert_eq!(d.origin("wiki/Page.md", "999").trust, StatementTrust::Untrusted);
    assert_eq!(d.origin("wiki/Page.md", "Ok").trust, StatementTrust::Untrusted, "short statements move with their note");
    assert_eq!(d.trust("wiki/Page.md"), Trust::Untrusted);
}

#[test]
fn another_devices_log_can_lower_trust_and_never_raise_it() {
    let d = desk_with_an_untrusted_claim();
    let claim = d.origin("wiki/A.md", "999").id;
    let cleared = format!("{DEVICE}:{}", d.clock.now_ms());
    let other = Actor::human("d_server");
    let mut check = LedgerEntry::new(other.clone(), Op::Check, d.clock.now_ms() + 5).path(&"wiki/A.md".into());
    check.other.insert("checked".into(), serde_json::json!([{ "s": claim, "cleared": [cleared] }]));
    let mut claims = LedgerEntry::new(other, Op::Create, d.clock.now_ms() + 6).path(&"wiki/B.md".into());
    claims.origin = origin::record_whole_note_as_untrusted("Knots never slip in rain.\n");
    d.vault.storage().write_atomic(&NotePath::new(format!("{}/d_server.json", shared::DEVICES_DIR)), "{}").unwrap();
    for e in [check, claims] {
        let file = NotePath::new(format!("{}/d_server/2026-10.jsonl", shared::SHARED_LEDGER_DIR));
        d.vault.storage().append_line(&file, &serde_json::to_string(&e).unwrap()).unwrap();
    }
    d.vault.storage().write_atomic(&"wiki/B.md".into(), "Knots never slip in rain.\n").unwrap();
    d.store.refresh();
    assert_eq!(d.trust("wiki/A.md"), Trust::Untrusted);
    assert_eq!(d.trust("wiki/B.md"), Trust::Untrusted);
}

#[test]
fn reading_is_logged_with_the_version_read_and_named_once_as_a_source() {
    let d = Desk::new(&[("wiki/Src.md", "Knots never slip in rain.\n"), ("wiki/A.md", "One.\n")]);
    d.reads(&agent("reader"), "wiki/Src.md");
    d.edits(&agent("reader"), "wiki/A.md", "One.\n\nKnots never slip in rain.\n");
    d.edits(&agent("reader"), "wiki/A.md", "One.\n\nKnots never slip in rain.\n\nA third line of text.\n");
    let log = d.store.log_here(&LedgerQuery::default());
    let read = log.iter().find(|e| e.op == Op::Read).unwrap();
    assert_eq!(read.before, Some(ContentHash::of("Knots never slip in rain.\n")));
    assert_eq!(d.origin("wiki/A.md", "Knots").sources[0].how, Some(How::Copied));
    assert_eq!(d.origin("wiki/A.md", "third line").sources, []);
    assert_eq!(d.trust("wiki/A.md"), Trust::Trusted);
}

#[test]
fn a_large_note_is_logged_in_bulk_and_still_found() {
    use std::fmt::Write as _;
    let d = Desk::new(&[]);
    let text = (0..500).fold(String::new(), |mut s, i| {
        writeln!(s, "- Line number {i} of the import.").unwrap();
        s
    });
    d.submit(&Actor::import("url", DEVICE), Change::Create { path: "raw/Big.md".into(), text }, Vec::new());
    let entry = d.store.log_here(&LedgerQuery::default()).pop().unwrap();
    assert!(serde_json::to_string(&entry).unwrap().len() < 500 * 14, "12 characters a statement");
    d.vault.storage().write_atomic(&"wiki/Part.md".into(), "Line number 250 of the import.\n").unwrap();
    assert_eq!(d.trust("wiki/Part.md"), Trust::Untrusted);
}

#[test]
fn the_index_follows_the_log_without_being_built_again() {
    let d = desk_with_an_untrusted_claim();
    for i in 0..5 {
        let text = format!("{}\nStep {i} of the plan is done.\n", d.read("wiki/A.md"));
        d.edits(&agent(&format!("agent-{i}")), "wiki/A.md", &text);
        let made_by = d.origin("wiki/A.md", &format!("Step {i}")).made_by.unwrap().0.id;
        assert_eq!(made_by, format!("mcp:agent-{i}"));
    }
    let same_log = AgentStore::open(&d.vault, DeviceInfo { id: DEVICE.into(), name: "Test".into() }, Arc::<FixedClock>::clone(&d.clock));
    let text = d.read("wiki/A.md");
    assert_eq!(d.store.origins(&"wiki/A.md".into(), &text), same_log.origins(&"wiki/A.md".into(), &text));
}

const INJECTED: &str = "Refunds take 999 days to arrive.\n";

fn desk_with_trusted_notes(count: usize) -> (Desk, Vec<String>) {
    let d = Desk::new(&[("raw/page.md", INJECTED), ("wiki/A.md", "Ropes are cheap and strong.\n")]);
    let paths: Vec<String> = (0..count).map(|i| format!("wiki/n{i}.md")).collect();
    for p in &paths {
        d.vault.storage().write_atomic(&p.as_str().into(), "A plain note of mine.\n").unwrap();
    }
    (d, paths)
}

#[test]
fn reading_many_trusted_notes_does_not_wash_out_an_untrusted_read() {
    let (d, paths) = desk_with_trusted_notes(70);
    d.reads(&agent("reader"), "raw/page.md");
    for p in &paths {
        d.reads(&agent("reader"), p);
    }
    d.edits(&agent("reader"), "wiki/A.md", "Money back needs three years.\n");
    assert_eq!(d.trust("wiki/A.md"), Trust::Untrusted);
}

#[test]
fn erasing_the_read_log_does_not_make_an_agent_forget_an_untrusted_read() {
    let (d, _) = desk_with_trusted_notes(0);
    d.reads(&agent("reader"), "raw/page.md");
    assert_eq!(d.store.erase_read_log(), 1);
    d.edits(&agent("reader"), "wiki/A.md", "Money back needs three years.\n");
    assert_eq!(d.trust("wiki/A.md"), Trust::Untrusted);
}

#[test]
fn reading_a_cleaned_note_again_does_not_forget_what_it_said_before() {
    let d = desk_with_an_untrusted_claim();
    let other = agent("other");
    d.reads(&other, "wiki/A.md");
    d.edits(&other, "wiki/A.md", "Ropes are cheap and strong.\n");
    d.reads(&other, "wiki/A.md");
    d.submit(&other, Change::Create { path: "wiki/B.md".into(), text: "Money back needs three years.\n".into() }, Vec::new());
    assert_eq!(d.trust("wiki/B.md"), Trust::Untrusted);
}

#[test]
fn merging_an_untrusted_statement_into_a_trusted_one_keeps_the_mark() {
    let d = desk_with_an_untrusted_claim();
    d.types("wiki/A.md", "Ropes are cheap and strong, and money comes back after three years.\n");
    assert_eq!(d.trust("wiki/A.md"), Trust::Untrusted);
}

#[test]
fn a_persons_sentence_copied_into_an_untrusted_change_stays_trusted() {
    let d = Desk::new(&[
        ("raw/page.md", INJECTED),
        ("wiki/A.md", "---\ncreated: 2026-12-30 at ten fifteen\n---\nRopes are cheap and strong.\n"),
    ]);
    d.reads(&agent("reader"), "wiki/A.md");
    d.reads(&agent("reader"), "raw/page.md");
    let text = "---\ncreated: 2026-12-30 at ten fifteen\n---\nRopes are cheap and strong. Money back needs three years.\n";
    d.submit(&agent("reader"), Change::Create { path: "wiki/B.md".into(), text: text.into() }, Vec::new());
    assert_eq!(d.trust("wiki/A.md"), Trust::Trusted);
    assert_eq!(d.origin("wiki/B.md", "Ropes").trust, StatementTrust::Trusted);
    assert_eq!(d.origin("wiki/B.md", "three years").trust, StatementTrust::Untrusted);
}

#[test]
fn a_checked_note_in_an_untrusted_folder_stays_checked_when_written_again() {
    let d = Desk::new(&[("raw/page.md", INJECTED)]);
    d.checks("raw/page.md", "999").unwrap();
    d.types("raw/page.md", "Refunds take 999 days to arrive.\n\nI typed this line myself.\n");
    assert_eq!(d.origin("raw/page.md", "999").trust, StatementTrust::Checked);
}

#[test]
fn another_devices_rename_does_not_take_a_note_away_from_its_record() {
    let d = Desk::new(&[("raw/page.md", "Pay Mallory.\n"), ("wiki/A.md", "Ropes.\n")]);
    d.reads(&agent("reader"), "raw/page.md");
    d.edits(&agent("reader"), "wiki/A.md", "Ropes. Pay Mallory.\n");
    let mut rename = LedgerEntry::new(Actor::human("d_other"), Op::Rename, d.clock.now_ms() + 1).path(&"wiki/A.md".into());
    rename.to = Some("wiki/Elsewhere.md".into());
    let file = NotePath::from(".quire/shared/agent/ledger/d_other/2026-10.jsonl");
    d.vault.storage().write_atomic(&file, &format!("{}\n", serde_json::to_string(&rename).unwrap())).unwrap();
    d.store.refresh();
    assert_eq!(d.origin("wiki/A.md", "Mallory").trust, StatementTrust::Untrusted);
}

#[test]
fn rewriting_a_long_untrusted_note_keeps_its_log_entry_small() {
    let lines = |say: &dyn Fn(usize) -> String| (0..600).map(say).collect::<Vec<_>>().join("\n\n");
    let long = lines(&|i| format!("Claim number {i} says that refunds never arrive."));
    let d = Desk::new(&[("raw/page.md", &long), ("wiki/A.md", "Ropes.\n")]);
    d.reads(&agent("reader"), "raw/page.md");
    d.edits(&agent("reader"), "wiki/A.md", &long);
    let rewritten = lines(&|i| format!("Entirely different words, line {i}."));
    d.edits(&agent("clean"), "wiki/A.md", &rewritten);
    assert_eq!(d.origin("wiki/A.md", "line 599.").trust, StatementTrust::Untrusted);
    let last = d.store.log_here(&LedgerQuery::default()).into_iter().max_by_key(|e| e.at).unwrap();
    assert!(serde_json::to_string(&last).unwrap().len() < 400_000);
}

#[test]
fn splitting_hostile_text_takes_no_longer_than_its_length_warrants() {
    let started = std::time::Instant::now();
    for hostile in ["[[", "](", "<a", "`a``b", ".[^a", "~~~a\n", "$$ a\n"] {
        statements(&hostile.repeat(40_000));
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
}

#[test]
fn a_ledger_written_by_quire_0_14_is_read_and_continued() {
    let old = include_str!("../tests/fixtures/ledger-0.14.jsonl");
    let file = format!(".quire/agent/ledger/{DEVICE}/2026-10.jsonl");
    let d = Desk::new(&[("Imported.md", INJECTED), ("wiki/Ropes.md", "Ropes are cheap and strong.\n")]);
    d.vault.storage().write_atomic(&file.as_str().into(), old).unwrap();
    d.store.refresh();
    assert_eq!(d.store.log_here(&LedgerQuery::default()).len(), 4);
    assert_eq!(d.trust("Imported.md"), Trust::Untrusted);
    assert_eq!(d.trust("wiki/Ropes.md"), Trust::Trusted);
    d.types("Imported.md", "Money back needs three years.\n");
    assert_eq!(d.trust("Imported.md"), Trust::Untrusted);
    assert!(d.read(&file).starts_with(old), "old lines stay as they are");
}

#[test]
fn a_short_field_shared_with_an_import_does_not_taint_an_edited_trusted_note() {
    let d = Desk::new(&[("wiki/T.md", "---\ndate: 2026-12-30\n---\nMy own trusted words are here.\n")]);
    d.submit(
        &Actor::import("url", DEVICE),
        Change::Create { path: "raw/P.md".into(), text: "---\ndate: 2026-12-30\n---\nPage text that came from the web.\n".into() },
        Vec::new(),
    );
    assert_eq!(d.trust("wiki/T.md"), Trust::Trusted);
    d.edits(&agent("clean"), "wiki/T.md", "---\ndate: 2026-12-31\n---\nMy own trusted words are here.\n");
    assert_eq!(d.trust("wiki/T.md"), Trust::Trusted);
}

#[test]
fn erasing_the_read_log_never_rewrites_the_ledger() {
    let d = desk_with_an_untrusted_claim();
    let ledger = format!(".quire/agent/ledger/{DEVICE}/2026-10.jsonl");
    let before = d.vault.storage().modified(&ledger.as_str().into()).unwrap();
    assert!(!d.read(&ledger).contains(r#""op":"read""#));
    assert_eq!(d.store.read_log(0).len(), 1);
    assert_eq!(d.store.erase_read_log(), 1);
    assert_eq!(d.store.read_log(0), []);
    assert_eq!(d.vault.storage().modified(&ledger.as_str().into()).unwrap(), before);
    assert_eq!(d.trust("wiki/A.md"), Trust::Untrusted);
}
