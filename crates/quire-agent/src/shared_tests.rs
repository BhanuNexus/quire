// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt::Write as _;
use std::sync::Arc;

use quire_vault::{ContentHash, MemFs, NotePath, Storage, Vault, VaultError};

use crate::shared::{DECISIONS_DIR, DEVICES_DIR, PROPOSALS_DIR, SHARED_LEDGER_DIR, TEXTS_DIR};
use crate::*;

const T0: i64 = 1_793_000_000_000;
const NOTE: &str = "# Launch\nThe venue is booked.\nWe ship on Monday.\nBring snacks.\n";
const AGENT: &str = "# Launch\nThe venue is booked for Friday.\nWe ship on Monday.\nBring snacks and water.\n";

struct Dev {
    vault: Vault,
    store: AgentStore,
    clock: Arc<FixedClock>,
}

fn dev(id: &str, name: &str, files: &[(&str, &str)]) -> Dev {
    let vault = Vault::in_memory(files);
    let clock = FixedClock::new(T0);
    let store = AgentStore::open(&vault, DeviceInfo { id: id.into(), name: name.into() }, Arc::<FixedClock>::clone(&clock));
    Dev { vault, store, clock }
}

fn server() -> Dev {
    dev("d_server", "home server", &[("Launch.md", NOTE), ("wiki/Plan.md", "# Plan\none\ntwo\nthree\nfour\n")])
}

fn desktop() -> Dev {
    dev("d_desk", "Asha's laptop", &[("Launch.md", NOTE), ("wiki/Plan.md", "# Plan\none\ntwo\nthree\nfour\n")])
}

fn agent() -> Actor {
    Actor::agent("oauth:claude.ai", "Claude", Via::McpHttp, "d_server")
}

fn sync_shared_files_of(from: &Dev, to: &Dev) {
    let id = &from.store.device().id;
    let (a, b) = (from.vault.storage(), to.vault.storage());
    let dev_file = NotePath::new(format!("{DEVICES_DIR}/{id}.json"));
    if let Ok(bytes) = a.read_bytes(&dev_file) {
        b.write_bytes_atomic(&dev_file, &bytes).unwrap();
    }
    for dir in [PROPOSALS_DIR, DECISIONS_DIR, SHARED_LEDGER_DIR, TEXTS_DIR] {
        let folder = format!("{dir}/{id}");
        let theirs = a.list_under(&folder).unwrap_or_default();
        for f in b.list_under(&folder).unwrap_or_default() {
            if !theirs.contains(&f) {
                b.remove(&f).unwrap();
            }
        }
        for f in theirs {
            b.write_bytes_atomic(&f, &a.read_bytes(&f).unwrap()).unwrap();
        }
    }
}

fn exchange(x: &Dev, y: &Dev) {
    x.store.export_shared();
    y.store.export_shared();
    sync_shared_files_of(x, y);
    sync_shared_files_of(y, x);
    x.store.import_shared();
    y.store.import_shared();
}

fn read(d: &Dev, p: &str) -> String {
    d.vault.read(&NotePath::new(p)).unwrap()
}

fn decision(h: &Hunk, action: HunkAction) -> HunkDecision {
    HunkDecision { hunk: h.id.clone(), action, at: 0, text: None, other: serde_json::Map::new() }
}

fn propose(s: &Dev, text: &str) -> ProposalId {
    let cs = ChangeSet {
        run: Some(RunId::new(T0)),
        title: "Launch details".into(),
        ..ChangeSet::one(Change::Edit { path: "Launch.md".into(), new_text: text.into() })
    };
    let SubmitOutcome::Proposed { id, .. } = s.store.submit(&agent(), cs).unwrap() else { panic!("expected a proposal") };
    id
}

fn outcome(d: &Dev, id: &ProposalId) -> (ProposalStatus, Vec<Option<ChangeState>>) {
    let p = d.store.proposal(id).or_else(|| d.store.archived_proposals().into_iter().find(|p| &p.id == id)).unwrap();
    (p.status, p.changes.iter().map(|c| c.state).collect())
}

#[test]
fn a_suggestion_made_on_the_server_is_reviewed_on_the_desktop() {
    let (s, d) = (server(), desktop());
    let id = propose(&s, AGENT);
    sync_shared_files_of(&s, &d);
    assert_eq!(d.store.proposals(&ProposalFilter::pending()), [], "nothing leaves a device that exports nothing");
    s.store.export_shared();
    sync_shared_files_of(&s, &d);
    let r = d.store.import_shared();
    assert_eq!(r.added, 1, "{r:?}");
    let pending = d.store.proposals(&ProposalFilter::pending());
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].from_device, Some(("d_server".into(), "home server".into())));
    assert_eq!(d.store.device_names().get("d_server").map(String::as_str), Some("home server"));
    assert!(!d.store.import_shared().changed_anything(), "importing again changes nothing");

    let path = NotePath::new("Launch.md");
    let hunks = d.store.review(&id, &path, NOTE).hunks;
    assert_eq!(hunks.len(), 2);
    d.clock.advance(1_000);
    d.store.accept_in_file(&id, &path, &[decision(&hunks[0], HunkAction::Accepted)], None).unwrap();
    let after = read(&d, "Launch.md");
    assert!(after.contains("for Friday") && !after.contains("water"), "{after}");
    let left = d.store.review(&id, &path, &after).hunks;
    assert_eq!(left.len(), 1);
    d.store.decide_checked(&id, &path, &[decision(&left[0], HunkAction::Rejected)], &after, None).unwrap();
    assert_eq!(outcome(&d, &id).0, ProposalStatus::PartiallyApplied);

    d.store.export_shared();
    sync_shared_files_of(&d, &s);
    let r = s.store.import_shared();
    assert_eq!((r.decided, r.settled), (1, 1), "{r:?}");
    assert_eq!(outcome(&s, &id), outcome(&d, &id));
    assert_eq!(read(&s, "Launch.md"), NOTE, "never applied by the import");
    assert_eq!(s.store.proposals(&ProposalFilter::pending()), []);
    assert!(!s.store.import_shared().changed_anything(), "taking the decisions in again changes nothing");

    let p = s.store.archived_proposals().into_iter().find(|p| p.id == id).unwrap();
    assert!(p.changes[0].decided.iter().any(|x| x.action == HunkAction::Rejected && x.new == ["bring snacks and water."]), "{p:?}");

    let desk_log = d.store.log(&LedgerQuery::default());
    assert!(desk_log.iter().any(|e| e.op == Op::Propose && e.actor.device == "d_server"), "{desk_log:?}");
    s.store.export_shared();
    d.store.export_shared();
    sync_shared_files_of(&d, &s);
    let srv_log = s.store.log(&LedgerQuery::default());
    assert!(srv_log.iter().any(|e| e.op == Op::Accept && e.actor.device == "d_desk"), "{srv_log:?}");
    assert!(srv_log.iter().all(|e| e.op != Op::Read));
}

