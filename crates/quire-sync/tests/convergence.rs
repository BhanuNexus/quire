// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test; it builds fixtures with std directly"
)]

use quire_sync::{DeviceId, Engine, LocalStore, MemoryServer, MemoryStore, SpaceId, SyncState, VaultKey};

const TODAY: &str = "2026-11-01";

struct Device {
    engine: Engine,
    store: MemoryStore,
}

fn devices(n: usize) -> (MemoryServer, Vec<Device>) {
    let server = MemoryServer::new();
    let key = VaultKey::generate().unwrap();
    let space = SpaceId::random().unwrap();
    let devs = (0..n)
        .map(|i| Device {
            engine: Engine::new(space.clone(), DeviceId::random().unwrap(), format!("device {i}"), key.keys(), SyncState::default()),
            store: MemoryStore::default(),
        })
        .collect();
    (server, devs)
}

fn sync(d: &mut Device, server: &MemoryServer) -> quire_sync::Report {
    d.engine.sync(&mut d.store, server, TODAY).unwrap()
}

#[expect(clippy::print_stderr, reason = "prints the state of a run that doesn't settle")]
fn settle(devs: &mut [Device], server: &MemoryServer) {
    for round in 0..10 {
        let mut changed = false;
        for (i, d) in devs.iter_mut().enumerate() {
            let r = sync(d, server);
            if round >= 7 && std::env::var_os("SYNC_TRACE").is_some() {
                eprintln!("round {round} dev {i}: {r:?}\n  {:?}", d.store.0);
            }
            changed |= r.changed_anything();
        }
        if !changed {
            return;
        }
    }
    panic!("devices never settled");
}

fn put(d: &mut Device, path: &str, text: &str) {
    d.store.write(path, text).unwrap();
}

#[test]
fn notes_travel_and_renames_and_deletes_follow() {
    let (server, mut devs) = devices(2);
    put(&mut devs[0], "Plan.md", "# Plan\nShip it.\n");
    put(&mut devs[0], "Ideas.md", "# Ideas\n");
    settle(&mut devs, &server);
    assert_eq!(devs[1].store, devs[0].store);

    let text = devs[0].store.0.remove("Plan.md").unwrap();
    put(&mut devs[0], "Projects/Plan.md", &text);
    settle(&mut devs, &server);
    assert!(devs[1].store.0.contains_key("Projects/Plan.md") && !devs[1].store.0.contains_key("Plan.md"));

    devs[1].store.0.remove("Ideas.md");
    settle(&mut devs, &server);
    assert!(!devs[0].store.0.contains_key("Ideas.md"));
    assert_eq!(devs[0].store, devs[1].store);
}

#[test]
fn concurrent_edits_to_different_lines_merge() {
    let (server, mut devs) = devices(2);
    put(&mut devs[0], "Plan.md", "# Plan\none\ntwo\nthree\n");
    settle(&mut devs, &server);
    put(&mut devs[0], "Plan.md", "# Plan\nONE\ntwo\nthree\n");
    put(&mut devs[1], "Plan.md", "# Plan\none\ntwo\nTHREE\n");
    sync(&mut devs[0], &server);
    let r = sync(&mut devs[1], &server);
    assert_eq!(r.merged, vec!["Plan.md".to_string()]);
    settle(&mut devs, &server);
    assert_eq!(devs[0].store.read("Plan.md").unwrap(), "# Plan\nONE\ntwo\nTHREE\n");
    assert_eq!(devs[0].store, devs[1].store);
}

#[test]
fn overlapping_edits_keep_both_versions() {
    let (server, mut devs) = devices(2);
    put(&mut devs[0], "Plan.md", "# Plan\nShip it.\n");
    settle(&mut devs, &server);
    put(&mut devs[0], "Plan.md", "# Plan\nShip it on Friday.\n");
    put(&mut devs[1], "Plan.md", "# Plan\nShip it to everyone.\n");
    sync(&mut devs[0], &server);
    let r = sync(&mut devs[1], &server);
    assert_eq!(r.conflict_copies, vec!["Plan (conflict from device 0 2026-11-01).md".to_string()]);
    settle(&mut devs, &server);
    assert_eq!(devs[0].store, devs[1].store);
    let all: String = devs[0].store.0.values().cloned().collect();
    assert!(all.contains("Ship it on Friday.") && all.contains("Ship it to everyone."));
}

#[test]
fn an_edit_beats_a_delete() {
    let (server, mut devs) = devices(2);
    put(&mut devs[0], "Plan.md", "# Plan\n");
    settle(&mut devs, &server);
    devs[0].store.0.remove("Plan.md");
    put(&mut devs[1], "Plan.md", "# Plan\nStill needed.\n");
    sync(&mut devs[0], &server);
    let r = sync(&mut devs[1], &server);
    assert_eq!(r.kept_over_delete, vec!["Plan.md".to_string()]);
    settle(&mut devs, &server);
    assert_eq!(devs[0].store.read("Plan.md").unwrap(), "# Plan\nStill needed.\n");

    put(&mut devs[0], "Plan.md", "# Plan\nStill needed.\nMore.\n");
    devs[1].store.0.remove("Plan.md");
    sync(&mut devs[0], &server);
    sync(&mut devs[1], &server);
    settle(&mut devs, &server);
    assert_eq!(devs[1].store.read("Plan.md").unwrap(), "# Plan\nStill needed.\nMore.\n");
}

