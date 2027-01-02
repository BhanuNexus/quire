// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test; it builds fixtures with std directly"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use quire_sync::{
    ActorRef, Content, DeviceId, Engine, HttpTransport, KdfParams, LocalStore, MemoryStore, PROTOCOL, SpaceId, SyncState, Transport,
    TransportError, VaultKey, WrappedKey,
};
use quire_sync_server::{AppState, Store, app};

const TOKEN: &str = "test-token-0123456789abcdef";

fn serve() -> String {
    serve_router(|| app(Arc::new(AppState::new(Store::in_memory().unwrap(), TOKEN))))
}

fn serve_router(router: impl FnOnce() -> axum::Router + Send + 'static) -> String {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            axum::serve(listener, router()).await.unwrap();
        });
    });
    format!("http://{}", rx.recv().unwrap())
}

fn space(base: &str) -> (SpaceId, VaultKey) {
    let space = SpaceId::random().unwrap();
    let key = VaultKey::generate().unwrap();
    HttpTransport::new(base, space.clone(), TOKEN).create_space(&WrappedKey::wrap(&key, "pass phrase", KdfParams::TEST).unwrap()).unwrap();
    (space, key)
}

fn get(base: &str, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
    use std::io::{Read, Write};
    let addr = base.trim_start_matches("http://");
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: {addr}\r\n").unwrap();
    for (name, value) in headers {
        write!(s, "{name}: {value}\r\n").unwrap();
    }
    write!(s, "Connection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let status = out.split_whitespace().nth(1).unwrap().parse().unwrap();
    let body = out.split_once("\r\n\r\n").map_or_default(|(_, b)| b.to_string());
    (status, body)
}

fn device(base: &str, space: &SpaceId, key: &VaultKey, name: &str) -> (Engine, HttpTransport) {
    let id = DeviceId::random().unwrap();
    let token = HttpTransport::enroll(base, space, TOKEN, &id).unwrap();
    (Engine::new(space.clone(), id, name, key.keys(), SyncState::default()), HttpTransport::new(base, space.clone(), &token))
}

#[test]
fn info_needs_no_token_and_names_the_protocol() {
    let base = serve();
    let (status, body) = get(&base, "/sync/v1/info", &[]);
    assert_eq!(status, 200);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v, serde_json::json!({ "protocol": { "min": PROTOCOL, "max": PROTOCOL }, "server": env!("CARGO_PKG_VERSION") }));
    HttpTransport::check_protocol(&base).unwrap();
}

#[test]
fn a_client_speaking_another_protocol_is_told_what_to_update_before_anything_about_its_token() {
    let base = serve();
    let (space, _) = space(&base);
    let newer = (PROTOCOL + 1).to_string();
    let older = (PROTOCOL - 1).to_string();
    for path in ["/sync/v1/spaces".to_string(), format!("/sync/v1/spaces/{space}/changes?after=0")] {
        for (spoken, says) in
            [(None, "needs a newer Quire"), (Some(older.as_str()), "needs a newer Quire"), (Some(newer.as_str()), "update the sync server")]
        {
            let headers: Vec<(&str, &str)> = spoken.map(|v| ("Quire-Sync-Protocol", v)).into_iter().collect();
            let (status, body) = get(&base, &path, &headers);
            assert_eq!(status, 426, "{path} {spoken:?}");
            assert!(body.contains(says), "{spoken:?}: {body}");
        }
    }
}

fn server_speaking(min: u32, max: u32) -> String {
    let protocol = serde_json::json!({ "min": min, "max": max });
    serve_router(move || {
        let info = serde_json::json!({ "protocol": protocol, "server": "0.0.0" });
        let refusal = serde_json::json!({ "error": "no", "protocol": protocol });
        axum::Router::new()
            .route("/sync/v1/info", axum::routing::get(move || async { axum::Json(info) }))
            .fallback(move || async { (axum::http::StatusCode::UPGRADE_REQUIRED, axum::Json(refusal)) })
    })
}

