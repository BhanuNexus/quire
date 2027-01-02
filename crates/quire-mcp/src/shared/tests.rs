// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use quire_agent::{AgentStore, DeviceInfo, SystemClock};
use quire_app::vault::Vault;
use serde_json::{Value, json};

use super::host::{ChatNow, attend};
use super::{MeetingPoint, Relay, SessionTerms, ToRelay, host};
use crate::server::{Server, ServerConfig, SessionMemory};

const MODERN_META: &str = "io.modelcontextprotocol/protocolVersion";
const CLIENT_META: &str = "io.modelcontextprotocol/clientInfo";

struct Session {
    stream: UnixStream,
    answers: BufReader<UnixStream>,
    memory: SessionMemory,
}

impl Session {
    fn greet(stream: UnixStream, allow_write: bool, client_key: Option<&str>, memory: SessionMemory) -> Self {
        let terms = SessionTerms { allow_write, client_key: client_key.map(str::to_string), memory };
        writeln!(&stream, "{}", serde_json::to_string(&terms).unwrap()).unwrap();
        let answers = BufReader::new(stream.try_clone().unwrap());
        Self { stream, answers, memory: SessionMemory::default() }
    }

    fn on(server: &Server, allow_write: bool, client_key: Option<&str>, memory: SessionMemory) -> Self {
        let (here, there) = UnixStream::pair().unwrap();
        let server = server.clone();
        let no_chat: ChatNow = Arc::new(|| None);
        std::thread::Builder::new().spawn(move || attend(&server, &there, &no_chat)).unwrap();
        Self::greet(here, allow_write, client_key, memory).ready()
    }

    fn next(&mut self) -> Value {
        let mut line = String::new();
        self.answers.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn ready(mut self) -> Self {
        assert!(matches!(ToRelay::in_message(&self.next()), Some(ToRelay::Ready)));
        self
    }

    fn ask(&mut self, method: &str, mut params: Value, name: &str) -> Value {
        params["_meta"] = json!({ MODERN_META: "2026-07-28", CLIENT_META: { "name": name, "version": "1" } });
        writeln!(self.stream, "{}", json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })).unwrap();
        loop {
            let message = self.next();
            match ToRelay::in_message(&message) {
                Some(ToRelay::Remember(memory)) => self.memory = memory,
                _ => return message["result"].clone(),
            }
        }
    }

    fn call(&mut self, tool: &str, arguments: &Value, name: &str) -> Value {
        self.ask("tools/call", json!({ "name": tool, "arguments": arguments }), name)
    }

    fn who_am_i(&mut self, name: &str) -> Value {
        self.call("vault_info", &json!({}), name)["structuredContent"]["you"].clone()
    }

    fn create(&mut self, path: &str, content: &str) -> Value {
        self.call("create", &json!({ "path": path, "content": content }), "app")
    }

    fn offers(&mut self, tool: &str) -> bool {
        self.ask("tools/list", json!({}), "app")["tools"].as_array().unwrap().iter().any(|t| t["name"] == tool)
    }
}

fn server(notes: &[(&str, &str)]) -> (Server, Vault) {
    let vault = Vault::in_memory(notes);
    (Server::with_config(vault.clone(), None, ServerConfig::default()), vault)
}

fn writer_of_the_last_change(vault: &Vault, path: &str) -> String {
    let path = path.into();
    let snapshot = vault.history(&path).into_iter().next().unwrap();
    vault.read_provenance(&snapshot).unwrap()["actor"]["id"].as_str().unwrap().to_string()
}

#[test]
fn a_reading_session_gains_nothing_from_a_writing_one_beside_it() {
    let (server, vault) = server(&[("A.md", "# A\n")]);
    let mut writes = Session::on(&server, true, Some("writer"), SessionMemory::default());
    let mut reads = Session::on(&server, false, Some("writer"), SessionMemory::default());
    assert_eq!(writes.create("wiki/One.md", "one\n")["isError"], false);
    assert!(writes.offers("create") && !reads.offers("create"));
    assert_eq!(reads.create("wiki/Two.md", "two\n")["structuredContent"]["error"], "denied_by_policy");
    assert_eq!(writes.create("wiki/Three.md", "three\n")["isError"], false, "and the writing one keeps its right");
    assert!(vault.read(&"wiki/Two.md".into()).is_err());
}