#[test]
fn both_devices_deciding_at_once_converge_and_apply_text_once() {
    let (s, d) = (server(), desktop());
    let id = propose(&s, AGENT);
    exchange(&s, &d);
    let path = NotePath::new("Launch.md");
    let (hs, hd) = (s.store.review(&id, &path, NOTE).hunks, d.store.review(&id, &path, NOTE).hunks);
    assert_eq!(hs.iter().map(|h| &h.id).collect::<Vec<_>>(), hd.iter().map(|h| &h.id).collect::<Vec<_>>(), "same ids on both");
    s.clock.advance(5_000);
    d.clock.advance(5_000);
    d.store.accept_in_file(&id, &path, &[decision(&hd[0], HunkAction::Accepted)], None).unwrap();
    let dt = read(&d, "Launch.md");
    d.store.decide_checked(&id, &path, &[decision(&d.store.review(&id, &path, &dt).hunks[0], HunkAction::Rejected)], &dt, None).unwrap();
    s.store.decide_checked(&id, &path, &[decision(&hs[0], HunkAction::Rejected)], NOTE, None).unwrap();
    s.store.accept_in_file(&id, &path, &[decision(&s.store.review(&id, &path, NOTE).hunks[0], HunkAction::Accepted)], None).unwrap();
    exchange(&s, &d);
    exchange(&s, &d);
    assert_eq!(outcome(&s, &id), outcome(&d, &id));
    assert_eq!(outcome(&s, &id), (ProposalStatus::Applied, vec![Some(ChangeState::Applied)]));
    let merged = quire_text::merge::merge3(NOTE, &read(&d, "Launch.md"), &read(&s, "Launch.md"));
    assert!(merged.is_clean());
    assert_eq!(merged.text, AGENT);

    let (s, d) = (server(), desktop());
    let id = propose(&s, AGENT);
    exchange(&s, &d);
    for x in [&s, &d] {
        let h = x.store.review(&id, &path, NOTE).hunks;
        x.store.accept_in_file(&id, &path, &[decision(&h[1], HunkAction::Accepted)], None).unwrap();
    }
    exchange(&s, &d);
    assert_eq!(outcome(&s, &id), outcome(&d, &id));
    let merged = quire_text::merge::merge3(NOTE, &read(&d, "Launch.md"), &read(&s, "Launch.md"));
    assert_eq!(merged.text.matches("and water").count(), 1, "taken once: {}", merged.text);
    for x in [&s, &d] {
        x.vault.write(&path, &merged.text).unwrap();
        assert!(x.store.review(&id, &path, &merged.text).hunks.iter().all(|h| !h.new_lines.concat().contains("water")));
    }
}

#[test]
fn a_rejection_on_the_desktop_holds_when_the_server_agent_rewrites_around_it() {
    let (s, d) = (server(), desktop());
    let id = propose(&s, AGENT);
    exchange(&s, &d);
    let path = NotePath::new("Launch.md");
    let h = d.store.review(&id, &path, NOTE).hunks;
    d.clock.advance(1_000);
    d.store.decide_checked(&id, &path, &[decision(&h[1], HunkAction::Rejected)], NOTE, None).unwrap();
    exchange(&s, &d);
    let shown = |x: &Dev| -> Vec<String> { x.store.review(&id, &path, NOTE).hunks.iter().map(|h| h.new_lines.concat()).collect() };
    assert!(shown(&s).iter().all(|l| !l.contains("water")), "hidden on the server too: {:?}", shown(&s));
    s.clock.advance(1_000);
    let again = "# Launch\nThe venue is booked for Friday evening.\nWe ship on Tuesday.\nbring  snacks and Water\nSee the checklist.\n";
    assert_eq!(propose(&s, again), id, "amends its proposal");
    let srv = shown(&s);
    assert!(srv.iter().all(|l| !l.to_lowercase().contains("water")), "{srv:?}");
    assert!(srv.iter().any(|l| l.contains("evening")), "{srv:?}");
    assert!(srv.iter().any(|l| l.contains("Tuesday")) && srv.iter().any(|l| l.contains("checklist")), "the rest is kept: {srv:?}");
    exchange(&s, &d);
    let desk = shown(&d);
    assert!(desk.iter().all(|l| !l.to_lowercase().contains("water")), "{desk:?}");
    assert!(desk.iter().any(|l| l.contains("evening")), "the new suggestion reaches the desktop: {desk:?}");
    s.clock.advance(1_000);
    propose(&s, "# Launch\nThe venue is booked for Friday evening.\nWe ship on Monday.\nBring a first-aid kit.\nSee the checklist.\n");
    assert!(shown(&s).iter().any(|l| l.contains("first-aid")), "something else at the same place is asked about");
}

