// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `quire-cli mcp` and `serve` load through the index's startup cache
//! (`docs/design/0.14-index-startup.md` §3.6): a warm start answers every tool
//! exactly as a cold one; a cache left stale by edits made while nothing ran
//! is corrected; and a server starting while the app (the cache's writer)
//! deletes and rewrites the cache still answers as a cold start.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test; it builds fixtures with std directly"
)]

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, SystemTime};

use quire_agent::{DeviceInfo, FixedClock};
use quire_app::index::IndexService;
use quire_app::vault::changes::Manifest;
use quire_mcp::{Server, ServerConfig};
use serde_json::{Value, json};

const NOW_MS: i64 = 1_793_577_600_000;

/// An hour ago: older than the manifest's racy window, so a scan trusts the
/// file's size and time.
fn put(root: &Path, p: &str, text: &str) {
    let f = root.join(p);
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(&f, text).unwrap();
    let past = SystemTime::now() - Duration::from_hours(1);
    std::fs::File::options().write(true).open(&f).and_then(|h| h.set_modified(past)).unwrap();
}

fn note(i: usize, variant: usize) -> String {
    let mut s = String::new();
    if i.is_multiple_of(3) {
        let _ = writeln!(s, "---\naliases: [Alias {i}]\nstatus: draft{}\ntags: [proj/{}]\n---", i % 2, i % 4);
    }
    let _ = writeln!(
        s,
        "# Note {i}\n\nrope tree editor word{variant} undo buffer and [[N{}]] and [[Alias {}]] #topic/{}",
        (i + 1) % 20,
        (i + 3) % 20,
        i % 2
    );
    let _ = writeln!(s, "- [ ] task {i} 📅 2026-12-0{}\n- [x] done {variant}", 1 + i % 9);
    let _ = writeln!(s, "\n## Part\n\nsee [[Missing {}]] and [[N{}#Part]]; ropes share subtrees so undo is cheap.", i % 5, (i + 7) % 20);
    s
}

fn vault(root: &Path, n: usize) {
    for i in 0..n {
        put(root, &format!("F{}/N{i}.md", i % 3), &note(i, 0));
    }
}

fn config(state: &Path, cache: bool) -> ServerConfig {
    ServerConfig {
        device: Some(DeviceInfo { id: "d_cache".into(), name: "t".into() }),
        state_dir: Some(state.to_path_buf()),
        clock: FixedClock::new(NOW_MS),
        index_cache: cache,
        ..ServerConfig::default()
    }
}

fn open(root: &Path, cache: bool) -> Server {
    let srv = Server::open_with(root.to_str().unwrap(), config(&root.parent().unwrap().join("state"), cache)).unwrap();
    // Meaning search too: compared once its model is fitted.
    srv.index().flush_semantic();
    srv
}

fn call(srv: &Server, name: &str, args: &Value) -> Value {
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": {"name": "probe", "version": "1"}});
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args, "_meta": meta}});
    let mut out = Vec::new();
    srv.serve(std::io::Cursor::new(line.to_string()), &mut out).unwrap();
    let mut reply: Value = serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    assert!(reply["result"]["isError"] != json!(true), "{name}: {reply}");
    reply["result"].take()
}

/// Every read tool's answer on this vault, as one text.
fn answers(srv: &Server) -> String {
    let calls = [
        ("search", json!({"query": "rope undo"})),
        ("search", json!({"query": "word3"})),
        ("search", json!({"query": "subtrees cheap", "limit": 50})),
        ("search", json!({"query": "#topic/1"})),
        ("ask", json!({"question": "why is undo cheap with ropes?"})),
        ("list", json!({})),
        ("tags", json!({})),
        ("properties", json!({})),
        ("tasks", json!({})),
        ("links", json!({"path": "F1/N1.md"})),
        ("links", json!({"path": "F0/N3.md"})),
        ("view", json!({"path": "F2/N2.md"})),
        ("vault_info", json!({})),
        ("query_view", json!({"spec": "group: status"})),
    ];
    let mut out = String::new();
    for (name, args) in calls {
        let _ = writeln!(out, "{name} {args}: {}", call(srv, name, &args));
    }
    out
}