#[test]
fn a_server_speaking_another_protocol_is_refused_with_what_to_update() {
    for (base, says) in [
        (server_speaking(PROTOCOL + 1, PROTOCOL + 1), "update Quire"),
        (server_speaking(0, PROTOCOL - 1), "update the sync server"),
        (serve_router(axum::Router::new), "no Quire Sync server"),
    ] {
        let refused = HttpTransport::check_protocol(&base).unwrap_err().to_string();
        assert!(refused.contains(says), "{refused}");
    }
    for (base, says) in [
        (server_speaking(PROTOCOL + 1, PROTOCOL + 1), "update Quire"),
        (server_speaking(0, PROTOCOL - 1), "update the sync server"),
        (serve_router(axum::Router::new), "no Quire Sync server"),
    ] {
        let refused = HttpTransport::new(&base, SpaceId::random().unwrap(), TOKEN).pull(0).unwrap_err();
        assert!(matches!(&refused, TransportError::Refused(why) if why.contains(says)), "{refused}");
    }
}

#[derive(Default)]
struct StoreThatKnowsWhoWrote {
    files: MemoryStore,
    by: BTreeMap<String, ActorRef>,
    received: Vec<(String, Option<ActorRef>)>,
}

impl LocalStore for StoreThatKnowsWhoWrote {
    fn list(&self) -> Result<Vec<String>, String> {
        self.files.list()
    }
    fn read(&self, path: &str) -> Option<String> {
        self.files.read(path)
    }
    fn write(&mut self, path: &str, text: &str) -> Result<(), String> {
        self.files.write(path, text)
    }
    fn remove(&mut self, path: &str) -> Result<(), String> {
        self.files.remove(path)
    }
    fn actor(&self, path: &str) -> Option<ActorRef> {
        self.by.get(path).cloned()
    }
    fn incoming(&mut self, content: &Content) {
        self.received.push((content.path.clone(), content.actor.clone()));
    }
}

#[test]
fn agent_attribution_converges_across_devices() {
    let base = serve();
    let (space, key) = space(&base);
    let (mut a, http) = device(&base, &space, &key, "laptop");
    let (mut b, http_b) = device(&base, &space, &key, "desktop");
    let mut sa = StoreThatKnowsWhoWrote::default();
    let mut sb = StoreThatKnowsWhoWrote::default();
    let claude = ActorRef { id: "mcp:claude-code".into(), label: "Claude Code".into(), kind: "agent".into(), trust: None };
    sa.files.write("wiki/Ropes.md", "# Ropes\n").unwrap();
    sa.by.insert("wiki/Ropes.md".into(), claude.clone());
    sa.files.write("Mine.md", "# Mine\n").unwrap();
    a.sync(&mut sa, &http, "2026-11-02").unwrap();
    b.sync(&mut sb, &http_b, "2026-11-02").unwrap();
    assert_eq!(sb.read("wiki/Ropes.md").unwrap(), "# Ropes\n");
    let got: BTreeMap<String, Option<ActorRef>> = sb.received.iter().cloned().collect();
    assert_eq!(got["wiki/Ropes.md"], Some(claude));
    assert_eq!(got["Mine.md"], None);
    sa.files.write("wiki/Ropes.md", "# Ropes\nfrom the agent\n").unwrap();
    sb.files.write("wiki/Ropes.md", "# Ropes v2\n").unwrap();
    a.sync(&mut sa, &http, "2026-11-02").unwrap();
    b.sync(&mut sb, &http_b, "2026-11-02").unwrap();
    a.sync(&mut sa, &http, "2026-11-02").unwrap();
    assert_eq!(sa.read("wiki/Ropes.md"), sb.read("wiki/Ropes.md"));
    assert_eq!(sa.read("wiki/Ropes.md").unwrap(), "# Ropes v2\nfrom the agent\n", "edits still merge when they name an actor");
}