#[test]
fn the_same_new_name_on_two_devices_keeps_both_texts() {
    let (server, mut devs) = devices(2);
    put(&mut devs[0], "Today.md", "# Today\nfrom laptop\n");
    put(&mut devs[1], "Today.md", "# Today\nfrom phone\n");
    settle(&mut devs, &server);
    assert_eq!(devs[0].store, devs[1].store);
    let all: String = devs[0].store.0.values().cloned().collect();
    assert!(all.contains("from laptop") && all.contains("from phone"), "{all}");
}

#[test]
fn offline_device_catches_up() {
    let (server, mut devs) = devices(3);
    put(&mut devs[0], "A.md", "a\n");
    settle(&mut devs, &server);
    server.set_offline(true);
    let d = &mut devs[2];
    assert!(d.engine.sync(&mut d.store, &server, TODAY).is_err());
    put(&mut devs[2], "A.md", "a\noffline edit\n");
    server.set_offline(false);
    put(&mut devs[1], "B.md", "b\n");
    settle(&mut devs, &server);
    assert_eq!(devs[0].store.read("A.md").unwrap(), "a\noffline edit\n");
    assert_eq!(devs[2].store.read("B.md").unwrap(), "b\n");
}

#[test]
fn the_server_sees_no_names_or_text() {
    let (server, mut devs) = devices(1);
    put(&mut devs[0], "Secret Project/Launch Plan.md", "# Launch\nCodename BLUEBIRD\n");
    settle(&mut devs, &server);
    let dump = serde_json::to_string(&server.dump()).unwrap();
    for leak in ["Secret", "Launch", "BLUEBIRD", ".md"] {
        assert!(!dump.contains(leak), "server can read {leak:?}");
    }
}

#[test]
fn state_survives_a_restart() {
    let (server, mut devs) = devices(2);
    put(&mut devs[0], "A.md", "a\n");
    settle(&mut devs, &server);
    let saved = serde_json::to_string(&devs[1].engine.state).unwrap();
    let restored: SyncState = serde_json::from_str(&saved).unwrap();
    assert_eq!(restored, devs[1].engine.state);
    let before = server.len();
    devs[1].engine.state = restored;
    sync(&mut devs[1], &server);
    assert_eq!(server.len(), before, "a restarted device doesn't re-upload what's already synced");
}

#[test]
fn attachments_travel_rename_and_are_remembered_by_hash() {
    let (server, mut devs) = devices(2);
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";
    put(&mut devs[0], "attachments/pixel.png", png);
    put(&mut devs[0], "Note.md", "![[pixel.png]]\n");
    settle(&mut devs, &server);
    assert_eq!(devs[1].store.read("attachments/pixel.png").unwrap(), png);
    let state = serde_json::to_string(&devs[1].engine.state).unwrap();
    assert!(!state.contains(png) && state.contains(&quire_sync::Print::of(png).to_hex()), "the state keeps a hash, not the file");
    let before = server.len();
    let t = devs[1].store.0.remove("attachments/pixel.png").unwrap();
    put(&mut devs[1], "attachments/dot.png", &t);
    settle(&mut devs, &server);
    assert_eq!(server.len(), before + 1, "a rename is one revision, not a delete and a new file");
    assert_eq!(devs[0].store.read("attachments/dot.png").unwrap(), png);
    assert!(devs[0].store.read("attachments/pixel.png").is_none());
}