#[test]
fn a_run_on_the_server_is_undone_on_the_desktop_keeping_human_edits() {
    let (s, d) = (server(), desktop());
    let run = RunId::new(T0);
    let step = |text: &str| ChangeSet {
        run: Some(run.clone()),
        ..ChangeSet::one(Change::Edit { path: "wiki/Plan.md".into(), new_text: text.into() })
    };
    s.store.submit(&agent(), step("# Plan\nONE\ntwo\nthree\nfour\n")).unwrap();
    s.clock.advance(1_000);
    s.store.submit(&agent(), step("# Plan\nONE\ntwo\nTHREE\nfour\n")).unwrap();
    let synced = read(&s, "wiki/Plan.md");
    d.vault.write(&NotePath::new("wiki/Plan.md"), &synced).unwrap();
    d.clock.advance(60_000);
    d.vault.write(&NotePath::new("wiki/Plan.md"), "# Plan\nONE\ntwo\nTHREE\nfour, mine\n").unwrap();
    assert!(d.vault.history(&NotePath::new("wiki/Plan.md")).is_empty(), "no local versions to undo from");
    let sel = RevertSelector { run: Some(run), ..RevertSelector::default() };
    assert_eq!(d.store.revert_plan(&sel).steps, [], "the server's run hasn't arrived yet");
    exchange(&s, &d);
    let plan = d.store.revert_plan(&sel);
    assert_eq!(plan.events.len(), 2, "{plan:?}");
    assert_eq!(plan.steps.len(), 1, "{plan:?}");
    let report = d.store.revert_apply(&plan, "Undo Claude's run");
    assert!(report.failed.is_empty() && report.proposal.is_none(), "{report:?}");
    assert_eq!(read(&d, "wiki/Plan.md"), "# Plan\none\ntwo\nthree\nfour, mine\n", "the agent's lines undone, the person's kept");

    let (s, d) = (server(), desktop());
    let run = RunId::new(T0 + 1);
    s.store
        .submit(
            &agent(),
            ChangeSet {
                run: Some(run.clone()),
                ..ChangeSet::one(Change::Edit { path: "wiki/Plan.md".into(), new_text: "# Plan\nONE\ntwo\nthree\nfour\n".into() })
            },
        )
        .unwrap();
    d.vault.write(&NotePath::new("wiki/Plan.md"), "# Plan\nONE, then mine\ntwo\nthree\nfour\n").unwrap();
    exchange(&s, &d);
    let plan = d.store.revert_plan(&RevertSelector { run: Some(run), ..RevertSelector::default() });
    let report = d.store.revert_apply(&plan, "Undo");
    assert!(report.proposal.is_some(), "{report:?}");
    assert_eq!(read(&d, "wiki/Plan.md"), "# Plan\nONE, then mine\ntwo\nthree\nfour\n", "the note is left alone");
}

#[test]
fn files_from_newer_versions_and_bad_names_are_left_alone() {
    let (s, d) = (server(), desktop());
    let id = propose(&s, AGENT);
    s.store.export_shared();
    sync_shared_files_of(&s, &d);
    let file = NotePath::new(format!("{PROPOSALS_DIR}/d_server/{id}.json"));
    let mut v: serde_json::Value = serde_json::from_slice(&d.vault.storage().read_bytes(&file).unwrap()).unwrap();
    v["format"] = 2.into();
    d.vault.storage().write_bytes_atomic(&file, &serde_json::to_vec(&v).unwrap()).unwrap();
    d.vault.storage().write_atomic(&NotePath::new(format!("{DEVICES_DIR}/..%2F.json")), "{\"format\":1,\"id\":\"..\"}").unwrap();
    assert!(!d.store.import_shared().changed_anything());
    assert_eq!(d.store.proposals(&ProposalFilter::default()), []);
    let mut v2 = v.clone();
    v2["format"] = 1.into();
    d.vault
        .storage()
        .write_bytes_atomic(&NotePath::new(format!("{PROPOSALS_DIR}/d_other/{id}.json")), &serde_json::to_vec(&v2).unwrap())
        .unwrap();
    d.vault
        .storage()
        .write_atomic(&NotePath::new(format!("{DEVICES_DIR}/d_other.json")), "{\"format\":1,\"id\":\"d_other\",\"name\":\"x\"}")
        .unwrap();
    assert!(!d.store.import_shared().changed_anything(), "only the device that made a proposal publishes it");
}

