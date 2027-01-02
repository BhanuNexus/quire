// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test; it builds a vault with std directly"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use quire_agent::FixedClock;
use quire_app::vault::{LocalFs, NotePath, Storage, Vault};
use quire_mcp::tools::Access;
use quire_mcp::{Server, ServerConfig, ToolRegistry};
use serde_json::{Value, json};

const NOTES: usize = 2_000;
const FOLDERS: usize = 40;
const KEY_FILE_CHECK: usize = 1;
const UNLOCKING_FILE_CHECK: usize = 1;
const SYMLINK_CHECK: usize = 1;
const CHECKS_PER_FOLDER: usize = KEY_FILE_CHECK + UNLOCKING_FILE_CHECK + SYMLINK_CHECK;
const CALLS_BESIDES_NOTES_AND_FOLDERS: usize = 8;

const CALLS_TO_REACH_THE_STEADY_STATE: usize = 2;

const NOTE_ARGUMENT: &str = "Folder 3/Note 3.md";

fn arguments_that_fit_this_vault(tool: &str) -> Option<Value> {
    Some(match tool {
        "search" => json!({"query": "topic 3"}),
        "ask" => json!({"question": "What are the words about topic 3?"}),
        "query_view" => json!({"spec": "group: status"}),
        "recent_activity" => json!({"since": "3650d"}),
        "canvas_read" => json!({"path": "Board.canvas"}),
        _ => return None,
    })
}

fn every_list_tool_then_filters_then_handshakes() -> Vec<(&'static str, Value)> {
    let registry = ToolRegistry::standard();
    let mut out = Vec::new();
    for t in registry.all() {
        let spec = t.spec();
        let lists =
            spec.output_schema.as_ref().and_then(|o| o["properties"].as_object()).is_some_and(|p| p.values().any(|v| v["type"] == "array"));
        if !matches!(spec.access, Access::Read | Access::Ask) || !lists {
            continue;
        }
        let takes_note = spec.input_schema["required"].as_array().is_some_and(|r| r.iter().any(|k| k == "path"));
        let args = arguments_that_fit_this_vault(spec.name)
            .unwrap_or_else(|| if takes_note { json!({ "path": NOTE_ARGUMENT }) } else { json!({}) });
        for key in spec.input_schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            assert!(args.get(key).is_some(), "{} needs `{key}`: add its arguments to arguments_that_fit_this_vault()", spec.name);
        }
        out.push((spec.name, args));
    }
    assert!(out.len() >= 14, "the registry's list tools: {:?}", out.iter().map(|(t, _)| *t).collect::<Vec<_>>());
    out.extend(FILTERS_IN_NEW_AND_OLD_SPELLINGS.iter().map(|(t, a)| (*t, serde_json::from_str(a).unwrap())));
    out.extend(HANDSHAKES.iter().map(|h| (*h, json!({}))));
    out
}