#[test]
fn an_attachment_changed_on_two_devices_keeps_both_never_merged() {
    let (server, mut devs) = devices(2);
    put(&mut devs[0], "diagram.svg", "<svg>\nold\n</svg>\n");
    settle(&mut devs, &server);
    put(&mut devs[0], "diagram.svg", "<svg>\nold\n</svg>\n<!-- a -->\n");
    put(&mut devs[1], "diagram.svg", "<!-- b -->\n<svg>\nold\n</svg>\n");
    sync(&mut devs[0], &server);
    let r = sync(&mut devs[1], &server);
    assert!(r.merged.is_empty() && r.conflict_copies.len() == 1, "{r:?}");
    settle(&mut devs, &server);
    assert_eq!(devs[0].store, devs[1].store);
    let all: Vec<&String> = devs[0].store.0.values().collect();
    assert!(all.iter().any(|t| t.contains("<!-- a -->") && !t.contains("<!-- b -->")));
    assert!(all.iter().any(|t| t.contains("<!-- b -->") && !t.contains("<!-- a -->")));
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const NAMES: [&str; 6] = ["A.md", "B.md", "Notes/C.md", "Notes/D.md", "E.md", "files/pic.png"];

fn random_edit(d: &mut Device, rng: &mut Rng, token: &mut u64, additive: bool) -> Option<String> {
    *token += 1;
    let word = format!("w{token}");
    let paths = d.store.list().unwrap();
    let choice = rng.below(if additive { 3 } else { 6 });
    match choice {
        0 | 1 if !paths.is_empty() => {
            let p = paths[rng.below(paths.len())].clone();
            let mut lines: Vec<String> = d.store.read(&p).unwrap().lines().map(str::to_string).collect();
            let at = rng.below(lines.len() + 1);
            lines.insert(at, word.clone());
            put(d, &p, &(lines.join("\n") + "\n"));
            Some(word)
        }
        0..=2 => {
            let p = NAMES[rng.below(NAMES.len())];
            let mut text = d.store.read(p).unwrap_or_default();
            text.push_str(&word);
            text.push('\n');
            put(d, p, &text);
            Some(word)
        }
        3 if !paths.is_empty() => {
            let p = paths[rng.below(paths.len())].clone();
            let mut lines: Vec<String> = d.store.read(&p).unwrap().lines().map(str::to_string).collect();
            if !lines.is_empty() {
                let i = rng.below(lines.len());
                lines[i] = word;
            }
            put(d, &p, &(lines.join("\n") + "\n"));
            None
        }
        4 if !paths.is_empty() => {
            let p = paths[rng.below(paths.len())].clone();
            d.store.0.remove(&p);
            None
        }
        5 if !paths.is_empty() => {
            let p = paths[rng.below(paths.len())].clone();
            let to = NAMES[rng.below(NAMES.len())];
            if !d.store.0.contains_key(to) {
                let t = d.store.0.remove(&p).unwrap();
                put(d, to, &t);
            }
            None
        }
        _ => None,
    }
}

fn simulate(seed: u64, n_devices: usize, steps: usize, additive: bool) {
    let (server, mut devs) = devices(n_devices);
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut token = 0;
    let mut written = Vec::new();
    for _ in 0..steps {
        let i = rng.below(devs.len());
        if rng.below(3) == 0 {
            sync(&mut devs[i], &server);
        } else if let Some(w) = random_edit(&mut devs[i], &mut rng, &mut token, additive) {
            written.push(w);
        }
    }
    settle(&mut devs, &server);
    for d in &devs[1..] {
        assert_eq!(d.store, devs[0].store, "seed {seed}: devices disagree");
    }
    if additive {
        let all: String = devs[0].store.0.values().cloned().collect::<Vec<_>>().join("\n");
        for w in &written {
            assert!(all.split_whitespace().any(|x| x == w), "seed {seed}: lost {w}\n{all}");
        }
    }
}

#[test]
fn random_edits_never_lose_text() {
    for seed in 1..=300 {
        simulate(seed, 3, 60, true);
    }
}

#[test]
fn random_edits_renames_and_deletes_converge() {
    if let Some(seed) = std::env::var("SYNC_SEED").ok().and_then(|s| s.parse().ok()) {
        simulate(seed, 4, 80, false);
        return;
    }
    for seed in 1..=300 {
        simulate(seed, 4, 80, false);
    }
}

struct Racing<'a, F: FnMut()> {
    inner: &'a MemoryServer,
    before_first_push: std::cell::RefCell<Option<F>>,
}

impl<F: FnMut()> quire_sync::Transport for Racing<'_, F> {
    fn pull(&self, after: u64) -> Result<Vec<quire_sync::Revision>, quire_sync::TransportError> {
        self.inner.pull(after)
    }
    fn push(&self, rev: &quire_sync::Revision) -> Result<quire_sync::PushOutcome, quire_sync::TransportError> {
        if let Some(mut f) = self.before_first_push.borrow_mut().take() {
            f();
        }
        self.inner.push(rev)
    }
    fn history(&self, file: &quire_sync::FileId) -> Result<Vec<quire_sync::Revision>, quire_sync::TransportError> {
        self.inner.history(file)
    }
}

#[test]
fn a_push_that_loses_the_race_pulls_merges_and_retries() {
    let (server, mut devs) = devices(2);
    put(&mut devs[0], "Plan.md", "# Plan\none\ntwo\nthree\n");
    settle(&mut devs, &server);
    put(&mut devs[0], "Plan.md", "# Plan\nONE\ntwo\nthree\n");
    put(&mut devs[1], "Plan.md", "# Plan\none\ntwo\nTHREE\n");
    let (first, rest) = devs.split_at_mut(1);
    let other = &mut rest[0];
    let racing = Racing {
        inner: &server,
        before_first_push: std::cell::RefCell::new(Some(|| {
            other.engine.sync(&mut other.store, &server, TODAY).unwrap();
        })),
    };
    let r = first[0].engine.sync(&mut first[0].store, &racing, TODAY).unwrap();
    assert_eq!(r.merged, vec!["Plan.md".to_string()], "lost the race, then merged");
    settle(&mut devs, &server);
    assert_eq!(devs[0].store.read("Plan.md").unwrap(), "# Plan\nONE\ntwo\nTHREE\n");
    assert_eq!(devs[0].store, devs[1].store);
}

