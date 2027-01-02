// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test"
)]

use quire_app::vault::Vault;
use quire_mcp::Server;
use serde_json::{Value, json};

const NOTES: &[(&str, &str)] = &[
    ("Ideas.md", "---\ntags: [shared]\nstatus: open\n---\n# Ideas\n\nshared words, see [[Plan]].\n\n- [ ] an idea task #shared\n"),
    ("Plan.md", "---\ntags: [shared, plan]\nstatus: draft\n---\n# Plan\n\nshared plan for [[Ideas]].\n\n- [ ] plan the work #plan\n"),
    ("wiki/Page.md", "---\ntags: [wiki]\nstatus: draft\n---\n# Page\n\nshared words in the wiki.\n\n- [ ] page task #wiki\n"),
    ("Archive/Old.md", "---\ntags: [old]\nstatus: done\n---\n# Old\n\nshared words, long ago.\n"),
];

const SEARCH: &str = r#"{"query": "shared"}"#;

const TWO_VALUES_OF_EACH_ARGUMENT: &[(&str, &str, &str, [&str; 2])] = &[
    ("search", SEARCH, "folder", [r#""wiki/""#, r#""Archive/""#]),
    ("search", SEARCH, "tags", [r#"["plan"]"#, r#"["wiki"]"#]),
    ("search", SEARCH, "where", [r#""status = draft""#, r#""status = done""#]),
    ("search", SEARCH, "since", [r#""2999-01-01""#, r#""2000-01-01""#]),
    ("search", SEARCH, "until", [r#""2000-01-01""#, r#""2999-01-01""#]),
    ("list", "{}", "tags", [r#"["plan"]"#, r#"["wiki"]"#]),
    ("tasks", "{}", "tags", [r#"["plan"]"#, r#"["wiki"]"#]),
    ("ask", r#"{"question": "shared words", "mode": "extractive"}"#, "limit", ["1", "4"]),
    ("query_view", r#"{"spec": "sort: status"}"#, "limit", ["1", "3"]),
];

fn with(base: &Value, name: &str, value: &Value) -> Value {
    let mut args = base.clone();
    args[name] = value.clone();
    args
}

fn call(srv: &Server, name: &str, args: &Value) -> Value {
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": {"name": "probe", "version": "1"}});
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args, "_meta": meta}});
    let mut out = Vec::new();
    srv.serve(std::io::Cursor::new(line.to_string()), &mut out).unwrap();
    let reply: Value = serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    assert!(reply.get("error").is_none() && reply["result"]["isError"] != true, "{name} {args}: {reply}");
    reply["result"].clone()
}

#[test]
fn every_filter_and_limit_changes_the_answer() {
    let srv = Server::with_vault(Vault::in_memory(NOTES), None, false);
    srv.index().flush();
    for (tool, others, name, values) in TWO_VALUES_OF_EACH_ARGUMENT {
        let others: Value = serde_json::from_str(others).unwrap();
        let [a, b] = values.map(|v| call(&srv, tool, &with(&others, name, &serde_json::from_str(v).unwrap())));
        assert_ne!(a, b, "{tool}: `{name}` tells {values:?} apart");
    }
}

#[test]
fn a_tag_may_be_one_text_and_may_start_with_a_hash() {
    let srv = Server::with_vault(Vault::in_memory(NOTES), None, false);
    srv.index().flush();
    for tool in ["list", "tasks"] {
        let listed = call(&srv, tool, &json!({"tags": ["plan"]}));
        assert_eq!(listed["structuredContent"]["total"], 1, "{tool}: {listed}");
        assert_eq!(call(&srv, tool, &json!({"tags": "#plan"})), listed, "{tool}");
    }
}

fn server_that_may_write() -> Server {
    let mut notes: Vec<(&str, &str)> = NOTES.to_vec();
    notes.push(("wiki/Log.md", "# Log\n\n## Done\n\n- one\n\n## Next\n\n- two\n"));
    let srv = Server::with_vault(Vault::in_memory(&notes), None, true);
    srv.index().flush();
    srv
}

fn text_of(srv: &Server, path: &str) -> String {
    call(srv, "view", &json!({"path": path}))["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

#[test]
fn a_section_says_where_the_text_goes() {
    for (tool, base) in [
        ("edit_section", json!({"path": "wiki/Log.md", "content": "- new", "mode": "append"})),
        ("append", json!({"path": "wiki/Log.md", "text": "- new"})),
    ] {
        let run = |section: &str| {
            let srv = server_that_may_write();
            let _ = call(&srv, tool, &with(&base, "section", &json!(section)));
            text_of(&srv, "wiki/Log.md")
        };
        let (done, next) = (run("Done"), run("Next"));
        assert!(done.find("- new") < done.find("## Next"), "{tool}: {done}");
        assert!(next.find("- new") > next.find("## Next"), "{tool}: {next}");
    }
}

#[test]
fn diff_compares_the_two_versions_named() {
    let srv = server_that_may_write();
    let version = || call(&srv, "view", &json!({"path": "wiki/Log.md"}))["structuredContent"]["version"].clone();
    let v0 = version();
    let _ = call(&srv, "append", &json!({"path": "wiki/Log.md", "text": "- three"}));
    let v1 = version();
    let diff = |from: &Value, to: &Value| {
        let r = call(&srv, "diff", &json!({"path": "wiki/Log.md", "from_version": from, "to_version": to}));
        r["structuredContent"]["unified"].as_str().unwrap().to_string()
    };
    assert!(diff(&v0, &v1).contains("+- three"));
    assert!(diff(&v1, &v0).contains("-- three"));
    assert_eq!(diff(&v1, &v1), "");
}

#[test]
fn proposals_are_the_callers_unless_an_actor_is_named() {
    let srv = server_that_may_write();
    let _ = call(&srv, "append", &json!({"path": "Ideas.md", "text": "a suggestion"}));
    let total = |args: Value| call(&srv, "proposals", &args)["structuredContent"]["total"].clone();
    for (args, expected) in [(json!({}), 1), (json!({"actor": "me"}), 1), (json!({"actor": "all"}), 1), (json!({"actor": "mcp:nobody"}), 0)]
    {
        assert_eq!(total(args.clone()), expected, "{args}");
    }
}

#[test]
fn lines_as_text_are_the_same_range_as_an_array() {
    let srv = Server::with_vault(Vault::in_memory(NOTES), None, false);
    srv.index().flush();
    let array = call(&srv, "view", &json!({"path": "Ideas.md", "lines": [2, 3]}));
    assert_eq!(call(&srv, "view", &json!({"path": "Ideas.md", "lines": "2-3"})), array);
    assert_eq!(array["structuredContent"]["lines"], json!([2, 3]));
}

#[test]
fn str_replace_all_replaces_every_occurrence() {
    let srv = server_that_may_write();
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": {"name": "probe", "version": "1"}});
    let raw = |args: Value| {
        let line =
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "str_replace", "arguments": args, "_meta": meta}});
        let mut out = Vec::new();
        srv.serve(std::io::Cursor::new(line.to_string()), &mut out).unwrap();
        serde_json::from_str::<Value>(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap()["result"].clone()
    };
    let one = raw(json!({"path": "wiki/Log.md", "old_str": "- ", "new_str": "* "}));
    assert_eq!(one["structuredContent"]["error"], "not_unique", "two occurrences, without `all`: {one}");
    let all = raw(json!({"path": "wiki/Log.md", "old_str": "- ", "new_str": "* ", "all": true}));
    assert_eq!(all["structuredContent"]["outcome"], "applied", "{all}");
    assert_eq!(all["structuredContent"]["replacements"], 2, "{all}");
    let registry = quire_mcp::ToolRegistry::standard();
    let schema = registry.get("str_replace").unwrap().spec().output_schema.clone().unwrap();
    for k in all["structuredContent"].as_object().unwrap().keys() {
        assert!(schema["properties"].get(k).is_some(), "str_replace's output schema lacks `{k}`");
    }
    assert_eq!(schema["properties"]["replacements"]["type"], "integer");
    let text = call(&srv, "view", &json!({"path": "wiki/Log.md"}))["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text.contains("* one") && text.contains("* two") && !text.contains("- "), "{text}");
}
