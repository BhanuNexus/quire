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
    DeviceId, Engine, FileId, HttpTransport, KdfParams, LocalStore, MemoryStore, PROTOCOL, RevId, Revision, SpaceId, SyncState, VaultKey,
    WrappedKey,
};
use quire_sync_server::{AppState, MAX_BATCH, Store, app};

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

fn serve() -> (String, Arc<AtomicUsize>, Arc<AppState>) {
    let st = Arc::new(AppState::new(Store::in_memory().unwrap(), TOKEN));
    let pushes = Arc::new(AtomicUsize::new(0));
    (serve_counting_pushes(app(Arc::clone(&st)), Arc::clone(&pushes)), pushes, st)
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
    fn new(base: &str, space: &SpaceId, key: &VaultKey, name: &str) -> Self {
        Self::sending_at_most(quire_sync::engine::CHUNK, base, space, key, name)
    }

    fn sending_at_most(chunk: usize, base: &str, space: &SpaceId, key: &VaultKey, name: &str) -> Self {
        let id = DeviceId::random().unwrap();
        let token = HttpTransport::enroll(base, space, TOKEN, &id).unwrap();
        Self {
            engine: Engine::new(space.clone(), id, name, key.keys(), SyncState::default()).with_chunk(chunk),
            local: MemoryStore::default(),
            t: HttpTransport::new(base, space.clone(), &token),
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
    let (base, pushes, st) = serve();
    let (space, key) = space(&base);
    let mut a = Dev::new(&base, &space, &key, "a");
    notes(&mut a, 2500, 20);
    a.sync_until_all_is_sent();
    let n = pushes.load(Ordering::Relaxed);
    assert!(n <= 2500usize.div_ceil(1000) + 10, "{n} requests");
    assert_eq!(a.engine.state.cursor, st.store().latest(&space).unwrap(), "its own revisions aren't fetched again");
    let mut b = Dev::new(&base, &space, &key, "b");
    b.sync_until_all_is_sent();
    assert_eq!(b.local, a.local);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Proxy {
    Answers413Over(usize),
    Answers413ToBatchesOver(usize),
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
    let too_large = match kind {
        Proxy::Answers413Over(limit) => len > limit,
        Proxy::Answers413ToBatchesOver(limit) => batch && len > limit,
        _ => false,
    };
    let mut body = vec![0u8; len];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    if too_large {
        #[expect(clippy::let_underscore_must_use, reason = "the client may have gone already")]
        let _ = client.write_all(b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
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
    let (base, pushes, _) = serve();
    let front = one_request_proxy(&base, kind);
    let (space, key) = space(&front);
    let mut a = Dev::new(&front, &space, &key, "a");
    notes(&mut a, 300, 5000);
    a.sync_until_all_is_sent();
    let n = pushes.load(Ordering::Relaxed);
    assert!(n < most, "{n} requests: batches, not one a note");
    let mut b = Dev::new(&base, &space, &key, "b");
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
fn a_flaky_cut_on_one_revision_is_an_offline_error_once() {
    let (base, _, _) = serve();
    let front = one_request_proxy(&base, Proxy::CutsTheFirstBatch);
    let (space, key) = space(&base);
    let mut a = Dev::new(&front, &space, &key, "a");
    let alone_in_its_batch = "y".repeat(MIB);
    a.local.write("Attachment.md", &alone_in_its_batch).unwrap();
    assert!(a.engine.sync(&mut a.local, &a.t, TODAY).is_err(), "an ordinary offline error");
    a.sync_until_all_is_sent();
    let mut b = Dev::new(&base, &space, &key, "b");
    b.sync_until_all_is_sent();
    assert_eq!(b.local, a.local);
}

#[test]
fn a_note_too_big_for_the_proxy_fails_and_small_ones_still_go() {
    let (base, _, _) = serve();
    let front = one_request_proxy(&base, Proxy::CutsBodiesOver(MIB));
    let (space, key) = space(&base);
    let mut a = Dev::new(&front, &space, &key, "a");
    a.local.write("Big.md", &"y".repeat(1536 * 1024)).unwrap();
    assert!(a.engine.sync(&mut a.local, &a.t, TODAY).is_err(), "an ordinary offline error");
    assert!(a.engine.sync(&mut a.local, &a.t, TODAY).is_err(), "every pass");
    a.local.0.clear();
    a.local.write("Small.md", "small\n").unwrap();
    a.sync_until_all_is_sent();
    let mut b = Dev::new(&base, &space, &key, "b");
    b.sync_until_all_is_sent();
    assert_eq!(b.local.read("Small.md").as_deref(), Some("small\n"), "small notes still go");
}

#[test]
fn a_batch_whose_reply_was_lost_is_sent_again_without_duplicates() {
    for n in [50, 1] {
        let (base, _, st) = serve();
        let front = one_request_proxy(&base, Proxy::LosesTheReplyToTheFirstBatch);
        let (space, key) = space(&base);
        let mut a = Dev::new(&front, &space, &key, "a");
        notes(&mut a, n, 10);
        let first = a.engine.sync(&mut a.local, &a.t, TODAY);
        assert_eq!(first.is_err(), n == 1, "many are sent again in halves within the pass, one by the next pass: {first:?}");
        assert_eq!(st.store().latest(&space).unwrap(), n as u64, "stored whole");
        let r = a.sync();
        assert!(r.conflict_copies.is_empty(), "{r:?}");
        a.sync_until_all_is_sent();
        assert_eq!(st.store().latest(&space).unwrap(), n as u64, "nothing stored twice");
        let mut b = Dev::new(&base, &space, &key, "b");
        b.sync_until_all_is_sent();
        assert_eq!(b.local, a.local);
        assert_eq!(b.local.0.len(), n, "no note twice");
    }
}

fn sealed_bytes_the_server_never_opens(fill: u8) -> Vec<u8> {
    let (revision_version, epoch) = ([1], 0u32.to_le_bytes());
    [revision_version.as_slice(), &epoch, &[fill; 64]].concat()
}

fn rev(file: &FileId, parents: &[&RevId], device: &DeviceId) -> Revision {
    Revision {
        file: file.clone(),
        rev: RevId::random().unwrap(),
        parents: parents.iter().map(|p| (*p).clone()).collect(),
        seq: 0,
        device: device.clone(),
        sealed: sealed_bytes_the_server_never_opens(0xAB),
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
    forged.sealed = sealed_bytes_the_server_never_opens(0xCD);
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
    send_whole_then_read(base, "POST", &format!("/sync/v1/spaces/{space}/revisions/batch"), &headers, &body)
}

#[test]
fn a_bad_batch_is_refused_whole_and_stores_nothing() {
    let (base, _, st) = serve();
    let (space, _) = space(&base);
    let me = DeviceId::random().unwrap();
    let token = HttpTransport::enroll(&base, &space, TOKEN, &me).unwrap();
    let good = rev(&FileId::random().unwrap(), &[], &me);
    let mut bad = rev(&FileId::random().unwrap(), &[], &me);
    bad.rev = RevId("not/an id".into());
    assert_eq!(post(&base, &space, &token, PROTOCOL, &[good.clone(), bad]).0, 400, "a malformed id");
    for sealed in [Vec::new(), vec![2; 64], vec![1, 0]] {
        let not_sealed_as_a_revision = Revision { sealed, ..rev(&FileId::random().unwrap(), &[], &me) };
        assert_eq!(post(&base, &space, &token, PROTOCOL, &[good.clone(), not_sealed_as_a_revision]).0, 400);
    }
    let many: Vec<Revision> = (0..=MAX_BATCH).map(|_| rev(&FileId::random().unwrap(), &[], &me)).collect();
    assert_eq!(post(&base, &space, &token, PROTOCOL, &many).0, 400, "more than a batch takes");
    assert_eq!(st.store().latest(&space).unwrap(), 0, "nothing stored");
    let other = rev(&FileId::random().unwrap(), &[], &DeviceId::random().unwrap());
    assert_eq!(post(&base, &space, &token, PROTOCOL, &[good.clone(), other]).0, 403, "a device token writing as another device");
    assert_eq!(post(&base, &space, TOKEN, PROTOCOL, std::slice::from_ref(&good)).0, 403, "the server's own token");
    assert_eq!(st.store().latest(&space).unwrap(), 0);
    assert_eq!(post(&base, &space, &token, PROTOCOL - 1, std::slice::from_ref(&good)).0, 426, "another protocol");
    assert_eq!(st.store().latest(&space).unwrap(), 0);
    assert_eq!(post(&base, &space, "not-the-token-at-all-xxxxxxxx", PROTOCOL, std::slice::from_ref(&good)).0, 401);
    let (status, body) = post(&base, &space, &token, PROTOCOL, std::slice::from_ref(&good));
    assert_eq!(status, 200, "{body}");
    let reply: BatchResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(reply.outcomes, [WireOutcome::Accepted { seq: 1 }]);
    assert_eq!(reply.latest, 1);
}

#[test]
fn a_large_body_refused_unread_still_gets_its_answer() {
    let (base, _, st) = serve();
    let (space, _) = space(&base);
    let path = format!("/sync/v1/spaces/{space}/revisions/batch");
    let big = format!("{{\"revisions\":[], \"pad\":\"{}\"}}", "x".repeat(6 * 1024 * 1024));
    let json = ("Content-Type", "application/json");
    let (this_protocol, another) = (PROTOCOL.to_string(), (PROTOCOL - 1).to_string());
    let (this_protocol, another) = (("Quire-Sync-Protocol", this_protocol.as_str()), ("Quire-Sync-Protocol", another.as_str()));
    let (status, body) =
        send_whole_then_read(&base, "POST", &path, &[("Authorization", "Bearer not-the-token-at-all-xxxxxxxx"), this_protocol, json], &big);
    assert_eq!(status, 401, "refused before the body is read: {body}");
    let huge = format!("{{\"revisions\":[], \"pad\":\"{}\"}}", "x".repeat(12 * 1024 * 1024));
    let auth = format!("Bearer {}", HttpTransport::enroll(&base, &space, TOKEN, &DeviceId::random().unwrap()).unwrap());
    let (status, _) = send_whole_then_read(&base, "POST", &path, &[("Authorization", &auth), this_protocol, json], &huge);
    assert_eq!(status, 413, "refused part way through the body");
    let (status, _) = send_whole_then_read(&base, "POST", &path, &[("Authorization", &auth), another, json], &big);
    assert_eq!(status, 426, "another protocol");
    assert_eq!(st.store().latest(&space).unwrap(), 0);
}

#[test]
fn a_revision_too_large_for_a_batch_goes_alone_and_batches_go_on() {
    let (base, pushes, _) = serve();
    let front = one_request_proxy(&base, Proxy::Answers413ToBatchesOver(MIB));
    let (space, key) = space(&base);
    let mut a = Dev::new(&front, &space, &key, "a");
    a.local.write("Big.md", &"y".repeat(3 * MIB / 2)).unwrap();
    a.sync_until_all_is_sent();
    assert_eq!(pushes.load(Ordering::Relaxed), 1, "the large one alone");
    notes(&mut a, 100, 10);
    a.sync_until_all_is_sent();
    assert_eq!(pushes.load(Ordering::Relaxed), 2, "the small ones in one batch");
    let mut b = Dev::new(&base, &space, &key, "b");
    b.sync_until_all_is_sent();
    assert_eq!(b.local, a.local);
}

#[test]
fn two_devices_batching_edits_to_the_same_notes_lose_none() {
    let (base, _, _) = serve();
    let (space, key) = space(&base);
    let mut seed = Dev::new(&base, &space, &key, "seed");
    notes(&mut seed, 50, 5);
    seed.sync_until_all_is_sent();
    #[expect(clippy::needless_collect, reason = "both threads start before either is joined")]
    let handles: Vec<_> = (0..2)
        .map(|i| {
            let (base, space, key) = (base.clone(), space.clone(), key.clone());
            std::thread::spawn(move || {
                let mut d = Dev::new(&base, &space, &key, &format!("d{i}"));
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
fn three_devices_sending_small_chunks_converge() {
    let seeds = std::env::var("SYNC_SEEDS").ok().and_then(|s| s.parse::<u64>().ok()).map_or(25, |n| n.div_ceil(5));
    let (base, _, st) = serve();
    for seed in 1..=seeds {
        let (space, key) = space(&base);
        let mut devs: Vec<Dev> = (0..3).map(|i| Dev::sending_at_most(3, &base, &space, &key, &format!("d{i}"))).collect();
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
