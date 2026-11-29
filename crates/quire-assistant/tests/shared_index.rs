// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! One index per desktop process: the agent panel's tools and the in-app MCP
//! server search the workspace's index instead of indexing the vault again.
//! What an agent sees does not change: the same answers as a server with its
//! own index, through each caller's own view, and nothing from a deny zone,
//! a hidden folder or a folder the client may not see.
//!
//! Its own test binary: it counts the index services this process spawns.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test; it builds fixtures with std directly"
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use quire_agent::{AgentStore, DeviceInfo, FixedClock};
use quire_app::index::IndexService;
use quire_app::{Settings, Workspace};
use quire_assistant::runner::ToolHost;
use quire_mcp::tools::Access;
use quire_mcp::{Server, ServerConfig, ToolRegistry};
use serde_json::{Value, json};

const NOW_MS: i64 = 1_793_577_600_000;
/// A deny zone, and a client that may see only `Notes/`.
const POLICY: &str = "format = 1\ndefault = \"read\"\n[[zone]]\npath = \"Private/\"\nrole = \"private\"\nmode = \"deny\"\n[clients.\"mcp:probe\"]\nallow_folders = [\"Notes/\"]\n";
/// What must never reach the agent.
const HIDDEN: &[&str] = &["privatezq", "hiddenzq", "otherzq"];

fn device() -> DeviceInfo {
    DeviceInfo { id: "d_shared".into(), name: "t".into() }
}

fn marked(marker: &str) -> String {
    format!("---\ntags: [{marker}tag]\n---\n# {marker} title\n\nThe budget words are {marker}body here. rope undo\n\n- [ ] {marker}task\n")
}

fn make_vault(dir: &Path) -> PathBuf {
    let root = dir.canonicalize().unwrap().join("vault");
    let mut files = vec![
        (".quire/shared/agent-policy.toml".to_string(), POLICY.to_string()),
        ("Private/diary.md".to_string(), marked("privatezq")),
        (".hidden/x.md".to_string(), marked("hiddenzq")),
        ("Other/x.md".to_string(), marked("otherzq")),
    ];
    for i in 0..12 {
        let mut s = format!(
            "---\nstatus: s{}\ntags: [t{}]\n---\n# Note {i}\n\nThe budget words, rope undo buffer {i}. [[Note {}]]\n",
            i % 3,
            i % 4,
            (i + 1) % 12
        );
        let _ = writeln!(s, "\n## Part\n\n- [ ] task {i}\nropes share subtrees so undo is cheap.");
        files.push((format!("Notes/Note {i}.md"), s));
    }
    for (path, text) in files {
        std::fs::create_dir_all(root.join(&path).parent().unwrap()).unwrap();
        std::fs::write(root.join(&path), text).unwrap();
    }
    root
}

fn config(state: &Path) -> ServerConfig {
    ServerConfig {
        client_key: Some("probe".into()),
        device: Some(device()),
        state_dir: Some(state.to_path_buf()),
        clock: FixedClock::new(NOW_MS),
        ..ServerConfig::default()
    }
}

fn call(srv: &Server, name: &str, args: &Value) -> Value {
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": {"name": "probe", "version": "1"}});
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args, "_meta": meta}});
    let mut out = Vec::new();
    srv.serve(std::io::Cursor::new(line.to_string()), &mut out).unwrap();
    let mut v: Value = serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    v["result"].take()
}

/// Every read tool of the registry, with arguments that make it work here.
fn answers(srv: &Server) -> String {
    let mut out = String::new();
    for t in ToolRegistry::standard().all() {
        let spec = t.spec();
        if !matches!(spec.access, Access::Read | Access::Ask) {
            continue;
        }
        let mut args = json!({});
        for key in spec.input_schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            args[key] = match key {
                "path" | "note" => json!("Notes/Note 3.md"),
                "query" => json!("rope undo budget"),
                "question" | "name" => json!("Why is undo cheap with ropes?"),
                "spec" => json!("group: status"),
                "since" => json!("36500d"),
                "from" | "from_version" => json!("sha256:00000000000000000000000000000000"),
                "section" => json!("Part"),
                other => panic!("{} needs `{other}`: add a value here", spec.name),
            };
        }
        let _ = writeln!(out, "{} {args}: {}", spec.name, call(srv, spec.name, &args));
    }
    out
}

