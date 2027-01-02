// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test; it builds fixtures with std directly"
)]

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use axum::Router;
use quire_sync::protocol::{BatchRequest, BatchResponse, WireOutcome};
use quire_sync::transport::BATCH_BYTES;
use quire_sync::{
    DeviceId, Engine, FileId, HttpTransport, KdfParams, LocalStore, MemoryStore, RevId, Revision, ServerInfo, SpaceId, SyncState, VaultKey,
    WrappedKey,
};
use quire_sync_server::{AppState, MAX_BATCH, Store, app, app_0_13};

const TOKEN: &str = "test-token-0123456789abcdef";
const TODAY: &str = "2026-11-20";

fn serve_counting_pushes(router: Router, pushes: Arc<AtomicUsize>) -> String {
    let router = router.layer(axum::middleware::from_fn(move |req: axum::extract::Request, next: axum::middleware::Next| {
        if req.method() == axum::http::Method::POST && req.uri().path().contains("/revisions") {
            pushes.fetch_add(1, Ordering::Relaxed);
        }
        next.run(req)
    }));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            axum::serve(listener, router).await.unwrap();
        });
    });
    format!("http://{}", rx.recv().unwrap())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quire {
    V0_13,
    V0_14,
}
use Quire::{V0_13, V0_14};

fn serve(server: Quire) -> (String, Arc<AtomicUsize>, Arc<AppState>) {
    let st = Arc::new(AppState::new(Store::in_memory().unwrap(), TOKEN));
    let pushes = Arc::new(AtomicUsize::new(0));
    let router = match server {
        V0_14 => app(Arc::clone(&st)),
        V0_13 => app_0_13(Arc::clone(&st)),
    };
    (serve_counting_pushes(router, Arc::clone(&pushes)), pushes, st)
}

fn space(base: &str) -> (SpaceId, VaultKey) {
    let space = SpaceId::random().unwrap();
    let key = VaultKey::generate().unwrap();
    HttpTransport::new(base, space.clone(), TOKEN).create_space(&WrappedKey::wrap(&key, "p", KdfParams::TEST).unwrap()).unwrap();
    (space, key)
}

struct Dev {
    engine: Engine,
    local: MemoryStore,
    t: HttpTransport,
}

impl Dev {
    fn new(base: &str, space: &SpaceId, key: &VaultKey, name: &str, version: Quire) -> Self {
        Self::sending_at_most(quire_sync::engine::CHUNK, base, space, key, name, version)
    }

    fn sending_at_most(chunk: usize, base: &str, space: &SpaceId, key: &VaultKey, name: &str, version: Quire) -> Self {
        let t = HttpTransport::new(base, space.clone(), TOKEN);
        Self {
            engine: Engine::new(space.clone(), DeviceId::random().unwrap(), name, key.keys(), SyncState::default()).with_chunk(chunk),
            local: MemoryStore::default(),
            t: if version == V0_13 { t.without_batches() } else { t },
        }
    }

    fn sync(&mut self) -> quire_sync::Report {
        self.engine.sync(&mut self.local, &self.t, TODAY).unwrap()
    }

    fn sync_until_all_is_sent(&mut self) {
        while self.sync().more_to_send() {}
    }
}

fn notes(d: &mut Dev, n: usize, size: usize) {
    for i in 0..n {
        d.local.write(&format!("Note {i:04}.md"), &format!("{i}\n{}\n", "x".repeat(size))).unwrap();
    }
}

#[test]
fn a_first_sync_takes_a_request_per_thousand_notes() {
    let (base, pushes, st) = serve(V0_14);
    let (space, key) = space(&base);
    let mut a = Dev::new(&base, &space, &key, "a", V0_14);
    notes(&mut a, 2500, 20);
    a.sync_until_all_is_sent();
    assert!(a.t.sends_batches());
    let n = pushes.load(Ordering::Relaxed);
    assert!(n <= 2500usize.div_ceil(1000) + 10, "{n} requests");
    assert_eq!(a.engine.state.cursor, st.store().latest(&space).unwrap(), "its own revisions aren't fetched again");
    let mut b = Dev::new(&base, &space, &key, "b", V0_14);
    b.sync_until_all_is_sent();
    assert_eq!(b.local, a.local);
}