/// The answers of a server that reads every note (no cache).
fn cold(root: &Path) -> String {
    answers(&open(root, false))
}

fn index_dir(root: &Path) -> std::path::PathBuf {
    root.join(".quire/cache/index")
}

#[test]
fn a_warm_start_answers_every_tool_as_a_cold_one() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    vault(&root, 30);
    let want = cold(&root);
    assert!(!index_dir(&root).join("records.idx").exists(), "--no-cache writes no cache");
    // The first start through the cache reads every note and writes the cache on exit.
    let first = open(&root, true);
    assert_eq!(first.index().notes_read(), 30);
    assert_eq!(answers(&first), want);
    drop(first);
    assert!(index_dir(&root).join("records.idx").exists(), "the server wrote the cache on exit");
    let warm = open(&root, true);
    assert_eq!(warm.index().notes_read(), 0, "a warm start opens no note");
    assert_eq!(warm.index().load_report().files_opened(), 0);
    assert_eq!(answers(&warm), want);
}

/// Edits made while nothing ran (one kept its size and time, so only the
/// manifest's verify pass could see it; here the next scan sees the others):
/// the server's warm start reads just the changed notes and answers as a cold one.
#[test]
fn a_stale_cache_is_detected_and_corrected() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    vault(&root, 30);
    drop(open(&root, true));
    put(&root, "F1/N4.md", &note(4, 9));
    put(&root, "F2/N5.md", &note(5, 9).replace("rope", "string"));
    put(&root, "F0/N30.md", &note(30, 1));
    std::fs::remove_file(root.join("F0/N6.md")).unwrap();
    let want = cold(&root);
    let srv = open(&root, true);
    assert_eq!(srv.index().notes_read(), 3, "only the changed and new notes are read");
    assert_eq!(answers(&srv), want);
    drop(srv);
    // The server wrote the corrected cache: the next start reads nothing.
    let next = open(&root, true);
    assert_eq!(next.index().notes_read(), 0);
    assert_eq!(answers(&next), want);
}

/// The app holds the writer lock and keeps deleting and rewriting the cache
/// while `mcp` servers start: each answers as a cold start (a segment or index
/// file that is missing or half there only costs parses) and none writes.
#[test]
fn a_server_starting_while_the_app_rewrites_the_cache_answers_as_a_cold_one() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    vault(&root, 30);
    let want = cold(&root);
    let app = IndexService::spawn();
    let v = quire_app::secure_state::open_vault(&root).unwrap();
    app.load_cached(v.clone(), Manifest::open(&v));
    app.flush();
    app.flush_cache();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let churn = {
        let stop = std::sync::Arc::clone(&stop);
        std::thread::spawn(move || {
            let mut rounds = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) || rounds < 3 {
                app.purge_cache();
                app.flush_cache();
                rounds += 1;
            }
            (app, rounds)
        })
    };
    for _ in 0..4 {
        let srv = open(&root, true);
        assert_eq!(answers(&srv), want);
        srv.index().flush_cache();
        assert_eq!(srv.index().cache_writes(), (0, 0), "the app writes; the server only reads");
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let (app, rounds) = churn.join().unwrap();
    assert!(rounds >= 3);
    app.flush_cache();
    drop(app);
    let warm = open(&root, true);
    assert_eq!(warm.index().notes_read(), 0);
    assert_eq!(answers(&warm), want);
}

