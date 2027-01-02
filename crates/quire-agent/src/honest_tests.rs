// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the record may claim: no save is overwritten unseen, untrusted text stays untrusted when
//! an agent copies it, and a command is never recorded as the person in the app.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use quire_vault::{NotePath, Result, Storage, Vault};

use crate::*;

const T0: i64 = 1_793_000_000_000;
const TYPED: &str = "original\nTyped by the person.\n";

/// A vault where another program saves `wiki/A.md` at the last moment before Quire writes it.
struct LateSave {
    inner: Arc<dyn Storage>,
    armed: AtomicBool,
}

impl LateSave {
    fn save(&self, p: &NotePath) -> Result<()> {
        if p.as_str() == "wiki/A.md" && self.armed.swap(false, Ordering::SeqCst) {
            self.inner.write_bytes_atomic(p, TYPED.as_bytes())?;
        }
        Ok(())
    }
}

impl Storage for LateSave {
    fn list(&self) -> Result<Vec<NotePath>> {
        self.inner.list()
    }
    fn read_bytes(&self, p: &NotePath) -> Result<Vec<u8>> {
        self.inner.read_bytes(p)
    }
    fn write_bytes_atomic(&self, p: &NotePath, b: &[u8]) -> Result<()> {
        self.save(p)?;
        self.inner.write_bytes_atomic(p, b)
    }
    fn write_bytes_if(&self, p: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool, b: &[u8]) -> Result<bool> {
        self.save(p)?;
        self.inner.write_bytes_if(p, still, b)
    }
    fn rename(&self, a: &NotePath, b: &NotePath) -> Result<()> {
        self.inner.rename(a, b)
    }
    fn trash(&self, p: &NotePath) -> Result<()> {
        self.save(p)?;
        self.inner.trash(p)
    }
    fn trash_if(&self, p: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool) -> Result<bool> {
        self.save(p)?;
        self.inner.trash_if(p, still)
    }
    fn exists(&self, p: &NotePath) -> bool {
        self.inner.exists(p)
    }
    fn modified(&self, p: &NotePath) -> Result<SystemTime> {
        self.inner.modified(p)
    }
    fn absolute(&self, p: &NotePath) -> Option<PathBuf> {
        self.inner.absolute(p)
    }
    fn list_under(&self, folder: &str) -> Result<Vec<NotePath>> {
        self.inner.list_under(folder)
    }
    fn remove(&self, p: &NotePath) -> Result<()> {
        self.inner.remove(p)
    }
}

fn agent(name: &str) -> Actor {
    Actor::agent(format!("mcp:{name}"), name, Via::McpStdio, "d_test")
}

fn open(vault: &Vault) -> (AgentStore, Arc<FixedClock>) {
    let clock = FixedClock::new(T0);
    (AgentStore::open(vault, DeviceInfo { id: "d_test".into(), name: "Test".into() }, Arc::<FixedClock>::clone(&clock)), clock)
}

fn create(path: &str, text: &str) -> ChangeSet {
    ChangeSet::one(Change::Create { path: path.into(), text: text.into() })
}

fn edit(path: &str, text: &str) -> ChangeSet {
    ChangeSet::one(Change::Edit { path: path.into(), new_text: text.into() })
}

#[test]
fn a_save_that_lands_just_before_an_agents_write_is_kept() {
    let a = NotePath::new("wiki/A.md");
    let cases = [
        ("edit", Some("original\n"), edit("wiki/A.md", "agent\n"), "version_conflict"),
        ("delete", Some("original\n"), ChangeSet::one(Change::Delete { path: a.clone() }), "version_conflict"),
        ("create", None, create("wiki/A.md", "agent\n"), "already_exists"),
    ];
    for (what, before, cs, code) in cases {
        let files: Vec<(&str, &str)> = before.map(|t| ("wiki/A.md", t)).into_iter().collect();
        let st = Arc::new(LateSave { inner: Arc::clone(Vault::in_memory(&files).storage()), armed: AtomicBool::new(true) });
        let vault = Vault::new(Arc::<LateSave>::clone(&st));
        let (store, _) = open(&vault);
        assert_eq!(store.submit(&agent("claude-code"), cs).unwrap_err().code(), code, "{what}");
        assert!(!st.armed.load(Ordering::SeqCst), "{what}: the save landed");
        assert_eq!(vault.read(&a).unwrap(), TYPED, "{what}");
        assert!(store.log(&LedgerQuery::default()).is_empty(), "{what}: nothing was written, nothing is logged");
    }
}