#[test]
fn a_0_14_device_on_a_0_13_server_pushes_one_at_a_time() {
    let (base, pushes, _) = serve(V0_13);
    let (space, key) = space(&base);
    let mut a = Dev::new(&base, &space, &key, "a", V0_14);
    notes(&mut a, 30, 10);
    a.sync_until_all_is_sent();
    assert!(!a.t.sends_batches());
    assert_eq!(pushes.load(Ordering::Relaxed), 30);
    let mut b = Dev::new(&base, &space, &key, "b", V0_13);
    b.sync_until_all_is_sent();
    assert_eq!(b.local, a.local);
    b.local.write("Note 0003.md", "3\nedited on 0.13\n").unwrap();
    a.local.write("Note 0004.md", "4\nedited on 0.14\n").unwrap();
    b.sync_until_all_is_sent();
    a.sync_until_all_is_sent();
    b.sync_until_all_is_sent();
    assert_eq!(b.local, a.local);
}

#[test]
fn devices_of_0_13_and_0_14_share_a_0_14_server() {
    let (base, _, _) = serve(V0_14);
    let (space, key) = space(&base);
    let mut new = Dev::new(&base, &space, &key, "new", V0_14);
    let mut old = Dev::new(&base, &space, &key, "old", V0_13);
    notes(&mut new, 40, 10);
    new.sync_until_all_is_sent();
    old.sync_until_all_is_sent();
    assert_eq!(old.local, new.local);
    old.local.write("From 0.13.md", "old\n").unwrap();
    old.local.write("Note 0001.md", "1\nedited on 0.13\n").unwrap();
    new.local.write("Note 0002.md", "2\nedited on 0.14\n").unwrap();
    new.local.write("Note 0001.md", "1\nxxxxxxxxxx\nand on 0.14\n").unwrap();
    old.sync_until_all_is_sent();
    new.sync_until_all_is_sent();
    old.sync_until_all_is_sent();
    assert_eq!(old.local, new.local);
    assert_eq!(new.local.read("From 0.13.md").as_deref(), Some("old\n"));
    assert!(!old.t.sends_batches() && new.t.sends_batches());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Proxy {
    Answers413Over(usize),
    CutsBodiesOver(usize),
    CutsTheFirstBatch,
    LosesTheReplyToTheFirstBatch,
}

const MIB: usize = 1024 * 1024;

fn one_request_proxy(base: &str, kind: Proxy) -> String {
    let upstream = base.trim_start_matches("http://").to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let lost = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let (upstream, lost) = (upstream.clone(), Arc::clone(&lost));
            std::thread::spawn(move || relay(client, &upstream, kind, &lost));
        }
    });
    format!("http://{addr}")
}