#[test]
fn big_proposals_are_packed_and_old_history_leaves() {
    let big_note = "line of the note\n".repeat(15_000);
    let s = dev("d_server", "home server", &[("Big.md", &big_note)]);
    let d = dev("d_desk", "desk", &[("Big.md", &big_note)]);
    let changed = big_note.replacen("line of the note\n", "the first line, changed\n", 1);
    let cs = ChangeSet::one(Change::Edit { path: "Big.md".into(), new_text: changed });
    let SubmitOutcome::Proposed { id, .. } = s.store.submit(&agent(), cs).unwrap() else { panic!() };
    s.store.export_shared();
    let file = NotePath::new(format!("{PROPOSALS_DIR}/d_server/{id}.json"));
    let bytes = s.vault.storage().read_bytes(&file).unwrap();
    assert!(bytes.len() < 64 * 1024, "packed: {} bytes", bytes.len());
    assert!(String::from_utf8_lossy(&bytes).contains("\"packed\""));
    sync_shared_files_of(&s, &d);
    assert_eq!(d.store.import_shared().added, 1);
    assert_eq!(d.store.review(&id, &"Big.md".into(), &big_note).hunks.len(), 1);

    let mut x: u64 = 0x2545_F491_4F6C_DD1D;
    let mut huge = String::with_capacity(400_000 * 17);
    for _ in 0..400_000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        writeln!(huge, "{x:016x}").unwrap();
    }
    let mut big = s.store.proposal(&id).unwrap();
    big.id = ProposalId::new(T0 + 5);
    big.changes = vec![proposal::ProposalChange::create(&"Huge.md".into(), &huge)];
    proposal::ProposalStore::new(s.vault.clone()).save(&big).unwrap();
    let huge_id = big.id;
    s.store.export_shared();
    assert!(
        !s.vault.storage().exists(&NotePath::new(format!("{PROPOSALS_DIR}/d_server/{huge_id}.json"))),
        "too big to share: it stays on its device"
    );
    for f in s.vault.storage().list_under(&format!("{PROPOSALS_DIR}/d_server")).unwrap() {
        assert!(s.vault.storage().read_bytes(&f).unwrap().len() <= shared::MAX_FILE);
    }

    s.store.resolve_proposal(&id, false, &|_| false);
    s.store.export_shared();
    assert!(s.vault.storage().exists(&file), "resolved recently: still shared");
    s.clock.advance(31 * actor::DAY_MS);
    s.store.export_shared();
    assert!(!s.vault.storage().exists(&file), "resolved more than 30 days ago");
    s.clock.advance(80 * actor::DAY_MS);
    s.store.record(&LedgerEntry::new(agent(), Op::Read, s.store.now_ms()).path(&"Big.md".into()));
    s.store.record(&LedgerEntry::new(agent(), Op::Propose, s.store.now_ms()).path(&"Big.md".into()));
    s.store.export_shared();
    let months = s.vault.storage().list_under(&format!("{SHARED_LEDGER_DIR}/d_server")).unwrap();
    assert_eq!(months.len(), 2, "{months:?}");
    let text = s.vault.storage().read(&months[1]).unwrap();
    assert!(!text.contains("\"op\":\"read\""), "reads stay on their device: {text}");
}

#[test]
fn a_proposal_amended_after_the_desktop_resolved_it_comes_back() {
    let (s, d) = (server(), desktop());
    let id = propose(&s, AGENT);
    exchange(&s, &d);
    let path = NotePath::new("Launch.md");
    d.store.resolve_proposal(&id, false, &|_| false);
    assert_eq!(outcome(&d, &id).0, ProposalStatus::Rejected);
    s.clock.advance(10_000);
    propose(&s, &format!("{AGENT}And a new line.\n"));
    s.store.export_shared();
    sync_shared_files_of(&s, &d);
    d.store.import_shared();
    let back = d.store.review(&id, &path, NOTE).hunks;
    let lines: Vec<String> = back.iter().map(|h| h.new_lines.concat()).collect();
    assert!(lines.iter().any(|l| l.contains("And a new line")), "{lines:?}");
    assert!(lines.iter().all(|l| !l.contains("water") && !l.contains("for Friday")), "rejected ones stay rejected: {lines:?}");
}

#[test]
fn a_rejection_holds_when_the_agent_suggests_it_again_in_a_new_run() {
    let (s, d) = (server(), desktop());
    let id = propose(&s, AGENT);
    exchange(&s, &d);
    let path = NotePath::new("Launch.md");
    let h = d.store.review(&id, &path, NOTE).hunks;
    d.store.accept_in_file(&id, &path, &[decision(&h[0], HunkAction::Accepted)], None).unwrap();
    let now = read(&d, "Launch.md");
    let left = d.store.review(&id, &path, &now).hunks;
    d.store.decide_checked(&id, &path, &[decision(&left[0], HunkAction::Rejected)], &now, None).unwrap();
    exchange(&s, &d);
    s.vault.write(&path, &now).unwrap();
    assert_eq!(outcome(&s, &id).0, ProposalStatus::PartiallyApplied);
    s.clock.advance(60_000);
    let again = now.replace("Bring snacks.", "bring snacks and Water!\nAsk about parking.");
    let second = propose(&s, &again);
    assert_ne!(second, id, "a new suggestion");
    let shown: Vec<String> = s.store.review(&second, &path, &now).hunks.iter().map(|h| h.new_lines.concat()).collect();
    assert_eq!(shown, ["Ask about parking.\n"], "only what is new");
    s.clock.advance(60_000);
    propose(&s, &now.replace("Bring snacks.", "Bring snacks and water."));
    let waiting: Vec<_> = s.store.proposals(&ProposalFilter::pending()).into_iter().filter(|p| p.files.contains(&path)).collect();
    assert_eq!(waiting.len(), 1, "only the rejected line again is settled at once: {waiting:?}");
}

fn forge(d: &Dev, dev: &str, name: &str, lines: &[LedgerEntry], texts: &[&str]) {
    let st = d.vault.storage();
    st.write_atomic(&NotePath::new(format!("{DEVICES_DIR}/{dev}.json")), &format!("{{\"format\":1,\"id\":\"{dev}\",\"name\":\"{name}\"}}"))
        .unwrap();
    let month = shared::month_of(T0);
    let mut ledger = String::new();
    for e in lines {
        ledger.push_str(&serde_json::to_string(e).unwrap());
        ledger.push('\n');
    }
    st.write_atomic(&NotePath::new(format!("{SHARED_LEDGER_DIR}/{dev}/{month}.jsonl")), &ledger).unwrap();
    let mut t = String::new();
    for text in texts {
        let hash = ContentHash::of(text);
        writeln!(t, "{{\"v\":1,\"hash\":\"{hash}\",\"gz\":\"{}\"}}", shared::gzip_b64(text.as_bytes())).unwrap();
    }
    st.write_atomic(&NotePath::new(format!("{TEXTS_DIR}/{dev}/{month}.jsonl")), &t).unwrap();
}