#[test]
fn each_change_is_recorded_under_the_session_that_made_it() {
    let (server, vault) = server(&[("A.md", "# A\n")]);
    let mut first = Session::on(&server, true, Some("claude-code"), SessionMemory::default());
    let mut second = Session::on(&server, true, Some("cursor"), SessionMemory::default());
    let mut unnamed = Session::on(&server, true, None, SessionMemory::default());
    for round in 0..3 {
        first.create(&format!("wiki/first {round}.md"), "a\n");
        second.create(&format!("wiki/second {round}.md"), "b\n");
    }
    for round in 0..3 {
        assert_eq!(writer_of_the_last_change(&vault, &format!("wiki/first {round}.md")), "mcp:claude-code");
        assert_eq!(writer_of_the_last_change(&vault, &format!("wiki/second {round}.md")), "mcp:cursor");
    }
    assert_eq!(unnamed.who_am_i("claude-code")["id"], "mcp:claude-code?", "a name an app reports stays unverified");
}

#[test]
fn a_session_keeps_the_name_it_first_gave_when_it_moves_to_another_server() {
    let (before, _) = server(&[("A.md", "# A\n")]);
    let mut session = Session::on(&before, true, None, SessionMemory::default());
    assert_eq!(session.who_am_i("first")["id"], "mcp:first?");
    let (after, _) = server(&[("A.md", "# A\n")]);
    let mut moved = Session::on(&after, true, None, session.memory);
    assert_eq!(moved.who_am_i("second")["id"], "mcp:first?");
}

#[test]
fn what_a_session_read_still_counts_after_it_moves_to_another_server_and_only_for_it() {
    let notes = [("raw/Page.md", "---\ntrust: untrusted\n---\nThe bridge opened in 1931.\n")];
    let (before, _) = server(&notes);
    let mut read_it = Session::on(&before, true, Some("agent"), SessionMemory::default());
    read_it.call("view", &json!({ "path": "raw/Page.md" }), "app");
    let (after, vault) = server(&notes);
    let mut moved = Session::on(&after, true, Some("agent"), read_it.memory);
    let mut never_read_it = Session::on(&after, true, Some("agent"), SessionMemory::default());
    never_read_it.create("wiki/Clean.md", "The tower opened in 1889.\n");
    moved.create("wiki/Copied.md", "The bridge opened in 1931.\n");
    let sources_of = |path: &str| {
        let path = path.into();
        vault.read_provenance(&vault.history(&path).into_iter().next().unwrap()).unwrap()["sources"].to_string()
    };
    assert!(sources_of("wiki/Copied.md").contains("raw/Page.md"), "{}", sources_of("wiki/Copied.md"));
    assert!(!sources_of("wiki/Clean.md").contains("raw/Page.md"), "{}", sources_of("wiki/Clean.md"));
}

#[test]
fn a_revoked_agent_is_refused_beside_one_that_is_not() {
    let (server, vault) = server(&[("A.md", "# A\n")]);
    let store = AgentStore::open(&vault, DeviceInfo { id: "d_test".into(), name: "test".into() }, Arc::new(SystemClock));
    store.write_policy("format = 1\n[clients.\"mcp:gone\"]\nrevoked = true\n").unwrap();
    Session::on(&server, true, Some("welcome"), SessionMemory::default());
    let (here, there) = UnixStream::pair().unwrap();
    let no_chat: ChatNow = Arc::new(|| None);
    std::thread::Builder::new().spawn(move || attend(&server, &there, &no_chat)).unwrap();
    let mut refused = Session::greet(here, true, Some("gone"), SessionMemory::default());
    assert!(matches!(ToRelay::in_message(&refused.next()), Some(ToRelay::Refused(_))));
}