fn relay(client: TcpStream, upstream: &str, kind: Proxy, lost: &AtomicBool) {
    let mut reader = BufReader::new(client.try_clone().unwrap());
    let mut head = Vec::new();
    let mut first = String::new();
    let mut len = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let lower = line.to_ascii_lowercase();
        if first.is_empty() {
            first.clone_from(&line);
        }
        if let Some(v) = lower.strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
        if lower.starts_with("connection:") {
            continue;
        }
        if line == "\r\n" {
            head.extend_from_slice(b"Connection: close\r\n\r\n");
            break;
        }
        head.extend_from_slice(line.as_bytes());
    }
    let mut client = client;
    let batch = first.contains("/revisions/batch");
    let cut_with_the_body_unread = match kind {
        Proxy::CutsBodiesOver(limit) => len > limit,
        Proxy::CutsTheFirstBatch => batch && !lost.swap(true, Ordering::Relaxed),
        _ => false,
    };
    if cut_with_the_body_unread {
        drop(reader);
        #[expect(clippy::let_underscore_must_use, reason = "the client sees a reset, or has gone already")]
        let _ = client.shutdown(Shutdown::Both);
        return;
    }
    if let Proxy::Answers413Over(limit) = kind
        && len > limit
    {
        #[expect(clippy::let_underscore_must_use, reason = "the client may have gone already")]
        let _ = client.write_all(b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let mut body = vec![0u8; len];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let mut up = TcpStream::connect(upstream).unwrap();
    up.write_all(&head).unwrap();
    up.write_all(&body).unwrap();
    let mut answer = Vec::new();
    #[expect(clippy::let_underscore_must_use, reason = "the answer read so far is passed on")]
    let _ = up.read_to_end(&mut answer);
    if kind == Proxy::LosesTheReplyToTheFirstBatch && batch && !lost.swap(true, Ordering::Relaxed) {
        #[expect(clippy::let_underscore_must_use, reason = "the client may have gone already")]
        let _ = client.shutdown(Shutdown::Both);
        return;
    }
    #[expect(clippy::let_underscore_must_use, reason = "the client may have gone already")]
    let _ = client.write_all(&answer);
}

fn sync_5_mb_behind_a_proxy(kind: Proxy, most: usize) -> Dev {
    let (base, pushes, _) = serve(V0_14);
    let front = one_request_proxy(&base, kind);
    let (space, key) = space(&front);
    let mut a = Dev::new(&front, &space, &key, "a", V0_14);
    notes(&mut a, 300, 5000);
    a.sync_until_all_is_sent();
    assert!(a.t.sends_batches(), "batches go on, smaller");
    let n = pushes.load(Ordering::Relaxed);
    assert!(n < most, "{n} requests: batches, not one a note");
    let mut b = Dev::new(&base, &space, &key, "b", V0_14);
    b.sync_until_all_is_sent();
    assert_eq!(b.local, a.local);
    a
}

#[test]
fn a_proxy_refusing_large_bodies_halves_the_batches_for_the_session() {
    let mut a = sync_5_mb_behind_a_proxy(Proxy::Answers413Over(MIB), 30);
    assert!(a.t.batch_cap() <= MIB, "{}", a.t.batch_cap());
    a.sync();
    assert!(a.t.batch_cap() <= MIB, "a 413 holds for the session");
}

#[test]
fn a_proxy_cutting_large_bodies_halves_the_batches_for_the_pass() {
    let mut a = sync_5_mb_behind_a_proxy(Proxy::CutsBodiesOver(MIB), 30);
    a.sync();
    a.sync();
    assert_eq!(a.t.batch_cap(), BATCH_BYTES, "a pass without a cut brings the full size back");
}

#[test]
fn a_proxy_cutting_bodies_of_a_few_notes_still_syncs() {
    sync_5_mb_behind_a_proxy(Proxy::CutsBodiesOver(64 * 1024), 400);
}

#[test]
fn a_flaky_cut_on_one_revision_leaves_batches_on() {
    let (base, _, _) = serve(V0_14);
    let front = one_request_proxy(&base, Proxy::CutsTheFirstBatch);
    let (space, key) = space(&base);
    let mut a = Dev::new(&front, &space, &key, "a", V0_14);
    let alone_in_its_batch = "y".repeat(MIB);
    a.local.write("Attachment.md", &alone_in_its_batch).unwrap();
    assert!(a.engine.sync(&mut a.local, &a.t, TODAY).is_err(), "an ordinary offline error");
    assert!(a.t.sends_batches(), "batches stay on");
    a.sync_until_all_is_sent();
    assert!(a.t.sends_batches());
    let mut b = Dev::new(&base, &space, &key, "b", V0_14);
    b.sync_until_all_is_sent();
    assert_eq!(b.local, a.local);
}

#[test]
fn a_note_too_big_for_the_proxy_fails_as_it_did_in_0_13() {
    let (base, _, _) = serve(V0_14);
    let front = one_request_proxy(&base, Proxy::CutsBodiesOver(MIB));
    let (space, key) = space(&base);
    let mut a = Dev::new(&front, &space, &key, "a", V0_14);
    a.local.write("Big.md", &"y".repeat(1536 * 1024)).unwrap();
    assert!(a.engine.sync(&mut a.local, &a.t, TODAY).is_err(), "an ordinary offline error");
    assert!(a.engine.sync(&mut a.local, &a.t, TODAY).is_err(), "every pass");
    assert!(a.t.sends_batches());
    a.local.0.clear();
    a.local.write("Small.md", "small\n").unwrap();
    a.sync_until_all_is_sent();
    let mut b = Dev::new(&base, &space, &key, "b", V0_14);
    b.sync_until_all_is_sent();
    assert_eq!(b.local.read("Small.md").as_deref(), Some("small\n"), "small notes still go");
}

#[test]
fn a_batch_whose_reply_was_lost_is_sent_again_without_duplicates() {
    for n in [50, 1] {
        let (base, _, st) = serve(V0_14);
        let front = one_request_proxy(&base, Proxy::LosesTheReplyToTheFirstBatch);
        let (space, key) = space(&base);
        let mut a = Dev::new(&front, &space, &key, "a", V0_14);
        notes(&mut a, n, 10);
        let first = a.engine.sync(&mut a.local, &a.t, TODAY);
        assert_eq!(first.is_err(), n == 1, "many are sent again in halves within the pass, one by the next pass: {first:?}");
        assert_eq!(st.store().latest(&space).unwrap(), n as u64, "stored whole");
        let r = a.sync();
        assert!(r.conflict_copies.is_empty(), "{r:?}");
        a.sync_until_all_is_sent();
        assert_eq!(st.store().latest(&space).unwrap(), n as u64, "nothing stored twice");
        let mut b = Dev::new(&base, &space, &key, "b", V0_14);
        b.sync_until_all_is_sent();
        assert_eq!(b.local, a.local);
        assert_eq!(b.local.0.len(), n, "no note twice");
    }
}

const SEALED_BYTES_THE_SERVER_NEVER_OPENS: [u8; 64] = [0xAB; 64];

fn rev(file: &FileId, parents: &[&RevId], device: &DeviceId) -> Revision {
    Revision {
        file: file.clone(),
        rev: RevId::random().unwrap(),
        parents: parents.iter().map(|p| (*p).clone()).collect(),
        seq: 0,
        device: device.clone(),
        sealed: SEALED_BYTES_THE_SERVER_NEVER_OPENS.to_vec(),
        chain: Vec::new(),
    }
}

#[test]
fn a_batch_is_one_transaction_with_an_outcome_per_revision() {
    let store = Store::in_memory().unwrap();
    let space = SpaceId::random().unwrap();
    store.create_space(&space, &WrappedKey::wrap(&VaultKey::generate().unwrap(), "p", KdfParams::TEST).unwrap()).unwrap();
    let d = DeviceId::random().unwrap();
    let (f, g) = (FileId::random().unwrap(), FileId::random().unwrap());
    let a = rev(&f, &[], &d);
    store.push(&space, &a).unwrap();
    let b = rev(&g, &[], &d);
    let b2 = rev(&g, &[&b.rev], &d);
    let stale = rev(&f, &[&RevId::random().unwrap()], &d);
    let lost = rev(&FileId::random().unwrap(), &[&RevId::random().unwrap()], &d);
    let batch = [b, stale, lost, b2];
    let (out, latest) = store.push_many(&space, &batch).unwrap();
    assert_eq!(
        out,
        [WireOutcome::Accepted { seq: 2 }, WireOutcome::Conflict {}, WireOutcome::LostParent {}, WireOutcome::Accepted { seq: 3 }]
    );
    assert_eq!(latest, 3);
    let (again, latest) = store.push_many(&space, &batch).unwrap();
    assert_eq!(again, out, "sent again, each revision keeps its position");
    assert_eq!(latest, 3);
    assert_eq!(store.changes(&space, 0, 100).unwrap().len(), 3, "nothing stored twice");
    let mut forged = batch[0].clone();
    forged.sealed = vec![0xCD; 64];
    let mut from_another_device = batch[3].clone();
    from_another_device.device = DeviceId::random().unwrap();
    let (out, _) = store.push_many(&space, &[forged, from_another_device]).unwrap();
    assert_eq!(out, [WireOutcome::Conflict {}, WireOutcome::Conflict {}], "the same ids with anything else are not a resend");
    assert_eq!(store.changes(&space, 0, 100).unwrap().len(), 3);
    assert_eq!(store.push_many(&space, &[]).unwrap(), (Vec::new(), 3), "an empty batch says where the log is");
}

fn send_whole_then_read(base: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(base.trim_start_matches("http://")).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        write!(req, "{k}: {v}\r\n").unwrap();
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    s.write_all(body.as_bytes()).unwrap();
    let mut answer = String::new();
    s.read_to_string(&mut answer).unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    let body = answer.split_once("\r\n\r\n").map_or_default(|(_, b)| b.to_string());
    (status, body)
}

fn post(base: &str, space: &SpaceId, token: &str, protocol: u32, revs: &[Revision]) -> (u16, String) {
    let body = serde_json::to_string(&BatchRequest { revisions: revs.to_vec() }).unwrap();
    let auth = format!("Bearer {token}");
    let proto = protocol.to_string();
    let headers = [("Authorization", auth.as_str()), ("Quire-Sync-Protocol", proto.as_str()), ("Content-Type", "application/json")];
    send_whole_then_read(base, "POST", &format!("/v1/spaces/{space}/revisions/batch"), &headers, &body)
}

#[test]
fn a_bad_batch_is_refused_whole_and_stores_nothing() {
    let (base, _, st) = serve(V0_14);
    let (space, _) = space(&base);
    let me = DeviceId::random().unwrap();
    let good = rev(&FileId::random().unwrap(), &[], &me);
    let mut bad = rev(&FileId::random().unwrap(), &[], &me);
    bad.rev = RevId("not/an id".into());
    assert_eq!(post(&base, &space, TOKEN, 3, &[good.clone(), bad]).0, 400, "a malformed id");
    let many: Vec<Revision> = (0..=MAX_BATCH).map(|_| rev(&FileId::random().unwrap(), &[], &me)).collect();
    assert_eq!(post(&base, &space, TOKEN, 3, &many).0, 400, "more than a batch takes");
    assert_eq!(st.store().latest(&space).unwrap(), 0, "nothing stored");
    let token = HttpTransport::enroll(&base, &space, TOKEN, &me).unwrap();
    let other = rev(&FileId::random().unwrap(), &[], &DeviceId::random().unwrap());
    assert_eq!(post(&base, &space, &token, 3, &[good.clone(), other]).0, 403, "a device token writing as another device");
    assert_eq!(st.store().latest(&space).unwrap(), 0);
    st.store().raise_min_protocol(&space, 3).unwrap();
    assert_eq!(post(&base, &space, &token, 2, std::slice::from_ref(&good)).0, 426, "a client below the space's minimum");
    assert_eq!(st.store().latest(&space).unwrap(), 0);
    assert_eq!(post(&base, &space, "not-the-token-at-all-xxxxxxxx", 3, std::slice::from_ref(&good)).0, 401);
    let (status, body) = post(&base, &space, &token, 3, std::slice::from_ref(&good));
    assert_eq!(status, 200, "{body}");
    let reply: BatchResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(reply.outcomes, [WireOutcome::Accepted { seq: 1 }]);
    assert_eq!(reply.latest, 1);
}

#[test]
fn a_large_body_refused_unread_still_gets_its_answer() {
    let (base, _, st) = serve(V0_14);
    let (space, _) = space(&base);
    let path = format!("/v1/spaces/{space}/revisions/batch");
    let big = format!("{{\"revisions\":[], \"pad\":\"{}\"}}", "x".repeat(6 * 1024 * 1024));
    let json = ("Content-Type", "application/json");
    let (status, body) =
        send_whole_then_read(&base, "POST", &path, &[("Authorization", "Bearer not-the-token-at-all-xxxxxxxx"), json], &big);
    assert_eq!(status, 401, "refused before the body is read: {body}");
    let huge = format!("{{\"revisions\":[], \"pad\":\"{}\"}}", "x".repeat(12 * 1024 * 1024));
    let auth = format!("Bearer {TOKEN}");
    let (status, _) = send_whole_then_read(&base, "POST", &path, &[("Authorization", &auth), ("Quire-Sync-Protocol", "3"), json], &huge);
    assert_eq!(status, 413, "refused part way through the body");
    st.store().raise_min_protocol(&space, 3).unwrap();
    let (status, _) = send_whole_then_read(&base, "POST", &path, &[("Authorization", &auth), ("Quire-Sync-Protocol", "2"), json], &big);
    assert_eq!(status, 426, "a client below the space's minimum");
    assert_eq!(st.store().latest(&space).unwrap(), 0);
}

#[test]
fn info_names_the_batch_feature_and_keeps_the_protocol() {
    let (base, _, _) = serve(V0_14);
    let (status, body) = send_whole_then_read(&base, "GET", "/v1/info", &[], "");
    assert_eq!(status, 200);
    let info: ServerInfo = serde_json::from_str(&body).unwrap();
    assert_eq!(info.features, ["batch-push"]);
    assert_eq!(info.protocol.max, quire_sync::PROTOCOL);
    let (old, _, _) = serve(V0_13);
    let info: ServerInfo = serde_json::from_str(&send_whole_then_read(&old, "GET", "/v1/info", &[], "").1).unwrap();
    assert!(info.features.is_empty(), "{:?}", info.features);
    assert!(!body.is_empty() && !send_whole_then_read(&old, "GET", "/v1/info", &[], "").1.contains("features"));
    let (space, _) = space(&old);
    assert_eq!(post(&old, &space, TOKEN, 3, &[]).0, 404, "a 0.13 server has no such route");
}

#[test]
fn two_devices_batching_edits_to_the_same_notes_lose_none() {
    let (base, _, _) = serve(V0_14);
    let (space, key) = space(&base);
    let mut seed = Dev::new(&base, &space, &key, "seed", V0_14);
    notes(&mut seed, 50, 5);
    seed.sync_until_all_is_sent();
    #[expect(clippy::needless_collect, reason = "both threads start before either is joined")]
    let handles: Vec<_> = (0..2)
        .map(|i| {
            let (base, space, key) = (base.clone(), space.clone(), key.clone());
            std::thread::spawn(move || {
                let mut d = Dev::new(&base, &space, &key, &format!("d{i}"), V0_14);
                d.sync_until_all_is_sent();
                for round in 0..3 {
                    for n in 0..50 {
                        let p = format!("Note {n:04}.md");
                        let t = d.local.read(&p).unwrap();
                        d.local.write(&p, &format!("{t}d{i} r{round} n{n}\n")).unwrap();
                    }
                    d.sync_until_all_is_sent();
                }
                d
            })
        })
        .collect();
    let mut devs: Vec<Dev> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    for _ in 0..3 {
        for d in &mut devs {
            d.sync_until_all_is_sent();
        }
        seed.sync_until_all_is_sent();
    }
    let all: String = seed.local.0.values().cloned().collect();
    for i in 0..2 {
        for round in 0..3 {
            for n in 0..50 {
                assert!(all.contains(&format!("d{i} r{round} n{n}\n")), "lost d{i} r{round} n{n}");
            }
        }
    }
    assert_eq!(devs[0].local, seed.local);
    assert_eq!(devs[1].local, seed.local);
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
        usize::try_from(self.next() % n as u64).unwrap()
    }
}