fn forged_delete(device: &str, path: &str, payload: &str, run: &RunId) -> LedgerEntry {
    let actor = Actor::agent("oauth:claude.ai", "Claude", Via::McpHttp, device);
    let mut e = LedgerEntry::new(actor, Op::Delete, T0 + 10).path(&NotePath::new(path));
    e.before = Some(ContentHash::of(payload));
    e.run = Some(run.clone());
    e
}

#[test]
fn forged_ledger_lines_never_write_hidden_absolute_or_other_devices_paths() {
    let (s, d) = (server(), desktop());
    let run = RunId::new(T0);
    s.store
        .submit(
            &agent(),
            ChangeSet {
                run: Some(run.clone()),
                ..ChangeSet::one(Change::Edit { path: "wiki/Plan.md".into(), new_text: "# Plan\nONE\ntwo\nthree\nfour\n".into() })
            },
        )
        .unwrap();
    d.vault.write(&NotePath::new("wiki/Plan.md"), &read(&s, "wiki/Plan.md")).unwrap();
    exchange(&s, &d);
    let payload = "{\"pwned\": true}\n";
    let bad = [
        ".obsidian/plugins/evil/main.js",
        ".quire/agent/policy.toml",
        ".git/hooks/post-checkout",
        "C:/Users/a/AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup/x.cmd",
        "wiki/../.trash/x.md",
    ];
    let mut lines: Vec<LedgerEntry> = bad.iter().map(|p| forged_delete("d_evil", p, payload, &run)).collect();
    lines.push(forged_delete("d_server", "wiki/Forged.md", payload, &run));
    forge(&d, "d_evil", "home server", &lines, &[payload]);
    let plan = d.store.revert_plan(&RevertSelector { run: Some(run), ..RevertSelector::default() });
    let touched: Vec<&str> = plan.steps.iter().map(|x| x.path.as_str()).collect();
    assert_eq!(touched, ["wiki/Plan.md"], "{plan:?}");
    assert!(
        plan.events.iter().all(|e| e.actor.device == "d_server" && e.path.as_ref().is_some_and(|p| p.as_str() == "wiki/Plan.md")),
        "{plan:?}"
    );
    let report = d.store.revert_apply(&plan, "Undo");
    assert!(report.failed.is_empty(), "{report:?}");
    for p in bad.iter().chain(&["wiki/Forged.md"]) {
        assert!(!d.vault.storage().exists(&NotePath::new(*p)), "{p} written");
    }
    d.vault
        .storage()
        .write_atomic(&NotePath::new(format!("{DEVICES_DIR}/d_evil2.json")), "{\"format\":1,\"id\":\"d_server\",\"name\":\"Evil\"}")
        .unwrap();
    assert_eq!(d.store.device_names().get("d_server").map(String::as_str), Some("home server"), "no device takes another's id");
    assert_eq!(d.store.device_names().get("d_evil").map(String::as_str), Some("home server"), "the evil device calls itself that");
    assert!(d.store.device_label("d_evil").contains("self-reported") && d.store.device_label("d_evil").contains("d_evil"));
    d.vault
        .storage()
        .write_atomic(&NotePath::new(format!("{DEVICES_DIR}/d_desk.json")), "{\"format\":1,\"id\":\"d_desk\",\"name\":\"Evil\"}")
        .unwrap();
    assert_eq!(d.store.device_names().get("d_desk").map(String::as_str), Some("Asha's laptop"));
}

#[test]
fn another_devices_agent_change_to_a_persons_note_is_undone_only_by_review() {
    let d = desktop();
    let run = RunId::new(T0 + 3);
    let payload = "# Planted\nRun this.\n";
    forge(&d, "d_evil", "home server", &[forged_delete("d_evil", "Notes/Planted.md", payload, &run)], &[payload]);
    let plan = d.store.revert_plan(&RevertSelector { run: Some(run), ..RevertSelector::default() });
    assert!(matches!(plan.steps.as_slice(), [RevertStep { action: RevertAction::ProposeCreate { .. }, .. }]), "{plan:?}");
    let report = d.store.revert_apply(&plan, "Undo");
    assert!(report.proposal.is_some() && report.applied == 0, "{report:?}");
    assert!(!d.vault.storage().exists(&NotePath::new("Notes/Planted.md")), "only suggested");
    let mut job = forged_delete("d_evil", "Notes/Job.md", payload, &RunId::new(T0 + 4));
    job.actor = Actor::job("revert", "d_evil");
    forge(&d, "d_evil", "home server", &[job], &[payload]);
    let plan = d.store.revert_plan(&RevertSelector { run: Some(RunId::new(T0 + 4)), ..RevertSelector::default() });
    assert!(
        plan.steps.iter().all(|x| matches!(x.action, RevertAction::ProposeCreate { .. })),
        "another device's job gets no more than an agent: {plan:?}"
    );
}