#[test]
fn the_panel_and_the_mcp_host_share_the_workspace_index_and_answer_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let root = make_vault(dir.path());
    let state = dir.path().join("state");
    let mut ws = Workspace::new(Settings::default());
    ws.open_vault(&root).unwrap();
    ws.index().flush_semantic();
    let vault = ws.vault().cloned().unwrap();
    let store = AgentStore::open(&vault, device(), FixedClock::new(NOW_MS));
    store.set_state_dir(Some(state.clone()));
    store.approve_policy(store.policy_state().file_hash().as_ref()).unwrap();

    // Before: a server with its own index of the vault.
    let own = Server::open_with(root.to_str().unwrap(), config(&state)).unwrap();
    own.index().flush_semantic();
    let want = answers(&own);
    assert!(want.contains("Notes/Note 3.md") && want.contains("by_meaning"), "the tools found notes");
    drop(own);

    let spawned = IndexService::spawned();
    let host = ToolHost::with_index(vault.clone(), Some(&root), store, ws.shared_index());
    let shared = Server::with_shared_index(vault.without_keys(), None, config(&state), ws.shared_index());
    assert_eq!(IndexService::spawned(), spawned, "neither the panel nor the MCP host spawns an index");
    assert!(std::ptr::eq(host.index(), ws.index()) && std::ptr::eq(shared.index(), ws.index()), "one index");

    let got = answers(&shared);
    assert_eq!(got, want, "an agent's answers are the same as with the server's own index");
    let leaked: Vec<&&str> = HIDDEN.iter().filter(|m| got.contains(**m)).collect();
    assert!(leaked.is_empty(), "hidden notes reached the agent: {leaked:?}");
    // The person's own index holds every note; the agent's view does not widen it.
    assert!(ws.index().read().paths().iter().any(|p| p.as_str() == "Other/x.md"));
    drop(shared);
    drop(host);
    // The workspace's index outlives both.
    assert_eq!(Arc::strong_count(&ws.shared_index()), 2);
}

/// Memory of a second index against a shared one, on a vault named by
/// `QUIRE_A1_VAULT` (`quire-cli bench vault`): run by hand with
/// `cargo test -p quire-assistant --test shared_index -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement on a large vault, run by hand"]
fn measure_memory_of_a_shared_index() {
    let Ok(root) = std::env::var("QUIRE_A1_VAULT") else { return };
    let rss = || -> f64 {
        let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        s.lines().find_map(|l| l.strip_prefix("VmRSS:")).and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok()).unwrap_or(0.0)
            / 1000.0
    };
    let mut ws = Workspace::new(Settings::default());
    ws.open_vault(Path::new(&root)).unwrap();
    ws.index().flush_semantic();
    let vault = ws.vault().cloned().unwrap();
    let store = AgentStore::open(&vault, device(), FixedClock::new(NOW_MS));
    let base = rss();
    let shared = ToolHost::with_index(vault.clone(), None, store.clone(), ws.shared_index());
    shared.index().flush_semantic();
    let with_shared = rss();
    let own = ToolHost::open(vault, None, store);
    own.index().flush_semantic();
    let with_own = rss();
    println!(
        "workspace {base:.0} MB; panel on the shared index +{:.0} MB; panel with its own index +{:.0} MB",
        with_shared - base,
        with_own - with_shared
    );
}

/// The agent panel's host on the workspace's index: after a vault switch a
/// conversation started on vault A gets `vault_switching`, never B's notes;
/// a host for B answers from B.
#[test]
fn the_panel_never_answers_from_another_vaults_index() {
    let dir = tempfile::tempdir().unwrap();
    let (a_root, b_root) = (dir.path().join("a"), dir.path().join("b"));
    for (root, word) in [(&a_root, "alphazq"), (&b_root, "betazq")] {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join("N.md"), format!("# N\n\nrope undo {word}\n")).unwrap();
    }
    let mut ws = Workspace::new(Settings::default());
    ws.open_vault(&a_root).unwrap();
    ws.index().flush();
    let a = ws.vault().cloned().unwrap();
    let actor = quire_assistant::runner::panel_actor("test", "Agent panel", None, "d_shared");
    let cancel = quire_app::intel::chat::CancelFlag::new();
    let agent = AgentStore::open(&a, device(), FixedClock::new(NOW_MS));
    quire_assistant::runner::grant(&agent, &actor, quire_assistant::runner::Capability::Full);
    let host = ToolHost::with_index(a, None, agent, ws.shared_index());
    let text = |o: &quire_mcp::tools::ToolOutput| format!("{o:?}");
    let got = text(&host.call(&actor, "search", &json!({"query": "rope undo"}), &cancel));
    assert!(got.contains("alphazq"), "{got}");
    ws.open_vault(&b_root).unwrap();
    ws.index().flush();
    let got = text(&host.call(&actor, "search", &json!({"query": "rope undo"}), &cancel));
    assert!(got.contains("vault_switching") && !got.contains("betazq"), "{got}");
    let b = ws.vault().cloned().unwrap();
    let agent = AgentStore::open(&b, device(), FixedClock::new(NOW_MS));
    quire_assistant::runner::grant(&agent, &actor, quire_assistant::runner::Capability::Full);
    let host = ToolHost::with_index(b, None, agent, ws.shared_index());
    let got = text(&host.call(&actor, "search", &json!({"query": "rope undo"}), &cancel));
    assert!(got.contains("betazq") && !got.contains("alphazq"), "{got}");
}