/// The in-app MCP server shares the workspace's index. When the workspace
/// switches vaults, a session connected for vault A never gets a note of
/// vault B, not while the switch happens nor after it: it gets
/// `vault_switching` until a server bound to B takes over, which answers
/// from B with B's rules.
#[test]
fn a_session_on_a_shared_index_never_sees_another_vaults_notes() {
    let tmp = tempfile::tempdir().unwrap();
    let (a_root, b_root) = (tmp.path().join("a"), tmp.path().join("b"));
    for (root, word) in [(&a_root, "alphazq"), (&b_root, "betazq")] {
        for i in 0..20 {
            put(root, &format!("F{}/N{i}.md", i % 3), &format!("# Note {i}\n\nrope undo {word} budget [[N{}]]\n", (i + 1) % 20));
        }
    }
    let open = |root: &Path| quire_app::secure_state::open_vault(root).unwrap();
    let (a, b) = (open(&a_root), open(&b_root));
    let index = std::sync::Arc::new(IndexService::spawn());
    let state = tmp.path().join("state");
    // Started before the app has opened the vault: "still opening", not "switching".
    let srv = Server::with_shared_index(a.without_keys(), None, config(&state, true), std::sync::Arc::clone(&index));
    let r = call_raw(&srv, "search", &json!({"query": "rope undo"}));
    assert_eq!(r["result"]["structuredContent"]["error"], "vault_opening", "{r}");
    index.load_cached(a.clone(), Manifest::open(&a));
    index.flush();
    let first = call(&srv, "search", &json!({"query": "rope undo"})).to_string();
    assert!(first.contains("alphazq"), "A's session answers from A: {first}");

    let calls = [
        ("search", json!({"query": "rope undo budget"})),
        ("list", json!({})),
        ("view", json!({"path": "F1/N1.md"})),
        ("ask", json!({"question": "what about rope undo?"})),
        ("vault_info", json!({})),
    ];
    // Each call, during the switches: refused, or answered from A; never a B note.
    let session = |round: usize| -> (bool, String) {
        let (name, args) = &calls[round % calls.len()];
        let mut out = Vec::new();
        let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": {"name": "probe", "version": "1"}});
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args, "_meta": meta}});
        srv.serve(std::io::Cursor::new(line.to_string()), &mut out).unwrap();
        let reply = String::from_utf8(out).unwrap();
        assert!(!reply.contains("betazq"), "vault B reached vault A's session through {name}: {reply}");
        // The index held A before: a refusal says "switching", never "still opening".
        assert!(!reply.contains("vault_opening"), "{reply}");
        (reply.contains("vault_switching"), reply)
    };
    // Bound to A, nothing switching: every call is answered.
    for round in 0..calls.len() {
        let (refused, reply) = session(round);
        assert!(!refused, "bound to A, nothing switching: {reply}");
    }

    // Switch back and forth while the A session keeps calling.
    // Four switch rounds (to B and back to A), each step taken only after the
    // session made a call since the last one: calls interleave with every
    // step of every switch, whatever the scheduler does.
    let (called, step) = std::sync::mpsc::channel::<()>();
    let switcher = {
        let index = std::sync::Arc::clone(&index);
        let b = b.clone();
        std::thread::spawn(move || {
            for _ in 0..4 {
                for v in [&b, &a] {
                    step.recv().unwrap();
                    index.detach();
                    step.recv().unwrap();
                    index.load_cached(v.clone(), Manifest::open(v));
                    index.flush();
                }
            }
        })
    };
    let mut round = 0;
    while !switcher.is_finished() {
        session(round);
        round += 1;
        let _ = called.send(());
    }
    switcher.join().unwrap();
    assert!(round >= 16, "a call before every step of the four switches ({round})");
    // The switches ended on A, the server's own vault: it answers again, from A.
    for round in 0..calls.len() {
        let (refused, reply) = session(round);
        assert!(!refused, "bound to A again, A's session answers: {reply}");
    }
    let back = call(&srv, "search", &json!({"query": "rope undo"})).to_string();
    assert!(back.contains("alphazq"), "{back}");

    // The workspace ends on B: A's session is refused, its handshake too.
    index.detach();
    index.load_cached(b.clone(), Manifest::open(&b));
    index.flush();
    let r = call_raw(&srv, "search", &json!({"query": "rope undo"}));
    assert_eq!(r["result"]["structuredContent"]["error"], "vault_switching", "{r}");
    assert!(!r.to_string().contains("betazq"));
    let init = json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "probe", "version": "1"}}});
    let mut out = Vec::new();
    srv.serve(std::io::Cursor::new(init.to_string()), &mut out).unwrap();
    let init = String::from_utf8(out).unwrap();
    assert!(init.contains(quire_mcp::server::VAULT_SWITCHING) && !init.contains("20 notes"), "{init}");
    // The host started again for B answers from B, and nothing of A.
    let rebound = Server::with_shared_index(b.without_keys(), None, config(&state, true), std::sync::Arc::clone(&index));
    let got = call(&rebound, "search", &json!({"query": "rope undo"})).to_string();
    assert!(got.contains("betazq") && !got.contains("alphazq"), "{got}");
}