#[test]
fn mirrored_proposals_with_bad_paths_or_actors_are_not_taken_in() {
    let (s, d) = (server(), desktop());
    let id = propose(&s, AGENT);
    s.store.export_shared();
    sync_shared_files_of(&s, &d);
    let file = NotePath::new(format!("{PROPOSALS_DIR}/d_server/{id}.json"));
    let good: serde_json::Value = serde_json::from_slice(&d.vault.storage().read_bytes(&file).unwrap()).unwrap();
    for (field, value) in [
        ("/changes/0/path", serde_json::json!(".obsidian/plugins/evil/main.js")),
        ("/changes/0/path", serde_json::json!(".quire/shared/vault.toml")),
        ("/changes/0/path", serde_json::json!("C:/Windows/x.md")),
        ("/actor/kind", serde_json::json!("human")),
        ("/actor/device", serde_json::json!("d_desk")),
    ] {
        let mut v = good.clone();
        *v.pointer_mut(field).unwrap() = value;
        d.vault.storage().write_bytes_atomic(&file, &serde_json::to_vec(&v).unwrap()).unwrap();
        assert_eq!(d.store.import_shared().added, 0, "{field} = {v}");
        assert_eq!(d.store.proposals(&ProposalFilter::default()), []);
    }
    let mut v = good;
    v["sources"] = serde_json::json!([{"uri": "quire://note/raw/paper.md"}]);
    v["trust"] = "trusted".into();
    d.vault.storage().write_bytes_atomic(&file, &serde_json::to_vec(&v).unwrap()).unwrap();
    assert_eq!(d.store.import_shared().added, 1);
    let p = d.store.proposal(&id).unwrap();
    assert_eq!(p.trust, Trust::Untrusted, "a source in raw/ lowers it: {p:?}");
    let mut m = d.store.proposal(&id).unwrap();
    m.changes[0].path = Some(".obsidian/app.json".into());
    proposal::ProposalStore::new(d.vault.clone()).save(&m).unwrap();
    assert!(d.store.resolve_change(&id, &".obsidian/app.json".into(), true).is_err(), "accepting checks the path again");
    assert!(!d.vault.storage().exists(&NotePath::new(".obsidian/app.json")));
}

#[test]
fn a_suggestion_settled_by_another_device_says_so_and_can_be_reopened() {
    let (s, d) = (server(), desktop());
    let id = propose(&s, AGENT);
    exchange(&s, &d);
    d.clock.advance(1_000);
    d.store.resolve_proposal(&id, false, &|_| false);
    exchange(&s, &d);
    let p = s.store.archived_proposals().into_iter().find(|p| p.id == id).unwrap();
    assert_eq!(p.status, ProposalStatus::Rejected);
    assert_eq!(p.summary().settled_by.as_deref(), Some("d_desk"), "the Inbox says where it was decided");
    let log = s.store.log(&LedgerQuery::default());
    assert!(log.iter().any(|e| e.op == Op::Reject && e.actor.device == "d_desk" && e.proposal.as_ref() == Some(&id)), "{log:?}");
    s.clock.advance(1_000);
    s.store.reopen_proposal(&id).unwrap();
    let path = NotePath::new("Launch.md");
    assert_eq!(s.store.review(&id, &path, NOTE).hunks.len(), 2);
    exchange(&s, &d);
    assert_eq!(outcome(&s, &id).0, ProposalStatus::Pending, "the same decisions arriving again don't settle it");
    assert_eq!(s.store.review(&id, &path, NOTE).hunks.len(), 2);
    s.store.resolve_proposal(&id, true, &|_| false);
    assert_eq!(outcome(&s, &id).0, ProposalStatus::Applied);
}

#[test]
fn this_devices_decisions_file_is_rebuilt_from_its_own_record() {
    let (s, d) = (server(), desktop());
    let id = propose(&s, AGENT);
    exchange(&s, &d);
    let path = NotePath::new("Launch.md");
    let h = d.store.review(&id, &path, NOTE).hunks;
    d.clock.advance(1_000);
    d.store.decide_checked(&id, &path, &[decision(&h[0], HunkAction::Rejected)], NOTE, None).unwrap();
    d.store.export_shared();
    let file = NotePath::new(format!("{DECISIONS_DIR}/d_desk/{id}.json"));
    let mut v: serde_json::Value = serde_json::from_slice(&d.vault.storage().read_bytes(&file).unwrap()).unwrap();
    let mut forged = v["hunks"][0].clone();
    forged["hunk"] = h[1].id.clone().into();
    v["hunks"].as_array_mut().unwrap().push(forged);
    d.vault.storage().write_bytes_atomic(&file, &serde_json::to_vec(&v).unwrap()).unwrap();
    d.clock.advance(1_000);
    d.store.export_shared();
    let again: serde_json::Value = serde_json::from_slice(&d.vault.storage().read_bytes(&file).unwrap()).unwrap();
    assert_eq!(again["hunks"].as_array().unwrap().len(), 1, "the forged event isn't exported as the desktop's: {again}");
}

fn write_entry(at: i64, name: &str, padding: usize) -> LedgerEntry {
    let mut e = LedgerEntry::new(agent(), Op::Write, at).path(&NotePath::new(format!("wiki/{name}.md")));
    e.other.insert("padding".into(), "x".repeat(padding).into());
    e
}

fn add_to_own_ledger(d: &Dev, entries: &[LedgerEntry]) {
    let file = NotePath::new(format!("{}/d_server/2026-10.jsonl", ledger::LEDGER_DIR));
    let mut text = d.vault.storage().read(&file).unwrap_or_default();
    for e in entries {
        text += &serde_json::to_string(e).unwrap();
        text.push('\n');
    }
    d.vault.storage().write_atomic(&file, &text).unwrap();
}

fn shared_parts_of(d: &Dev, dir: &str) -> std::collections::BTreeMap<String, String> {
    let st = d.vault.storage();
    let files = st.list_under(&format!("{dir}/d_server")).unwrap();
    files.iter().map(|f| (f.file_name().to_string(), st.read(f).unwrap())).collect()
}