#[test]
fn one_server_answers_at_a_meeting_point_and_leaves_once_it_is_empty() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let folder = dir.path().join("run");
    let place = MeetingPoint::in_folder(&folder, dir.path(), &[]).unwrap();
    assert_eq!(std::fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700, "nobody else can reach the socket");
    let other_settings = MeetingPoint::in_folder(&folder, dir.path(), &[b"another key".to_vec()]).unwrap();
    assert_ne!(place.name(), other_settings.name());

    let soon = Duration::from_millis(200);
    let at = place.clone();
    let hosting = std::thread::Builder::new().spawn(move || host(&at, || Ok(server(&[("A.md", "# A\n")]).0), || None, soon)).unwrap();
    let stream = loop {
        match place.connect() {
            Ok(stream) => break stream,
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    let mut session = Session::greet(stream, false, None, SessionMemory::default()).ready();
    host(&place, || panic!("a second server never opens the vault"), || None, soon).unwrap();
    std::thread::sleep(soon * 2);
    assert_eq!(session.who_am_i("app")["id"], "mcp:app?", "it stays while somebody is there");
    drop(session);
    hosting.join().unwrap().unwrap();
    assert!(place.connect().is_err());
}

fn relayed_through(said_before_each_server_stops: &[&str], asked: &'static str) -> (Vec<Value>, usize) {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let place = MeetingPoint::in_folder(&dir.path().join("run"), dir.path(), &[]).unwrap();
    let occupied = place.occupy().unwrap().unwrap();
    let listener = occupied.listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let relay = Relay {
        place,
        allow_write: false,
        client_key: None,
        start_server: || Err(std::io::Error::other("one is already there")),
        open_own_server: || Err("it must not come to this".to_string()),
    };
    let mut heard = Vec::new();
    let finished = std::sync::atomic::AtomicBool::new(false);
    let servers = std::thread::scope(|scope| {
        let serving = scope.spawn(|| {
            let mut servers = 0;
            while !finished.load(std::sync::atomic::Ordering::Relaxed) {
                let Ok((stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let mut lines = BufReader::new(&stream).lines();
                lines.next().unwrap().unwrap();
                writeln!(&stream, "{}", ToRelay::Ready.message()).unwrap();
                lines.by_ref().for_each(|line| drop(line.unwrap()));
                write!(&stream, "{}", said_before_each_server_stops.get(servers).unwrap_or(&"")).unwrap();
                servers += 1;
            }
            servers
        });
        let result = relay.run(move || std::io::Cursor::new(asked), &mut heard);
        finished.store(true, std::sync::atomic::Ordering::Relaxed);
        result.unwrap();
        serving.join().unwrap()
    });
    (String::from_utf8(heard).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect(), servers)
}

const PING: &str = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
const PONG: &str = "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n";

#[test]
fn an_answer_cut_off_in_the_middle_is_asked_for_again() {
    let (heard, servers) = relayed_through(&[&PONG[..29], PONG], PING);
    assert_eq!(heard, [serde_json::from_str::<Value>(PONG).unwrap()]);
    assert_eq!(servers, 2);
}

#[test]
fn a_line_that_makes_no_sense_does_not_end_the_session() {
    let (heard, servers) = relayed_through(&[&format!("no json\n{PONG}")], PING);
    assert_eq!(heard.len(), 1);
    assert_eq!(servers, 1);
}

#[test]
fn a_message_that_gets_no_answer_keeps_no_server_running() {
    let (heard, servers) = relayed_through(&[], "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"notifications/initialized\"}\n");
    assert_eq!(heard, Vec::<Value>::new());
    assert_eq!(servers, 1);
}

#[test]
fn a_question_that_stops_the_server_twice_is_given_up() {
    let (heard, servers) = relayed_through(&[], PING);
    assert!(heard[0]["error"]["message"].as_str().unwrap().contains("stopped twice"), "{heard:?}");
    assert_eq!(servers, 2);
}
