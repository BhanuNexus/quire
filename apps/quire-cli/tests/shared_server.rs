// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::expect_used,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test; it builds fixtures with std directly"
)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

struct Computer {
    dir: tempfile::TempDir,
}

impl Computer {
    fn with_a_vault() -> Self {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::create_dir_all(dir.path().join("vault/wiki")).unwrap();
        std::fs::write(dir.path().join("vault/Ideas.md"), "# Ideas\nA rope bridge.\n").unwrap();
        Self { dir }
    }

    fn vault(&self) -> PathBuf {
        self.dir.path().join("vault")
    }

    fn session(&self, flags: &[&str]) -> Session {
        let mut child = Command::new(env!("CARGO_BIN_EXE_quire-cli"))
            .arg("mcp")
            .arg(self.vault())
            .args(flags)
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path().join(".config"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let (to, from) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
        let mut session = Session { child, to, from, asked: 0 };
        session.send(
            "initialize",
            &json!({ "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "app", "version": "1" } }),
        );
        assert!(session.answer()["result"]["serverInfo"].is_object());
        session
    }

    fn servers(&self) -> Vec<Pid> {
        find(self.dir.path(), "lock").iter().map(|lock| Pid(std::fs::read_to_string(lock).unwrap())).filter(Pid::is_running).collect()
    }

    fn only_server(&self) -> Pid {
        let mut running = self.servers();
        assert_eq!(running.len(), 1);
        running.remove(0)
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        for server in self.servers() {
            server.signal("KILL");
        }
    }
}

fn find(folder: &Path, extension: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    entries
        .map(|e| e.unwrap().path())
        .flat_map(|p| if p.is_dir() { find(&p, extension) } else { vec![p] })
        .filter(|p| p.extension().is_some_and(|x| x == extension) && p.parent().unwrap().ends_with("run"))
        .collect()
}

struct Pid(String);

impl Pid {
    fn signal(&self, name: &str) -> bool {
        Command::new("kill").args([&format!("-{name}"), &self.0]).stderr(Stdio::null()).status().unwrap().success()
    }

    fn is_running(&self) -> bool {
        !self.0.is_empty() && self.signal("0")
    }

    fn stop_for_good(&self) {
        self.signal("KILL");
        let until = Instant::now() + Duration::from_secs(10);
        while self.is_running() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

struct Session {
    child: Child,
    to: ChildStdin,
    from: BufReader<ChildStdout>,
    asked: u64,
}

impl Session {
    fn send(&mut self, method: &str, params: &Value) {
        self.asked += 1;
        writeln!(self.to, "{}", json!({ "jsonrpc": "2.0", "id": self.asked, "method": method, "params": params })).unwrap();
    }

    fn answer(&mut self) -> Value {
        let mut line = String::new();
        self.from.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["id"], self.asked, "one answer to each question, and nothing else: {answer}");
        answer
    }

    fn start(&mut self, tool: &str, arguments: &Value) {
        self.send("tools/call", &json!({ "name": tool, "arguments": arguments }));
    }

    fn call(&mut self, tool: &str, arguments: &Value) -> Value {
        self.start(tool, arguments);
        self.answer()["result"].clone()
    }

    fn leave(mut self) {
        drop(self.to);
        assert!(self.child.wait().unwrap().success());
    }
}

#[test]
fn sessions_on_a_vault_share_one_server_with_their_own_rights() {
    let computer = Computer::with_a_vault();
    let mut writes = computer.session(&["--allow-write", "--client", "writer"]);
    let mut reads = computer.session(&[]);
    let server = computer.only_server();
    assert_eq!(writes.call("create", &json!({ "path": "wiki/New.md", "content": "new\n" }))["isError"], false);
    assert_eq!(reads.call("create", &json!({ "path": "wiki/Other.md", "content": "x\n" }))["isError"], true);
    assert_eq!(writes.call("vault_info", &json!({}))["structuredContent"]["you"]["id"], "mcp:writer");
    assert_eq!(reads.call("vault_info", &json!({}))["structuredContent"]["you"]["id"], "mcp:app?");
    writes.leave();
    assert_eq!(reads.call("view", &json!({ "path": "wiki/New.md" }))["isError"], false, "one session leaving doesn't end the other");
    assert_eq!(computer.only_server().0, server.0);
    reads.leave();
}

#[test]
fn a_session_can_keep_a_server_of_its_own() {
    let computer = Computer::with_a_vault();
    for flags in [&["--own-server"][..], &["--allow-private-urls"], &["--no-cache"]] {
        let mut session = computer.session(flags);
        assert_eq!(session.call("view", &json!({ "path": "Ideas.md" }))["isError"], false);
        assert_eq!(computer.servers().len(), 0, "{flags:?}");
        session.leave();
    }
}

#[test]
fn a_session_that_cannot_write_to_the_vault_starts_no_server_for_others() {
    use std::os::unix::fs::PermissionsExt;
    let computer = Computer::with_a_vault();
    let allow = |mode| std::fs::set_permissions(computer.vault(), std::fs::Permissions::from_mode(mode)).unwrap();
    allow(0o500);
    let permissions_hold_for_this_user = std::fs::write(computer.vault().join("probe"), "").is_err();
    let session = computer.session(&[]);
    assert_eq!(computer.servers().len(), usize::from(!permissions_hold_for_this_user));
    session.leave();
    allow(0o700);
}

#[test]
fn a_session_carries_on_when_the_server_stops() {
    let computer = Computer::with_a_vault();
    let mut session = computer.session(&["--allow-write", "--client", "writer"]);
    let first = computer.only_server();
    first.stop_for_good();
    assert_eq!(session.call("view", &json!({ "path": "Ideas.md" }))["isError"], false);
    assert_eq!(session.call("create", &json!({ "path": "wiki/After.md", "content": "after\n" }))["isError"], false);
    assert_eq!(session.call("vault_info", &json!({}))["structuredContent"]["you"]["id"], "mcp:writer");
    assert_ne!(computer.only_server().0, first.0);
    session.leave();
}

#[test]
fn a_read_is_answered_and_a_change_is_called_uncertain_when_the_server_stops_in_between() {
    let computer = Computer::with_a_vault();
    let mut session = computer.session(&["--allow-write", "--client", "writer"]);
    let asked_before_it_stops = |session: &mut Session, tool: &str, arguments: &Value| {
        let server = computer.only_server();
        server.signal("STOP");
        session.start(tool, arguments);
        std::thread::sleep(Duration::from_millis(200));
        server.stop_for_good();
        session.answer()["result"].clone()
    };
    let read = asked_before_it_stops(&mut session, "view", &json!({ "path": "Ideas.md" }));
    assert!(read.to_string().contains("A rope bridge."), "{read}");
    let change = asked_before_it_stops(&mut session, "create", &json!({ "path": "wiki/Lost.md", "content": "x\n" }));
    assert_eq!(change["structuredContent"]["error"], "outcome_unknown", "{change}");
    assert!(!computer.vault().join("wiki/Lost.md").exists(), "and it is never repeated");
    session.leave();
}

#[test]
fn a_session_serves_itself_when_the_shared_server_keeps_stopping() {
    let computer = Computer::with_a_vault();
    let mut session = computer.session(&[]);
    for _ in 0..3 {
        computer.only_server().stop_for_good();
        assert_eq!(session.call("view", &json!({ "path": "Ideas.md" }))["isError"], false);
    }
    assert_eq!(computer.servers().len(), 0);
    session.leave();
}

#[test]
fn a_note_a_session_follows_is_still_followed_after_the_server_stops() {
    let computer = Computer::with_a_vault();
    let mut session = computer.session(&[]);
    let note = session.call("view", &json!({ "path": "Ideas.md" }));
    assert_eq!(note["isError"], false);
    session.send("resources/subscribe", &json!({ "uri": "quire://note/Ideas.md" }));
    session.answer();
    computer.only_server().stop_for_good();
    session.call("vault_info", &json!({}));
    std::fs::write(computer.vault().join("Ideas.md"), "# Ideas\nA stone bridge.\n").unwrap();
    let mut line = String::new();
    session.from.read_line(&mut line).unwrap();
    let update: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(update["method"], "notifications/resources/updated", "{update}");
    session.leave();
}