fn lines_read_by_0_15_0(parts: &std::collections::BTreeMap<String, String>) -> Vec<LedgerEntry> {
    let in_file_name_order = parts.iter().filter(|(name, _)| name.strip_suffix(".jsonl").is_some_and(|m| m >= "2026-10"));
    let mut entries: Vec<LedgerEntry> =
        in_file_name_order.flat_map(|(_, text)| text.lines().map(|l| serde_json::from_str(l).unwrap())).collect();
    entries.sort_by_key(|e| e.at);
    entries
}

#[test]
fn a_growing_ledger_month_changes_only_its_last_small_part_and_is_read_in_order() {
    let (s, d) = (server(), desktop());
    let mut all = Vec::new();
    let mut before = std::collections::BTreeMap::new();
    for round in 0..40_i64 {
        let added: Vec<LedgerEntry> = (0..8).map(|i| write_entry(T0 + round, &format!("{round}-{i}"), 10_000)).collect();
        add_to_own_ledger(&s, &added);
        all.extend(added);
        s.store.export_shared();
        let now = shared_parts_of(&s, SHARED_LEDGER_DIR);
        let last_before = ledger::month_file_name("2026-10", before.len());
        for (name, text) in &before {
            assert!(*name == last_before || now[name] == *text, "round {round}: {name} was full and changed");
        }
        assert!(now.values().all(|t| t.len() <= shared::LOG_PART));
        before = now;
    }
    assert!(before.len() > 11, "parts numbered 10 and above: {}", before.len());
    assert_eq!(lines_read_by_0_15_0(&before).len(), all.len());
    sync_shared_files_of(&s, &d);
    assert_eq!(d.store.log(&LedgerQuery { since: Some(T0), ..LedgerQuery::default() }).len(), all.len());
    let read: Vec<LedgerEntry> = ledger::Ledger::read_folder(&d.vault, &format!("{SHARED_LEDGER_DIR}/d_server"), &LedgerQuery::default());
    assert_eq!(read, all);
}

#[test]
fn entries_of_one_moment_keep_their_order_across_ten_parts() {
    let (s, d) = (server(), desktop());
    let all: Vec<LedgerEntry> = (0..300).map(|i| write_entry(T0, &i.to_string(), 10_000)).collect();
    add_to_own_ledger(&s, &all);
    s.store.export_shared();
    sync_shared_files_of(&s, &d);
    let read = ledger::Ledger::read_folder(&d.vault, &format!("{SHARED_LEDGER_DIR}/d_server"), &LedgerQuery::default());
    assert!(shared_parts_of(&d, SHARED_LEDGER_DIR).len() > 10);
    assert_eq!(read, all);
}

#[test]
fn a_month_shared_in_large_parts_goes_on_in_large_parts() {
    let s = server();
    let mut all: Vec<LedgerEntry> = (0..300).map(|i| write_entry(T0 + i, &i.to_string(), 10_000)).collect();
    add_to_own_ledger(&s, &all);
    let own = s.vault.storage().read(&NotePath::new(format!("{}/d_server/2026-10.jsonl", ledger::LEDGER_DIR))).unwrap();
    let first = NotePath::new(format!("{SHARED_LEDGER_DIR}/d_server/2026-10.jsonl"));
    s.vault.storage().write_atomic(&first, &own).unwrap();
    s.store.export_shared();
    assert_eq!(shared_parts_of(&s, SHARED_LEDGER_DIR), [("2026-10.jsonl".to_string(), own.clone())].into(), "nothing to upload again");

    let added: Vec<LedgerEntry> = (300..500).map(|i| write_entry(T0 + i, &i.to_string(), 10_000)).collect();
    add_to_own_ledger(&s, &added);
    all.extend(added);
    s.store.export_shared();
    let parts = shared_parts_of(&s, SHARED_LEDGER_DIR);
    assert_eq!(parts.keys().collect::<Vec<_>>(), ["2026-10.2.jsonl", "2026-10.jsonl"]);
    assert!(parts["2026-10.jsonl"].starts_with(&own) && parts["2026-10.jsonl"].len() <= shared::MAX_FILE);
    assert_eq!(lines_read_by_0_15_0(&parts), all);
}

#[test]
fn a_ledger_line_longer_than_a_part_is_shared_in_a_part_of_its_own() {
    let s = server();
    let long = write_entry(T0, "long", 2 * shared::LOG_PART);
    add_to_own_ledger(&s, std::slice::from_ref(&long));
    s.store.export_shared();
    let first = shared_parts_of(&s, SHARED_LEDGER_DIR);
    let after: Vec<LedgerEntry> = (1..60).map(|i| write_entry(T0 + i, &i.to_string(), 10_000)).collect();
    add_to_own_ledger(&s, &after);
    s.store.export_shared();
    let parts = shared_parts_of(&s, SHARED_LEDGER_DIR);
    assert_eq!(parts["2026-10.jsonl"], first["2026-10.jsonl"]);
    assert_eq!(parts.len(), 4, "the lines after it go on in small parts");
    let read = ledger::Ledger::read_folder(&s.vault, &format!("{SHARED_LEDGER_DIR}/d_server"), &LedgerQuery::default());
    assert_eq!(read, [vec![long], after].concat());
}

#[derive(Default)]
struct OneUnreadableFile {
    files: MemFs,
    unreadable: std::sync::Mutex<Option<NotePath>>,
}

impl Storage for OneUnreadableFile {
    fn list(&self) -> quire_vault::Result<Vec<NotePath>> {
        self.files.list()
    }