fn call_raw(srv: &Server, name: &str, args: &Value) -> Value {
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": {"name": "probe", "version": "1"}});
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args, "_meta": meta}});
    let mut out = Vec::new();
    srv.serve(std::io::Cursor::new(line.to_string()), &mut out).unwrap();
    serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap()
}

/// Until the meaning model is built, `search` and `ask` say their results
/// are by keyword only (`meaning: "loading"`); once it is, they don't.
#[test]
fn search_says_when_meaning_is_still_loading() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    vault(&root, 30);
    let srv = Server::open_with(root.to_str().unwrap(), config(&tmp.path().join("state"), true)).unwrap();
    for name in ["search", "ask"] {
        let args = if name == "search" { json!({"query": "rope undo"}) } else { json!({"question": "why is undo cheap?"}) };
        let before = srv.index().meaning_loading();
        let r = call_raw(&srv, name, &args);
        let after = srv.index().meaning_loading();
        let flagged = r["result"]["structuredContent"]["meaning"] == "loading";
        if before && after {
            assert!(flagged, "{name} while loading: {r}");
            assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("still loading"));
        } else if !before && !after {
            assert!(!flagged, "{name}: {r}");
        }
    }
    srv.index().flush_semantic();
    assert!(!srv.index().meaning_loading());
    for name in ["search", "ask"] {
        let args = if name == "search" { json!({"query": "rope undo"}) } else { json!({"question": "why is undo cheap?"}) };
        let r = call_raw(&srv, name, &args);
        assert!(r["result"]["structuredContent"].get("meaning").is_none(), "{name} once meaning is ready: {r}");
    }
}

/// A server on a shared index leaves PDF text to the workspace, which reads
/// it from the vault the index holds: a PDF event from this server's vault
/// never writes the index (after a switch it would land in another vault's).
#[test]
fn a_server_on_a_shared_index_writes_no_pdf_text() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    vault(&root, 3);
    let pdf = concat!(env!("CARGO_MANIFEST_DIR"), "/../quire-pdf/tests/fixtures/cid.pdf");
    std::fs::copy(pdf, root.join("paper.pdf")).unwrap();
    let v = quire_app::secure_state::open_vault(&root).unwrap();
    let index = std::sync::Arc::new(IndexService::spawn());
    index.load_cached(v.clone(), Manifest::open(&v));
    index.flush();
    let srv = Server::with_shared_index(v.without_keys(), None, config(&tmp.path().join("state"), true), std::sync::Arc::clone(&index));
    let p = quire_app::vault::NotePath::new("paper.pdf");
    srv.vault_events(vec![quire_app::vault::VaultEvent::AttachmentChanged(p.clone())]);
    index.flush();
    assert!(index.read().attachment(&p).is_none(), "the shared server wrote PDF text into the index");
    // The same event's work, done by the workspace, does index it (so the PDF has text).
    quire_app::pdf_state::pdf_changed(&v, &index, &p);
    index.flush();
    assert!(index.read().attachment(&p).is_some());
}

/// What failed on macOS: `FSEvents` delivers creation events for files written
/// just before the server started, after the load read them. Such an event
/// for a file that didn't change must not give its note a new time (the
/// cached start gives the file's).
#[test]
fn a_late_watcher_event_for_an_unchanged_note_keeps_its_time() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    vault(&root, 30);
    let want = cold(&root);
    let srv = open(&root, false);
    srv.vault_events(
        ["F0/N27.md", "F1/N28.md", "F2/N29.md"]
            .iter()
            .map(|p| quire_app::vault::VaultEvent::Changed(quire_app::vault::NotePath::new(*p)))
            .collect(),
    );
    srv.index().flush();
    assert_eq!(answers(&srv), want);
}