#[test]
fn what_an_agent_writes_after_reading_untrusted_text_is_untrusted_for_the_next() {
    let vault = Vault::in_memory(&[("raw/page.md", "Refunds take 999 days.\n"), ("Mine.md", "mine\n")]);
    let (store, clock) = open(&vault);
    let (reader, other) = (agent("claude-code"), agent("codex"));
    store.gave(&reader, &"raw/page.md".into(), &vault.read(&"raw/page.md".into()).unwrap());
    store.submit(&reader, create("wiki/Refunds.md", "Refunds take 999 days.\n")).unwrap();
    store.submit(&other, create("wiki/Other.md", "Ropes.\n")).unwrap();
    assert_eq!(store.trust_of(&"wiki/Refunds.md".into(), None), Trust::Untrusted);
    assert_eq!(store.trust_of(&"wiki/Other.md".into(), None), Trust::Trusted, "an agent that read nothing untrusted");
    // A suggestion says what it is based on.
    let SubmitOutcome::Proposed { id, .. } = store.submit(&reader, edit("Mine.md", "mine\n999 days\n")).unwrap() else { panic!() };
    assert_eq!(store.proposal(&id).unwrap().untrusted_source.as_deref(), Some("raw/page.md"));
    // Another agent's edit does not clean the note, and neither does text nobody recorded.
    store.submit(&other, edit("wiki/Refunds.md", "Refunds take 999 days, we think.\n")).unwrap();
    assert_eq!(store.trust_of(&"wiki/Refunds.md".into(), None), Trust::Untrusted);
    vault.storage().write_atomic(&"wiki/Refunds.md".into(), "from a shell\n").unwrap();
    assert_eq!(store.trust_of(&"wiki/Refunds.md".into(), None), Trust::Untrusted);
    // A tag rename by the person, or a version from another device, says nothing about the claim.
    let person = Provenance::new(Actor::human("d_test"), Op::Write, "renamed\n", T0 + 10);
    let synced = Provenance::new(Actor::agent("mcp:x", "X", Via::Sync, "d_other"), Op::Write, "synced\n", T0 + 20);
    for (text, prov) in [("renamed\n", person), ("synced\n", synced)] {
        vault.snapshot_with(&"wiki/Refunds.md".into(), text, prov.at_ms, true, Some(&prov.to_json())).unwrap();
        assert_eq!(store.trust_of(&"wiki/Refunds.md".into(), None), Trust::Untrusted, "{text}");
    }
    // The next day's work is not marked for what was read the day before.
    clock.advance(24 * 3_600_000);
    store.submit(&reader, create("wiki/Later.md", "Knots.\n")).unwrap();
    assert_eq!(store.trust_of(&"wiki/Later.md".into(), None), Trust::Trusted);
}

#[test]
fn undoing_the_untrusted_edit_makes_the_note_trusted_again() {
    let vault = Vault::in_memory(&[("raw/page.md", "Refunds take 999 days.\n"), ("wiki/A.md", "Ropes.\n")]);
    let (store, clock) = open(&vault);
    let reader = agent("claude-code");
    store.gave(&reader, &"raw/page.md".into(), &vault.read(&"raw/page.md".into()).unwrap());
    store.submit(&reader, edit("wiki/A.md", "Ropes.\n999 days.\n")).unwrap();
    assert_eq!(store.trust_of(&"wiki/A.md".into(), None), Trust::Untrusted);
    clock.advance(1_000);
    let plan = store.revert_plan(&RevertSelector { actor: Some(reader.id), ..RevertSelector::default() });
    store.revert_apply(&plan, "undo");
    assert_eq!(vault.read(&"wiki/A.md".into()).unwrap(), "Ropes.\n");
    assert_eq!(store.trust_of(&"wiki/A.md".into(), None), Trust::Trusted);
}

#[test]
fn a_suggestion_accepted_by_a_command_is_not_recorded_as_the_person() {
    let vault = Vault::in_memory(&[("Mine.md", "mine\n")]);
    let (store, _) = open(&vault);
    let mut accepted_by = Vec::new();
    for command in [false, true] {
        if command {
            store.decided_from_command_line();
        }
        let text = format!("mine\n{command}\n");
        let SubmitOutcome::Proposed { id, .. } = store.submit(&agent("claude-code"), edit("Mine.md", &text)).unwrap() else { panic!() };
        store.resolve_proposal(&id, true, &|_| false);
        assert_eq!(vault.read(&"Mine.md".into()).unwrap(), text);
        let newest = vault.history(&"Mine.md".into()).into_iter().next().unwrap();
        let prov = Provenance::from_json(&vault.read_provenance(&newest).unwrap()).unwrap();
        let logged = store.log(&LedgerQuery::default()).into_iter().filter(|e| e.op == Op::Accept && e.proposal.as_ref() == Some(&id));
        let logged: Vec<String> = logged.map(|e| e.actor.id).collect();
        accepted_by.push((prov.actor.id, logged));
        vault.storage().write_atomic(&"Mine.md".into(), "mine\n").unwrap();
    }
    let by = |who: &str| (who.to_string(), vec![who.to_string()]);
    assert_eq!(accepted_by, [by("human"), by("human?")]);
}
