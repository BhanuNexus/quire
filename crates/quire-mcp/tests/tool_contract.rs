// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test"
)]

use std::collections::BTreeSet;

use quire_app::vault::Vault;
use quire_mcp::tools::{Access, Grant};
use quire_mcp::{Server, ServerConfig, ToolRegistry};
use serde_json::{Value, json};

struct Contract {
    tool: &'static str,
    limit: Option<DefaultAndMaximum>,
    pages: bool,
    reports_total: bool,
    takes_max_tokens: bool,
}

type DefaultAndMaximum = (u64, u64);

const fn row(tool: &'static str, limit: Option<DefaultAndMaximum>, pages: bool, reports_total: bool) -> Contract {
    Contract { tool, limit, pages, reports_total, takes_max_tokens: true }
}

const CONTRACTS: &[Contract] = &[
    row("search", Some((10, 50)), true, false),
    row("ask", Some((6, 20)), false, false),
    row("list", Some((100, 500)), true, true),
    row("tasks", Some((200, 500)), true, true),
    row("query_view", Some((100, 500)), true, true),
    row("recent_activity", Some((100, 500)), true, true),
    row("history", Some((20, 200)), true, true),
    row("proposals", Some((50, 200)), true, true),
    row("false_claims", Some((10, 50)), true, true),
    row("tags", Some((200, 1000)), true, true),
    row("properties", Some((100, 500)), true, true),
    row("outline", Some((500, 2000)), true, true),
    row("neighbors", Some((50, 200)), false, true),
    row("links", Some((100, 500)), true, true),
    row("hierarchy", Some((200, 500)), false, true),
    row("diff", None, true, false),
    row("view", None, true, false),
    row("read_version", None, true, false),
    row("canvas_read", None, false, false),
    Contract { tool: "vault_info", limit: None, pages: false, reports_total: false, takes_max_tokens: false },
];

const KNOWN_GAPS: &[(&str, &str)] = &[];

fn props(schema: &Value) -> &serde_json::Map<String, Value> {
    static EMPTY: std::sync::OnceLock<serde_json::Map<String, Value>> = std::sync::OnceLock::new();
    schema["properties"].as_object().unwrap_or_else(|| EMPTY.get_or_init(serde_json::Map::new))
}

fn bounds_gaps() -> BTreeSet<String> {
    let registry = ToolRegistry::standard();
    let mut gaps = BTreeSet::new();
    for r in CONTRACTS {
        let spec = registry.get(r.tool).unwrap_or_else(|| panic!("{} is in the registry", r.tool)).spec();
        let input = props(&spec.input_schema);
        let out = spec.output_schema.as_ref().unwrap_or_else(|| panic!("{} has an output schema", r.tool));
        let output = props(out);
        let mut gap = |what: &str| {
            gaps.insert(format!("{}: {what}", r.tool));
        };
        if let Some((default, max)) = r.limit {
            match input.get("limit") {
                None => gap("no `limit`"),
                Some(l) => {
                    if l["default"].as_u64() != Some(default) {
                        gap(&format!("`limit` default is {}, not {default}", l["default"]));
                    }
                    if l["maximum"].as_u64() != Some(max) {
                        gap(&format!("`limit` maximum is {}, not {max}", l["maximum"]));
                    }
                    if l["minimum"].as_u64().is_none() {
                        gap("`limit` has no minimum");
                    }
                }
            }
        }
        if r.takes_max_tokens && !input.contains_key("max_tokens") {
            gap("no `max_tokens`");
        }
        if !output.contains_key("truncated") {
            gap("no `truncated` in the output");
        }
        if r.pages {
            if !input.contains_key("cursor") {
                gap("no `cursor`");
            }
            if !output.contains_key("next_cursor") {
                gap("no `next_cursor` in the output");
            }
        }
        if r.reports_total && !output.contains_key("total") {
            gap("no `total` in the output");
        }
    }
    gaps
}