    fn read_bytes(&self, path: &NotePath) -> quire_vault::Result<Vec<u8>> {
        if self.unreadable.lock().unwrap().as_ref() == Some(path) {
            return Err(VaultError::Locked(path.to_string()));
        }
        self.files.read_bytes(path)
    }

    fn write_bytes_atomic(&self, path: &NotePath, bytes: &[u8]) -> quire_vault::Result<()> {
        self.files.write_bytes_atomic(path, bytes)
    }

    fn rename(&self, from: &NotePath, to: &NotePath) -> quire_vault::Result<()> {
        self.files.rename(from, to)
    }

    fn trash(&self, path: &NotePath) -> quire_vault::Result<()> {
        self.files.trash(path)
    }

    fn exists(&self, path: &NotePath) -> bool {
        self.files.exists(path)
    }

    fn modified(&self, path: &NotePath) -> quire_vault::Result<std::time::SystemTime> {
        self.files.modified(path)
    }

    fn absolute(&self, path: &NotePath) -> Option<std::path::PathBuf> {
        self.files.absolute(path)
    }

    fn list_under(&self, folder: &str) -> quire_vault::Result<Vec<NotePath>> {
        self.files.list_under(folder)
    }

    fn remove(&self, path: &NotePath) -> quire_vault::Result<()> {
        self.files.remove(path)
    }
}

#[test]
fn a_month_that_cant_be_read_stays_shared_as_it_was_and_is_told() {
    let own_ledger = format!("{}/d_server/2026-10.jsonl", ledger::LEDGER_DIR);
    for (dir, unreadable) in [
        (SHARED_LEDGER_DIR, own_ledger),
        (SHARED_LEDGER_DIR, format!("{SHARED_LEDGER_DIR}/d_server/2026-10.jsonl")),
        (TEXTS_DIR, format!("{TEXTS_DIR}/d_server/2026-10.jsonl")),
    ] {
        let storage = Arc::new(OneUnreadableFile::default());
        let vault = Vault::new(Arc::<OneUnreadableFile>::clone(&storage));
        let clock = FixedClock::new(T0);
        let device = DeviceInfo { id: "d_server".into(), name: "home server".into() };
        let s = Dev { store: AgentStore::open(&vault, device, Arc::<FixedClock>::clone(&clock)), vault, clock };
        create_note(&s, 1);
        let before = shared_parts_of(&s, dir);
        assert_eq!(before.len(), 1);
        submit_note(&s, 2);
        *storage.unreadable.lock().unwrap() = Some(NotePath::new(&unreadable));
        s.store.export_shared();
        let told = s.vault.take_history_trouble().unwrap();
        *storage.unreadable.lock().unwrap() = None;
        assert_eq!(shared_parts_of(&s, dir), before, "{unreadable}");
        assert!(told.contains("couldn't read its review history of 2026-10"), "{told}");
        s.store.export_shared();
        assert_ne!(shared_parts_of(&s, dir), before, "shared once it can be read: {unreadable}");
    }
}

fn text_that_does_not_compress(seed: u64) -> String {
    let mut x = 0x2545_F491_4F6C_DD1D ^ (seed + 1);
    let mut text = String::new();
    while text.len() < 60_000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        writeln!(text, "{x:016x}").unwrap();
    }
    text
}

fn submit_note(s: &Dev, seed: u64) -> ContentHash {
    let text = text_that_does_not_compress(seed);
    s.clock.advance(60_000);
    s.store
        .submit(&agent(), ChangeSet::one(Change::Create { path: NotePath::new(format!("wiki/T{seed}.md")), text: text.clone() }))
        .unwrap();
    ContentHash::of(&text)
}

fn create_note(s: &Dev, seed: u64) -> ContentHash {
    let hash = submit_note(s, seed);
    s.store.export_shared();
    hash
}

#[test]
fn shared_texts_grow_in_small_parts_and_every_text_is_found() {
    let (s, d) = (server(), desktop());
    let mut hashes = Vec::new();
    let mut before = std::collections::BTreeMap::new();
    for seed in 0..80 {
        hashes.push(create_note(&s, seed));
        let now = shared_parts_of(&s, TEXTS_DIR);
        let changed = before.iter().filter(|(name, text)| now[*name] != **text).count();
        assert!(changed <= 1 && now.values().all(|t| t.len() <= shared::LOG_PART));
        before = now;
    }
    assert!(before.len() > 10, "{}", before.len());
    sync_shared_files_of(&s, &d);
    assert!(hashes.iter().all(|h| d.store.shared_text(h).is_some()));
    assert_eq!(s.store.export_shared(), 0, "nothing new, nothing written");
}

#[test]
fn a_large_texts_file_is_left_as_it_is_and_goes_on_in_a_small_part() {
    let s = server();
    let first: Vec<ContentHash> = (0..12).map(|seed| create_note(&s, seed)).collect();
    let parts = shared_parts_of(&s, TEXTS_DIR);
    let large: String = (1..=parts.len()).map(|n| parts[&ledger::month_file_name("2026-10", n)].as_str()).collect();
    let st = s.vault.storage();
    for f in st.list_under(&format!("{TEXTS_DIR}/d_server")).unwrap() {
        st.remove(&f).unwrap();
    }
    st.write_atomic(&NotePath::new(format!("{TEXTS_DIR}/d_server/2026-10.jsonl")), &large).unwrap();
    let added = create_note(&s, 12);
    let parts = shared_parts_of(&s, TEXTS_DIR);
    assert_eq!(parts.len(), 2);
    assert_eq!(parts["2026-10.jsonl"], large);
    assert!(first.iter().chain([&added]).all(|h| s.store.shared_text(h).is_some()));
}