#[test]
fn a_remote_rename_never_overwrites_an_unsynced_file() {
    let (server, mut devs) = devices(2);
    put(&mut devs[0], "Draft.md", "draft\n");
    settle(&mut devs, &server);
    put(&mut devs[1], "Final.md", "my unsynced final\n");
    let t = devs[0].store.0.remove("Draft.md").unwrap();
    put(&mut devs[0], "Final.md", &t);
    sync(&mut devs[0], &server);
    sync(&mut devs[1], &server);
    settle(&mut devs, &server);
    let all: String = devs[1].store.0.values().cloned().collect();
    assert!(all.contains("my unsynced final") && all.contains("draft"), "{:?}", devs[1].store);
    assert_eq!(devs[0].store, devs[1].store);
}

#[derive(Default)]
struct Guarded {
    inner: MemoryStore,
    seen: std::collections::HashMap<String, Option<String>>,
}

impl LocalStore for Guarded {
    fn list(&self) -> Result<Vec<String>, String> {
        self.inner.list()
    }
    fn read(&self, path: &str) -> Option<String> {
        self.inner.read(path)
    }
    fn write(&mut self, path: &str, text: &str) -> Result<(), String> {
        if let Some(expected) = self.seen.get(path)
            && self.inner.read(path) != *expected
        {
            return Err("changed while syncing".into());
        }
        self.inner.write(path, text)
    }
    fn remove(&mut self, path: &str) -> Result<(), String> {
        self.inner.remove(path)
    }
}

#[test]
fn a_failed_write_is_retried_not_skipped() {
    let server = MemoryServer::new();
    let key = VaultKey::generate().unwrap();
    let space = SpaceId::random().unwrap();
    let mut a = Engine::new(space.clone(), DeviceId::random().unwrap(), "a", key.keys(), SyncState::default());
    let mut b = Engine::new(space, DeviceId::random().unwrap(), "b", key.keys(), SyncState::default());
    let (mut sa, mut sb) = (MemoryStore::default(), Guarded::default());
    sa.write("A.md", "one\n").unwrap();
    a.sync(&mut sa, &server, TODAY).unwrap();
    sb.seen.insert("A.md".into(), Some("something else".into()));
    assert!(b.sync(&mut sb, &server, TODAY).is_err(), "A.md changed underneath");
    assert_eq!(b.state.cursor, 0, "the unapplied revision isn't skipped");
    sb.seen.clear();
    b.sync(&mut sb, &server, TODAY).unwrap();
    assert_eq!(sb.inner.read("A.md").unwrap(), "one\n");
}

#[test]
fn the_same_new_note_with_the_same_text_on_two_devices_is_one_note() {
    for attempt in 0..12 {
        let (server, mut devs) = devices(4);
        let text = "# Plan\nWritten by the agent.\n";
        put(&mut devs[0], "Plan.md", text);
        put(&mut devs[1], "Plan.md", text);
        let (first, rest) = devs.split_at_mut(1);
        let other = &mut rest[0];
        let racing = Racing {
            inner: &server,
            before_first_push: std::cell::RefCell::new(Some(|| {
                other.engine.sync(&mut other.store, &server, TODAY).unwrap();
            })),
        };
        first[0].engine.sync(&mut first[0].store, &racing, TODAY).unwrap();
        settle(&mut devs[..3], &server);
        for d in &devs[..3] {
            assert_eq!(d.store.list().unwrap(), ["Plan.md"], "attempt {attempt}: {:?}", d.store);
            assert_eq!(d.store.read("Plan.md").as_deref(), Some(text));
        }
        put(&mut devs[2], "Plan.md", "# Plan\nWritten by the agent.\nThen by me.\n");
        settle(&mut devs[..3], &server);
        for d in &devs[..3] {
            assert_eq!(d.store.read("Plan.md").as_deref(), Some("# Plan\nWritten by the agent.\nThen by me.\n"));
            assert_eq!(d.store.list().unwrap().len(), 1, "attempt {attempt}: {:?}", d.store);
        }
        sync(&mut devs[3], &server);
        assert_eq!(devs[3].store, devs[0].store, "attempt {attempt}");
    }
}