const FILTERS_IN_NEW_AND_OLD_SPELLINGS: &[(&str, &str)] = &[
    ("list", r#"{"since": "3650d", "until": "2099-01-01", "tags": ["t3", "shared"], "folder": "Folder 3", "where": "status = s0"}"#),
    ("list", r#"{"tag": "t3", "limit": 5}"#),
    ("tasks", r#"{"folder": "Folder 3", "tags": ["t3"]}"#),
    (
        "search",
        r#"{"query": "topic 3", "since": "3650d", "until": "2099-01-01", "tags": ["shared"], "folder": "Folder 3", "where": "status = s0"}"#,
    ),
    ("search", r#"{"query": "topic 3", "filters": {"modified_after": "3650d", "tags": ["shared"]}}"#),
    ("ask", r#"{"question": "What are the words about topic 3?", "limit": 3}"#),
    ("query_view", r#"{"spec": "group: status", "limit": 2}"#),
    ("proposals", r#"{"actor": "all"}"#),
    ("recent_activity", r#"{"since": "3650d", "until": "2099-01-01", "actor": "me"}"#),
];

const HANDSHAKES: &[&str] = &["initialize", "server/discover"];

const OVER_BUDGET: &[(&str, &str)] = &[];

type Log = Mutex<Vec<(&'static str, String)>>;

struct RecordsCalls {
    inner: LocalFs,
    log: Log,
}

impl RecordsCalls {
    fn record(&self, what: &'static str, path: &NotePath) {
        self.log.lock().unwrap_or_else(PoisonError::into_inner).push((what, path.as_str().to_string()));
    }

    fn take(&self) -> Vec<(&'static str, String)> {
        std::mem::take(&mut *self.log.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Storage for RecordsCalls {
    fn list(&self) -> quire_app::vault::Result<Vec<NotePath>> {
        self.inner.list()
    }

    fn read_bytes(&self, path: &NotePath) -> quire_app::vault::Result<Vec<u8>> {
        self.record("read", path);
        self.inner.read_bytes(path)
    }

    fn read(&self, path: &NotePath) -> quire_app::vault::Result<String> {
        self.record("read", path);
        self.inner.read(path)
    }

    fn write_bytes_atomic(&self, path: &NotePath, bytes: &[u8]) -> quire_app::vault::Result<()> {
        self.inner.write_bytes_atomic(path, bytes)
    }

    fn rename(&self, from: &NotePath, to: &NotePath) -> quire_app::vault::Result<()> {
        self.inner.rename(from, to)
    }

    fn trash(&self, path: &NotePath) -> quire_app::vault::Result<()> {
        self.inner.trash(path)
    }

    fn exists(&self, path: &NotePath) -> bool {
        self.record("exists", path);
        self.inner.exists(path)
    }

    fn modified(&self, path: &NotePath) -> quire_app::vault::Result<SystemTime> {
        self.record("modified", path);
        self.inner.modified(path)
    }

    fn absolute(&self, path: &NotePath) -> Option<PathBuf> {
        self.record("absolute", path);
        self.inner.absolute(path)
    }

    fn is_symlink(&self, path: &NotePath) -> bool {
        let counted_as_a_folder_check = NotePath::new(format!("{path}/"));
        self.record("symlink", &counted_as_a_folder_check);
        self.inner.is_symlink(path)
    }

    fn list_under(&self, folder: &str) -> quire_app::vault::Result<Vec<NotePath>> {
        self.inner.list_under(folder)
    }

    fn remove(&self, path: &NotePath) -> quire_app::vault::Result<()> {
        self.inner.remove(path)
    }

    fn append_line(&self, path: &NotePath, line: &str) -> quire_app::vault::Result<()> {
        self.inner.append_line(path, line)
    }

    fn write_bytes_if(&self, path: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool, bytes: &[u8]) -> quire_app::vault::Result<bool> {
        self.inner.write_bytes_if(path, still, bytes)
    }

    fn take_listing_notice(&self) -> Option<String> {
        self.inner.take_listing_notice()
    }

    fn set_locked_folders(&self, folders: &[String]) {
        self.inner.set_locked_folders(folders);
    }

    fn trash_if(&self, path: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool) -> quire_app::vault::Result<bool> {
        self.inner.trash_if(path, still)
    }
}

struct Cost {
    per_note: usize,
    per_folder: usize,
    other: usize,
    notes_named_or_returned: usize,
}

const VAULT_ROOT: usize = 1;
const POLICY_FILE: usize = 1;
const GUARD_OF_A_NOTE: usize = VAULT_ROOT + POLICY_FILE + KEY_FILE_CHECK + UNLOCKING_FILE_CHECK;
const TRUST_LABEL_OF_A_NOTE: usize = VAULT_ROOT + POLICY_FILE;
const PER_NOTE_NAMED_OR_RETURNED: usize = GUARD_OF_A_NOTE + TRUST_LABEL_OF_A_NOTE;

fn cost(log: &[(&'static str, String)], own: &BTreeSet<String>) -> Cost {
    let (mut per_note, mut other) = (0, 0);
    let mut folders: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, path) in log {
        let name = path.rsplit('/').next().unwrap_or(path);
        let is_a_folder_check = name.starts_with("quire-lock") || name.is_empty();
        if path.is_empty() || path.starts_with(".quire/") || name == "AGENTS.md" || name == "CLAUDE.md" || own.contains(path) {
            other += 1;
        } else if is_a_folder_check {
            *folders.entry(path.rsplit_once('/').map_or("", |(f, _)| f)).or_default() += 1;
        } else {
            per_note += 1;
        }
    }
    for (folder, n) in &mut folders {
        let own_notes_below =
            own.iter().filter_map(|p| p.rsplit_once('/')).filter(|(f, _)| *f == *folder || f.starts_with(&format!("{folder}/"))).count();
        let guards_of_own_notes = n.saturating_sub(CHECKS_PER_FOLDER).min(CHECKS_PER_FOLDER * own_notes_below);
        *n -= guards_of_own_notes;
        other += guards_of_own_notes;
    }
    Cost { per_note, per_folder: folders.values().copied().max().unwrap_or(0), other, notes_named_or_returned: own.len() }
}

fn collect_strings(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::String(s) => {
            out.insert(s.clone());
        }
        Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        Value::Object(m) => m.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

fn note_text(i: usize) -> String {
    format!(
        "---\ntags: [t{}, shared]\nstatus: s{}\n---\n# Note {i}\n\nwords about topic {} and [[Note {}]].\n\n- [ ] task {i}\n",
        i % 7,
        i % 3,
        i % 11,
        (i + 1) % NOTES
    )
}

fn call_tool_or_handshake(srv: &Server, name: &str, args: &Value) -> Value {
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": {"name": "probe", "version": "1"}});
    let line = match name {
        "initialize" => {
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "probe", "version": "1"}}})
        }
        "server/discover" => json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {}}),
        _ => json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args, "_meta": meta}}),
    };
    let mut out = Vec::new();
    srv.serve(std::io::Cursor::new(line.to_string()), &mut out).unwrap();
    serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap()
}

#[test]
fn listings_make_no_storage_call_per_note_or_are_known_gaps() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vault");
    for i in 0..NOTES {
        let path = root.join(format!("Folder {}/Note {i}.md", i % FOLDERS));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, note_text(i)).unwrap();
    }
    std::fs::write(
        root.join("Board.canvas"),
        r#"{"nodes":[{"id":"a","type":"text","text":"a card","x":0,"y":0,"width":200,"height":80}],"edges":[]}"#,
    )
    .unwrap();
    let storage = Arc::new(RecordsCalls { inner: LocalFs::new(&root).unwrap(), log: Mutex::default() });
    let vault = Vault::new(Arc::<RecordsCalls>::clone(&storage));
    let cfg = ServerConfig { clock: FixedClock::new(1_793_577_600_000), ..ServerConfig::default() };
    let srv = Server::with_config(vault, None, cfg);
    srv.index().flush();
    let mut over = BTreeSet::new();
    for (tool, args) in every_list_tool_then_filters_then_handshakes() {
        let mut worst = Cost { per_note: 0, per_folder: 0, other: 0, notes_named_or_returned: 0 };
        for _ in 0..CALLS_TO_REACH_THE_STEADY_STATE {
            storage.take();
            let reply = call_tool_or_handshake(&srv, tool, &args);
            assert!(reply.get("error").is_none() && reply["result"]["isError"] != true, "{tool} {args}: {reply}");
            let log = storage.take();
            if std::env::var_os("QUIRE_SHOW_GAPS").is_some() {
                let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
                for (what, path) in &log {
                    let shape = path.rsplit('/').next().unwrap_or(path).chars().filter(|c| !c.is_ascii_digit()).collect::<String>();
                    *kinds.entry(format!("{what} {shape}")).or_default() += 1;
                }
                eprintln!("{tool}: {kinds:?}");
            }
            let mut own = BTreeSet::new();
            collect_strings(&reply["result"]["structuredContent"], &mut own);
            own.retain(|s| s.starts_with("Folder ") && std::path::Path::new(s).extension().is_some_and(|e| e.eq_ignore_ascii_case("md")));
            own.extend(args["path"].as_str().map(str::to_string));
            let c = cost(&log, &own);
            worst = Cost {
                per_note: worst.per_note.max(c.per_note),
                per_folder: worst.per_folder.max(c.per_folder),
                other: worst.other.max(c.other),
                notes_named_or_returned: worst.notes_named_or_returned.max(c.notes_named_or_returned),
            };
        }
        eprintln!(
            "{tool}: {} calls on note paths, at most {} on one folder's lock files, {} others ({} notes named or returned)",
            worst.per_note, worst.per_folder, worst.other, worst.notes_named_or_returned
        );
        if worst.per_note > 0
            || worst.per_folder > CHECKS_PER_FOLDER
            || worst.other > CALLS_BESIDES_NOTES_AND_FOLDERS + PER_NOTE_NAMED_OR_RETURNED * worst.notes_named_or_returned
        {
            over.insert(tool.to_string());
        }
    }
    let known: BTreeSet<String> = OVER_BUDGET.iter().map(|(t, _)| (*t).to_string()).collect();
    let fresh: Vec<_> = over.difference(&known).collect();
    let closed: Vec<_> = known.difference(&over).collect();
    assert!(fresh.is_empty(), "these tools read the disk per note and are not known gaps: {fresh:?}");
    assert!(closed.is_empty(), "these tools are within budget now: delete them from OVER_BUDGET: {closed:?}");
}