#[test]
fn two_0_14_devices_and_a_0_13_one_sending_small_chunks_converge() {
    let seeds = std::env::var("SYNC_SEEDS").ok().and_then(|s| s.parse::<u64>().ok()).map_or(25, |n| n.div_ceil(5));
    let (base, _, st) = serve(V0_14);
    for seed in 1..=seeds {
        let (space, key) = space(&base);
        let mut devs: Vec<Dev> =
            (0..3).map(|i| Dev::sending_at_most(3, &base, &space, &key, &format!("d{i}"), if i == 2 { V0_13 } else { V0_14 })).collect();
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for step in 0..60 {
            let i = rng.below(devs.len());
            match rng.below(4) {
                0 => {
                    let d = &mut devs[i];
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "what a pass sent before it stopped stands; the next one sends the rest"
                    )]
                    let _ = d.engine.sync(&mut d.local, &d.t, TODAY);
                }
                1 if !devs[i].local.0.is_empty() && rng.below(4) == 0 => {
                    let names: Vec<String> = devs[i].local.0.keys().cloned().collect();
                    let p = &names[rng.below(names.len())];
                    devs[i].local.0.remove(p);
                }
                _ => {
                    let p = format!("N{}.md", rng.below(12));
                    let mut lines: Vec<String> = devs[i].local.read(&p).map_or_default(|t| t.lines().map(str::to_string).collect());
                    let at = rng.below(lines.len() + 1);
                    lines.insert(at, format!("w{step}"));
                    devs[i].local.write(&p, &(lines.join("\n") + "\n")).unwrap();
                }
            }
        }
        for _ in 0..10 {
            let mut changed = false;
            for d in &mut devs {
                let r = d.sync();
                changed |= r.changed_anything() || r.more_to_send();
            }
            if !changed {
                break;
            }
        }
        let latest = st.store().latest(&space).unwrap();
        for d in &devs {
            assert_eq!(d.local, devs[0].local, "seed {seed}: devices disagree");
            assert_eq!(d.engine.state.cursor, latest, "seed {seed}: every revision applied");
        }
    }
}