#[test]
fn the_same_new_name_with_different_texts_on_racing_devices_keeps_both() {
    let (server, mut devs) = devices(2);
    put(&mut devs[0], "Plan.md", "# Plan\nfrom laptop\n");
    put(&mut devs[1], "Plan.md", "# Plan\nfrom phone\n");
    let (first, rest) = devs.split_at_mut(1);
    let other = &mut rest[0];
    let racing = Racing {
        inner: &server,
        before_first_push: std::cell::RefCell::new(Some(|| {
            other.engine.sync(&mut other.store, &server, TODAY).unwrap();
        })),
    };
    first[0].engine.sync(&mut first[0].store, &racing, TODAY).unwrap();
    settle(&mut devs, &server);
    assert_eq!(devs[0].store, devs[1].store);
    let all: String = devs[0].store.0.values().cloned().collect();
    assert!(all.contains("from laptop") && all.contains("from phone"), "{all}");
}

#[derive(Default)]
struct Flaky {
    inner: MemoryStore,
    unlisted: bool,
    stuck: std::collections::BTreeSet<String>,
}

impl LocalStore for Flaky {
    fn list(&self) -> Result<Vec<String>, String> {
        if self.unlisted {
            return Err("the folder is gone".into());
        }
        Ok(self.inner.list()?.into_iter().filter(|p| !self.stuck.contains(p)).collect())
    }
    fn read(&self, path: &str) -> Option<String> {
        if self.unlisted || self.stuck.contains(path) { None } else { self.inner.read(path) }
    }
    fn missing(&self, path: &str) -> bool {
        self.inner.read(path).is_none()
    }
    fn write(&mut self, path: &str, text: &str) -> Result<(), String> {
        if self.unlisted {
            return Err("the folder is gone".into());
        }
        self.inner.write(path, text)
    }
    fn remove(&mut self, path: &str) -> Result<(), String> {
        self.inner.remove(path)
    }
}

fn pair() -> (MemoryServer, Engine, Engine) {
    let server = MemoryServer::new();
    let key = VaultKey::generate().unwrap();
    let space = SpaceId::random().unwrap();
    let a = Engine::new(space.clone(), DeviceId::random().unwrap(), "a", key.keys(), SyncState::default());
    let b = Engine::new(space, DeviceId::random().unwrap(), "b", key.keys(), SyncState::default());
    (server, a, b)
}

#[test]
fn a_folder_that_cant_be_listed_stops_the_pass_and_deletes_nothing() {
    let (server, mut a, mut b) = pair();
    let (mut sa, mut sb) = (Flaky::default(), MemoryStore::default());
    for i in 0..3 {
        sa.inner.write(&format!("Note {i}.md"), "text\n").unwrap();
    }
    a.sync(&mut sa, &server, TODAY).unwrap();
    b.sync(&mut sb, &server, TODAY).unwrap();
    sb.write("Note 0.md", "text, edited on b\n").unwrap();
    b.sync(&mut sb, &server, TODAY).unwrap();
    sa.unlisted = true;
    let err = a.sync(&mut sa, &server, TODAY).unwrap_err();
    assert!(matches!(err, quire_sync::SyncError::List(_)), "{err}");
    assert!(err.to_string().contains("sync stopped before sending anything"), "{err}");
    b.sync(&mut sb, &server, TODAY).unwrap();
    assert_eq!(sb.list().unwrap().len(), 3, "nothing deleted on the other device: {sb:?}");
    sa.unlisted = false;
    a.sync(&mut sa, &server, TODAY).unwrap();
    assert_eq!(sa.inner.read("Note 0.md").unwrap(), "text, edited on b\n");
    b.sync(&mut sb, &server, TODAY).unwrap();
    assert_eq!(sa.inner, sb);
}

#[test]
fn a_note_that_is_still_there_is_never_sent_as_deleted() {
    let (server, mut a, mut b) = pair();
    let (mut sa, mut sb) = (Flaky::default(), MemoryStore::default());
    sa.inner.write("Plan.md", "plan\n").unwrap();
    sa.inner.write("Ideas.md", "ideas\n").unwrap();
    a.sync(&mut sa, &server, TODAY).unwrap();
    b.sync(&mut sb, &server, TODAY).unwrap();
    sa.stuck.insert("Plan.md".into());
    let r = a.sync(&mut sa, &server, TODAY).unwrap();
    assert_eq!(r.pushed, 0);
    b.sync(&mut sb, &server, TODAY).unwrap();
    assert_eq!(sb.read("Plan.md").unwrap(), "plan\n");
    sa.stuck.clear();
    sa.inner.remove("Plan.md").unwrap();
    a.sync(&mut sa, &server, TODAY).unwrap();
    b.sync(&mut sb, &server, TODAY).unwrap();
    assert_eq!(sb.list().unwrap(), ["Ideas.md"], "gone for real: the delete goes");
}

