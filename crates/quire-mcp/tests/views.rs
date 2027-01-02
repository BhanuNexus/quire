// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::tests_outside_test_module,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap to fail the test"
)]

use quire_app::vault::lock::KEY_FILE;
use quire_app::vault::{NotePath, Vault};
use quire_mcp::Server;
use serde_json::{Value, json};

fn search(srv: &Server, query: &str) -> Vec<String> {
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": {"name": "probe", "version": "1"}});
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "search", "arguments": {"query": query}, "_meta": meta}});
    let mut out = Vec::new();
    srv.serve(std::io::Cursor::new(line.to_string()), &mut out).unwrap();
    let reply: Value = serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    let hits = reply["result"]["structuredContent"]["hits"].as_array().cloned().unwrap_or_default();
    hits.iter().map(|h| h["path"].as_str().unwrap_or_default().to_string()).collect()
}

#[test]
fn a_folder_locked_after_the_view_was_built_is_hidden() {
    let vault = Vault::in_memory(&[("A/x.md", "# X\n\nalpha words\n"), ("F/y.md", "# Y\n\nbeta words\n")]);
    let srv = Server::with_vault(vault.clone(), None, false);
    srv.index().set_meaning(false);
    assert_eq!(search(&srv, "beta"), ["F/y.md"]);
    vault.storage().write_bytes_atomic(&NotePath::new(format!("F/{KEY_FILE}")), b"{}").unwrap();
    assert_eq!(search(&srv, "beta"), Vec::<String>::new(), "no watcher told the index: only the view can hide the note");
    assert_eq!(search(&srv, "words"), ["A/x.md"]);
    assert_eq!(srv.index().scope_count(), 2, "a locked folder gives the caller another fingerprint, so another view");
}