#[test]
fn every_list_tool_is_bounded_or_a_known_gap() {
    let registry = ToolRegistry::standard();
    for t in registry.all() {
        let spec = t.spec();
        let Some(out) = &spec.output_schema else { continue };
        if !matches!(spec.access, Access::Read | Access::Ask) {
            continue;
        }
        let returns_a_list = props(out).values().any(|p| p["type"] == "array");
        let input = props(&spec.input_schema);
        let looks_bounded_or_paged = ["cursor", "limit", "max_tokens", "max_rows", "k"].iter().any(|k| input.contains_key(*k))
            || ["next_cursor", "truncated", "total"].iter().any(|k| props(out).contains_key(*k));
        if returns_a_list || looks_bounded_or_paged {
            assert!(
                CONTRACTS.iter().any(|r| r.tool == spec.name),
                "{} returns a list or pages: add its row to CONTRACTS (docs/design/0.14-agent-tools.md §3.3)",
                spec.name
            );
        }
    }
    let now = bounds_gaps();
    let known: BTreeSet<String> = KNOWN_GAPS.iter().map(|(g, _)| (*g).to_string()).collect();
    let fresh: Vec<_> = now.difference(&known).collect();
    let closed: Vec<_> = known.difference(&now).collect();
    assert!(fresh.is_empty(), "new gaps against the §3.3 table:\n{}", fresh.iter().map(|g| g.as_str()).collect::<Vec<_>>().join("\n"));
    assert!(
        closed.is_empty(),
        "these gaps are closed: delete them from KNOWN_GAPS:\n{}",
        closed.iter().map(|g| g.as_str()).collect::<Vec<_>>().join("\n")
    );
    if std::env::var_os("QUIRE_SHOW_GAPS").is_some() {
        for g in &now {
            eprintln!("    (\"{g}\", \"the step that closes it\"),");
        }
    }
}

const ERAS: &[&str] = &["2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

fn tools_listed(era: &str, write: bool) -> Vec<Value> {
    let srv =
        Server::with_config(Vault::in_memory(&[("A.md", "# A\n")]), None, ServerConfig { allow_write: write, ..ServerConfig::default() });
    let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}});
    let lines: Vec<Value> = if era == "2026-07-28" {
        let meta = json!({"io.modelcontextprotocol/protocolVersion": era, "io.modelcontextprotocol/clientInfo": {"name": "probe", "version": "1"}});
        vec![json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {"_meta": meta}})]
    } else {
        let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": era, "capabilities": {}, "clientInfo": {"name": "probe", "version": "1"}}});
        vec![init, list]
    };
    let input = lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
    let mut out = Vec::new();
    srv.serve(std::io::Cursor::new(input), &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let reply: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    reply["result"]["tools"].as_array().unwrap_or_else(|| panic!("{era}: {reply}")).clone()
}

#[test]
fn a_write_grant_lists_34_tools_and_read_only_20_in_every_era() {
    for era in ERAS {
        assert_eq!(tools_listed(era, true).len(), 34, "{era}, write grant");
        assert_eq!(tools_listed(era, false).len(), 20, "{era}, read-only");
    }
    let registry = ToolRegistry::standard();
    assert_eq!(registry.offered_for(Grant::stdio(true)).count(), 34);
    assert_eq!(registry.offered_for(Grant::READ).count(), 20);
}

#[test]
fn tool_names_match_the_portable_pattern() {
    for t in ToolRegistry::standard().all() {
        let name = t.spec().name;
        let mut chars = name.chars();
        let ok = chars.next().is_some_and(|c| c.is_ascii_lowercase())
            && name.len() <= 64
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        assert!(ok, "{name} does not match ^[a-z][a-z0-9_]{{0,63}}$");
    }
}

fn tools_list_bytes() -> usize {
    Value::Array(tools_listed(ERAS[0], true)).to_string().len()
}

const BYTES_WHEN_LISTS_GOT_CURSORS: usize = 43_327;
const BYTES_OF_THE_NINE_REMOVED_0_8_TOOLS: usize = 3_054;

const BYTES_OF_BASED_ON_IN_FIVE_TOOLS: usize = 5 * 290;
const BYTES_OF_FALSE_CLAIMS_AND_DOUBTS: usize = 1_700;

#[test]
fn tools_list_stays_within_its_size_budget() {
    let budget = (BYTES_WHEN_LISTS_GOT_CURSORS - BYTES_OF_THE_NINE_REMOVED_0_8_TOOLS) * 105 / 100
        + BYTES_OF_BASED_ON_IN_FIVE_TOOLS
        + BYTES_OF_FALSE_CLAIMS_AND_DOUBTS;
    let now = tools_list_bytes();
    assert!(now <= budget, "tools/list is {now} bytes, over {budget}");
    eprintln!("tools/list: {now} bytes (budget {budget})");
}

fn call(srv: &Server, name: &str, args: &Value) -> Value {
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": {"name": "probe", "version": "1"}});
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args, "_meta": meta}});
    let mut out = Vec::new();
    srv.serve(std::io::Cursor::new(line.to_string()), &mut out).unwrap();
    let reply: Value = serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    assert!(reply["result"]["isError"] != true, "{name} {args}: {reply}");
    reply["result"]["structuredContent"].clone()
}

fn note_with_its_own_tag_property_and_task(i: usize) -> String {
    format!("---\ntags: [t{i:03}]\np{i:03}: x\n---\n# Note {i}\n\n- [ ] task {i}\n")
}