#[test]
fn deleting_most_of_a_vault_at_once_waits_for_the_person() {
    let (server, mut a, mut b) = pair();
    let (mut sa, mut sb) = (MemoryStore::default(), MemoryStore::default());
    for i in 0..30 {
        sa.write(&format!("Notes/{i:02}.md"), &format!("note {i}\n")).unwrap();
    }
    a.sync(&mut sa, &server, TODAY).unwrap();
    b.sync(&mut sb, &server, TODAY).unwrap();
    for i in 0..10 {
        sa.remove(&format!("Notes/{i:02}.md")).unwrap();
    }
    a.sync(&mut sa, &server, TODAY).unwrap();
    b.sync(&mut sb, &server, TODAY).unwrap();
    assert_eq!(sb.list().unwrap().len(), 20);
    let before = sa.clone();
    sa.0.clear();
    sa.write("New.md", "typed meanwhile\n").unwrap();
    let err = a.sync(&mut sa, &server, TODAY).unwrap_err();
    assert!(matches!(err, quire_sync::SyncError::ManyDeletes { count: 20, earlier: 10, of: 30, .. }), "{err}");
    assert!(err.to_string().starts_with("20 more of the 30 notes"), "{err}");
    b.sync(&mut sb, &server, TODAY).unwrap();
    assert_eq!(sb.list().unwrap().len(), 20, "nothing deleted on the other device");
    assert_eq!(sa.list().unwrap(), ["New.md"], "nothing written here either");
    let mut back = before;
    back.write("New.md", "typed meanwhile\n").unwrap();
    let mut sa2 = back;
    a.sync(&mut sa2, &server, TODAY).unwrap();
    b.sync(&mut sb, &server, TODAY).unwrap();
    assert_eq!(sb.list().unwrap().len(), 21);
    sa2.0.retain(|p, _| p == "New.md" || p == "Notes/29.md");
    let Err(quire_sync::SyncError::ManyDeletes { notes, .. }) = a.sync(&mut sa2, &server, TODAY) else { panic!("not held back") };
    assert_eq!(notes.len(), 19);
    sa2.0.remove("Notes/29.md");
    a.allowed_deletes = notes.into_iter().map(|(id, _)| id).collect();
    let Err(quire_sync::SyncError::ManyDeletes { notes, .. }) = a.sync(&mut sa2, &server, TODAY) else { panic!("sent more than allowed") };
    assert_eq!(notes.len(), 20);
    a.allowed_deletes = notes.into_iter().map(|(id, _)| id).collect();
    let r = a.sync(&mut sa2, &server, TODAY).unwrap();
    assert_eq!(r.pushed, 20);
    b.sync(&mut sb, &server, TODAY).unwrap();
    assert_eq!(sb.list().unwrap(), ["New.md"]);
}

#[test]
fn an_empty_or_unreachable_server_deletes_nothing_here() {
    let (server, mut a, _) = pair();
    let mut sa = MemoryStore::default();
    sa.write("Plan.md", "plan\n").unwrap();
    a.sync(&mut sa, &server, TODAY).unwrap();
    server.set_offline(true);
    assert!(a.sync(&mut sa, &server, TODAY).is_err());
    assert_eq!(sa.list().unwrap(), ["Plan.md"]);
    let empty = MemoryServer::new();
    let _ = a.sync(&mut sa, &empty, TODAY);
    assert_eq!(sa.read("Plan.md").unwrap(), "plan\n", "a server restored from nothing deletes nothing here");
}

#[derive(Debug, Default)]
struct WindowsLike(MemoryStore);

impl WindowsLike {
    fn key(&self, path: &str) -> Option<String> {
        self.0.0.keys().find(|p| quire_sync::names::same_ignoring_case(p, path)).cloned()
    }
}

impl LocalStore for WindowsLike {
    fn list(&self) -> Result<Vec<String>, String> {
        self.0.list()
    }
    fn read(&self, path: &str) -> Option<String> {
        self.key(path).and_then(|k| self.0.read(&k))
    }
    fn write(&mut self, path: &str, text: &str) -> Result<(), String> {
        if quire_sync::names::windows_problem(path).is_some() {
            return Err("The filename, directory name, or volume label syntax is incorrect. (os error 123)".into());
        }
        let k = self.key(path).unwrap_or_else(|| path.to_string());
        self.0.write(&k, text)
    }
    fn remove(&mut self, path: &str) -> Result<(), String> {
        match self.key(path) {
            Some(k) => self.0.remove(&k),
            None => Ok(()),
        }
    }
    fn unstorable(&self, path: &str, own: Option<&str>) -> Option<String> {
        if let Some(why) = quire_sync::names::windows_problem(path) {
            return Some(why);
        }
        if own.is_some_and(|o| quire_sync::names::same_ignoring_case(o, path)) {
            return None;
        }
        self.key(path).filter(|k| k != path).map(|k| format!("“{k}” is already here"))
    }
}

#[test]
fn a_note_this_computer_cant_store_is_skipped_and_the_rest_syncs() {
    let (server, mut l, mut w) = pair();
    let (mut sl, mut sw) = (MemoryStore::default(), WindowsLike::default());
    sl.write("ok.md", "ok\n").unwrap();
    l.sync(&mut sl, &server, TODAY).unwrap();
    w.sync(&mut sw, &server, TODAY).unwrap();
    sl.write("10:30 meeting.md", "meeting\n").unwrap();
    sl.write("aux.md", "aux\n").unwrap();
    sl.write("Plan.md", "big plan\n").unwrap();
    sl.write("plan.md", "small plan\n").unwrap();
    sl.write("fine.md", "fine\n").unwrap();
    l.sync(&mut sl, &server, TODAY).unwrap();
    sw.0.write("ok.md", "ok, edited on windows\n").unwrap();
    let r = w.sync(&mut sw, &server, TODAY).unwrap();
    let mut skipped: Vec<&str> = r.skipped.iter().map(|(p, _)| p.as_str()).collect();
    skipped.sort_unstable();
    assert_eq!(skipped, ["10:30 meeting.md", "aux.md", "plan.md"], "{r:?}");
    assert!(r.skipped.iter().any(|(_, why)| why.contains("“:”")), "{r:?}");
    assert_eq!(sw.0.list().unwrap(), ["Plan.md", "fine.md", "ok.md"]);
    assert_eq!(r.pushed, 1, "this device's own edit still goes out");
    let r = w.sync(&mut sw, &server, TODAY).unwrap();
    assert!(r.skipped.is_empty() && !r.changed_anything(), "{r:?}");
    l.sync(&mut sl, &server, TODAY).unwrap();
    assert_eq!(sl.list().unwrap(), ["10:30 meeting.md", "Plan.md", "aux.md", "fine.md", "ok.md", "plan.md"]);
    assert_eq!(sl.read("ok.md").unwrap(), "ok, edited on windows\n");
    let t = sl.0.remove("10:30 meeting.md").unwrap();
    sl.write("10.30 meeting.md", &t).unwrap();
    sl.remove("Plan.md").unwrap();
    l.sync(&mut sl, &server, TODAY).unwrap();
    let r = w.sync(&mut sw, &server, TODAY).unwrap();
    assert!(r.skipped.is_empty(), "{r:?}");
    assert_eq!(sw.0.list().unwrap(), ["10.30 meeting.md", "fine.md", "ok.md", "plan.md"]);
    assert_eq!(sw.0.read("plan.md").unwrap(), "small plan\n");
    for _ in 0..3 {
        l.sync(&mut sl, &server, TODAY).unwrap();
        w.sync(&mut sw, &server, TODAY).unwrap();
    }
    assert_eq!(sl.list().unwrap(), ["10.30 meeting.md", "aux.md", "fine.md", "ok.md", "plan.md"]);
    assert_eq!(w.state.skipped.len(), 1, "aux.md stays skipped here, and is remembered");
}

#[test]
fn a_rename_to_a_name_this_computer_cant_store_is_not_undone() {
    let (server, mut l, mut w) = pair();
    let (mut sl, mut sw) = (MemoryStore::default(), WindowsLike::default());
    sl.write("Plan.md", "plan\n").unwrap();
    l.sync(&mut sl, &server, TODAY).unwrap();
    w.sync(&mut sw, &server, TODAY).unwrap();
    let t = sl.0.remove("Plan.md").unwrap();
    sl.write("Plan?.md", &t).unwrap();
    l.sync(&mut sl, &server, TODAY).unwrap();
    let r = w.sync(&mut sw, &server, TODAY).unwrap();
    assert_eq!(r.skipped.len(), 1);
    assert_eq!(sw.0.list().unwrap(), ["Plan.md"], "kept where it was");
    for _ in 0..2 {
        w.sync(&mut sw, &server, TODAY).unwrap();
        l.sync(&mut sl, &server, TODAY).unwrap();
    }
    assert_eq!(sl.list().unwrap(), ["Plan?.md"], "not renamed back, not deleted");
    sl.write("Plan?.md", "plan, more\n").unwrap();
    l.sync(&mut sl, &server, TODAY).unwrap();
    let r = w.sync(&mut sw, &server, TODAY).unwrap();
    assert!(r.skipped.is_empty(), "same name, same reason: told once");
    let t = sl.0.remove("Plan?.md").unwrap();
    sl.write("Plan, maybe.md", &t).unwrap();
    l.sync(&mut sl, &server, TODAY).unwrap();
    w.sync(&mut sw, &server, TODAY).unwrap();
    assert_eq!(sw.0.list().unwrap(), ["Plan, maybe.md"]);
    assert_eq!(sw.0.read("Plan, maybe.md").unwrap(), "plan, more\n");
    assert!(w.state.skipped.is_empty());
}

#[test]
fn conflict_copies_get_names_every_system_can_store() {
    let (server, mut devs) = devices(2);
    devs[0].engine.device_name = "Asha's PC: \"work\"?".into();
    put(&mut devs[0], "Plan.md", "# Plan\nShip it.\n");
    settle(&mut devs, &server);
    put(&mut devs[0], "Plan.md", "# Plan\nShip it on Friday.\n");
    put(&mut devs[1], "Plan.md", "# Plan\nShip it to everyone.\n");
    sync(&mut devs[0], &server);
    let r = sync(&mut devs[1], &server);
    assert_eq!(r.conflict_copies.len(), 1);
    assert_eq!(quire_sync::names::windows_problem(&r.conflict_copies[0]), None, "{:?}", r.conflict_copies);
}