fn all_pages(
    srv: &Server,
    tool: &str,
    array: &str,
    id: &dyn Fn(&Value) -> String,
    after_the_first_page: &dyn Fn(),
) -> (Vec<String>, usize) {
    let (mut ids, mut pages, mut cursor) = (Vec::new(), 0, None::<String>);
    loop {
        let args = cursor.as_ref().map_or_else(|| json!({}), |c| json!({ "cursor": c }));
        let r = call(srv, tool, &args);
        pages += 1;
        ids.extend(r[array].as_array().unwrap().iter().map(id));
        if pages == 1 {
            assert_eq!(r["truncated"], true, "{tool}: 600 rows do not fit one page: {}", r["total"]);
            assert!(r["total"].as_u64().unwrap() >= 600, "{tool}: total {}", r["total"]);
            after_the_first_page();
        }
        let Some(c) = r["next_cursor"].as_str() else {
            assert_eq!(r["truncated"], false, "{tool}: the last page says it is the last");
            return (ids, pages);
        };
        cursor = Some(c.to_string());
    }
}

struct ListCase<'a> {
    tool: &'a str,
    array: &'a str,
    row_id: &'a dyn Fn(&Value) -> String,
    row_id_of_note: &'a dyn Fn(usize) -> String,
}

#[test]
fn lists_page_to_the_end_without_repeats_or_gaps() {
    let notes: Vec<(String, String)> =
        (0..600).map(|i| (format!("N/Note {i:03}.md"), note_with_its_own_tag_property_and_task(i))).collect();
    let files: Vec<(&str, &str)> = notes.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    let lists: [ListCase<'_>; 4] = [
        ListCase {
            tool: "list",
            array: "notes",
            row_id: &|r| r["path"].as_str().unwrap().to_string(),
            row_id_of_note: &|i| format!("N/Note {i:03}.md"),
        },
        ListCase {
            tool: "tasks",
            array: "tasks",
            row_id: &|r| r["path"].as_str().unwrap().to_string(),
            row_id_of_note: &|i| format!("N/Note {i:03}.md"),
        },
        ListCase {
            tool: "tags",
            array: "tags",
            row_id: &|r| r["tag"].as_str().unwrap().to_string(),
            row_id_of_note: &|i| format!("t{i:03}"),
        },
        ListCase {
            tool: "properties",
            array: "keys",
            row_id: &|r| r["key"].as_str().unwrap().to_string(),
            row_id_of_note: &|i| format!("p{i:03}"),
        },
    ];
    for ListCase { tool, array, row_id: id, row_id_of_note: expect } in lists {
        let srv = Server::with_config(Vault::in_memory(&files), None, ServerConfig::default());
        srv.index().flush();
        let (ids, pages) = all_pages(&srv, tool, array, id, &|| {});
        assert!(pages > 1, "{tool}");
        let unique: BTreeSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "{tool}: a row repeats");
        for i in 0..600 {
            assert!(unique.contains(&expect(i)), "{tool}: {} is missing", expect(i));
        }

        let srv = Server::with_config(Vault::in_memory(&files), None, ServerConfig::default());
        srv.index().flush();
        let add_a_first_row_and_remove_the_last = || {
            srv.index().upsert("A/First.md".into(), "---\ntags: [a000]\na000: x\n---\n# First\n\n- [ ] first\n".into());
            srv.index().remove("N/Note 599.md".into());
            srv.index().flush();
        };
        let (ids, _) = all_pages(&srv, tool, array, id, &add_a_first_row_and_remove_the_last);
        let unique: BTreeSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "{tool}: a row repeats after a change between pages");
        for i in 0..599 {
            assert!(unique.contains(&expect(i)), "{tool}: {} is missing after a change between pages", expect(i));
        }
        assert!(!unique.contains(&expect(599)), "{tool}: a row removed before its page is not listed");
    }
}

#[test]
fn neighbors_counts_all_and_links_only_the_notes_it_shows() {
    let notes: Vec<(String, String)> = (0..50).map(|i| (format!("Spoke {i:02}.md"), format!("# Spoke {i}\n\nsee [[Hub]]\n"))).collect();
    let mut files: Vec<(&str, &str)> = notes.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    files.push(("Hub.md", "# Hub\n"));
    let srv = Server::with_config(Vault::in_memory(&files), None, ServerConfig::default());
    srv.index().flush();
    let r = call(&srv, "neighbors", &json!({"path": "Hub.md", "limit": 3}));
    assert_eq!(r["total"], 50, "{r}");
    assert_eq!(r["truncated"], true);
    let shown: BTreeSet<&str> = r["nodes"].as_array().unwrap().iter().filter_map(|n| n["path"].as_str()).chain(["Hub.md"]).collect();
    assert_eq!(shown.len(), 4, "{r}");
    let edges = r["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 3, "{r}");
    assert!(edges.iter().all(|e| shown.contains(e["from"].as_str().unwrap()) && shown.contains(e["to"].as_str().unwrap())), "{r}");
}