#[test]
fn a_vault_that_disappears_in_halves_still_stops() {
    let (server, mut a, mut b) = pair();
    let (mut sa, mut sb) = (MemoryStore::default(), MemoryStore::default());
    for i in 0..400 {
        sa.write(&format!("{i:03}.md"), &format!("note {i}\n")).unwrap();
    }
    a.sync(&mut sa, &server, TODAY).unwrap();
    b.sync(&mut sb, &server, TODAY).unwrap();
    let mut stopped = false;
    for _ in 0..9 {
        let keep: Vec<String> = sa.0.keys().cloned().collect();
        for p in &keep[..keep.len().div_ceil(2)] {
            sa.0.remove(p);
        }
        if a.sync(&mut sa, &server, TODAY).is_err() {
            stopped = true;
            break;
        }
    }
    assert!(stopped, "never stopped");
    b.sync(&mut sb, &server, TODAY).unwrap();
    assert!(sb.0.len() >= 100, "most notes kept on the other device: {}", sb.0.len());
}

#[test]
fn a_tracked_note_whose_name_cant_be_stored_here_is_not_deleted() {
    let (server, mut l, _) = pair();
    let mut sl = MemoryStore::default();
    sl.write("10:30 meeting.md", "meeting\n").unwrap();
    sl.write("Plan.md", "plan\n").unwrap();
    l.sync(&mut sl, &server, TODAY).unwrap();
    let mut w = Engine::new(l.space.clone(), l.device.clone(), "w", l.keys().clone(), l.state.clone());
    let mut sw = WindowsLike::default();
    sw.0.write("Plan.md", "plan\n").unwrap();
    let _ = w.sync(&mut sw, &server, TODAY);
    l.sync(&mut sl, &server, TODAY).unwrap();
    assert_eq!(sl.read("10:30 meeting.md").as_deref(), Some("meeting\n"), "not deleted on the other device");
}

fn age(e: &mut Engine, minutes: i64) {
    for m in &mut e.state.deletes_sent {
        m.at -= minutes * 60_000;
    }
}

fn vault_of(n: usize) -> (MemoryServer, Engine, Engine, MemoryStore, MemoryStore) {
    let (server, mut a, mut b) = pair();
    let (mut sa, mut sb) = (MemoryStore::default(), MemoryStore::default());
    for i in 0..n {
        sa.write(&format!("{i:03}.md"), &format!("note {i}\n")).unwrap();
    }
    a.sync(&mut sa, &server, TODAY).unwrap();
    b.sync(&mut sb, &server, TODAY).unwrap();
    (server, a, b, sa, sb)
}

fn lose(s: &mut MemoryStore, n: usize) {
    let gone: Vec<String> = s.0.keys().take(n).cloned().collect();
    for p in gone {
        s.0.remove(&p);
    }
}

#[test]
fn the_many_deletes_hour_slides_across_its_end() {
    let (server, mut a, mut b, mut sa, mut sb) = vault_of(400);
    lose(&mut sa, 1);
    a.sync(&mut sa, &server, TODAY).unwrap();
    age(&mut a, 59);
    lose(&mut sa, 199);
    a.sync(&mut sa, &server, TODAY).unwrap();
    age(&mut a, 2);
    lose(&mut sa, 100);
    assert!(a.sync(&mut sa, &server, TODAY).is_err(), "199 + 100 of 400 within the last hour: stopped");
    b.sync(&mut sb, &server, TODAY).unwrap();
    assert_eq!(sb.0.len(), 200);
}

#[test]
fn a_clock_set_back_doesnt_reset_the_many_deletes_hour() {
    let (server, mut a, mut b, mut sa, mut sb) = vault_of(400);
    lose(&mut sa, 200);
    a.sync(&mut sa, &server, TODAY).unwrap();
    age(&mut a, -2);
    lose(&mut sa, 100);
    assert!(a.sync(&mut sa, &server, TODAY).is_err());
    b.sync(&mut sb, &server, TODAY).unwrap();
    assert_eq!(sb.0.len(), 200);
}

#[test]
fn the_many_deletes_record_stays_small() {
    let (server, mut a, _, mut sa, _) = vault_of(400);
    for _ in 0..100 {
        lose(&mut sa, 1);
        a.sync(&mut sa, &server, TODAY).unwrap();
    }
    assert!(a.state.deletes_sent.len() <= quire_sync::MAX_DELETE_MARKS);
    assert_eq!(a.state.deletes_sent.iter().map(|m| m.sent).sum::<usize>(), 100, "folded, never fewer");
    age(&mut a, 61);
    lose(&mut sa, 1);
    a.sync(&mut sa, &server, TODAY).unwrap();
    assert_eq!(a.state.deletes_sent.len(), 1, "an hour later the earlier deletes no longer count");
}
