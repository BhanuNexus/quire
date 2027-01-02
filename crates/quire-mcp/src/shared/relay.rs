// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::process::Child;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::host::{ChatNow, attend};
use super::meeting::MeetingPoint;
use super::{SessionTerms, ToRelay};
use crate::protocol::{self, Era, LEGACY, META_SUBSCRIPTION, era_for, requested_version};
use crate::server::{Server, SessionMemory, tool_result};
use crate::tools::{Access, ToolOutput, ToolRegistry};

const A_SERVER_LISTENS_WITHIN: Duration = Duration::from_secs(10);
const LOOK_AGAIN_AFTER: Duration = Duration::from_millis(20);
const LOSSES_BEFORE_SERVING_ITSELF: usize = 3;
const LOSSES_COUNT_FOR: Duration = Duration::from_mins(1);
const TRIES_PER_LOSS: usize = 2;

const OUTCOME_UNKNOWN: &str = "Quire's server stopped while it was making this change, so the change may or may not be saved. Check with recent_activity or read the note before you try again.";
const GAVE_UP: &str =
    "Quire's server stopped twice while it was answering this, so Quire gave up on it. The rest of this session still works.";

enum Event {
    FromAgent(String),
    AgentLeft,
    FromServer { link: u64, line: String },
    ServerLeft { link: u64 },
}

enum NoLink {
    Refused(String),
    Unreachable,
}

pub struct Relay<Start, Open> {
    pub place: MeetingPoint,
    pub allow_write: bool,
    pub client_key: Option<String>,
    pub start_server: Start,
    pub open_own_server: Open,
}

impl<Start, Open> Relay<Start, Open>
where
    Start: Fn() -> std::io::Result<Child>,
    Open: Fn() -> Result<Server, String>,
{
    pub fn run<Input: BufRead>(self, open_input: impl FnOnce() -> Input + Send + 'static, output: impl Write) -> Result<(), String> {
        let (events, arriving) = mpsc::channel();
        let from_agent = events.clone();
        let links = Links { relay: self, events, opened: 0, losses: VecDeque::new() };
        let mut conversation = Conversation { links, output, server: None, memory: SessionMemory::default(), open: OpenWork::default() };
        conversation.join_a_server()?;
        std::thread::Builder::new()
            .name("mcp-from-agent".into())
            .spawn(move || {
                for line in open_input().lines() {
                    let Ok(line) = line else { break };
                    if from_agent.send(Event::FromAgent(line)).is_err() {
                        return;
                    }
                }
                tell(&from_agent, Event::AgentLeft);
            })
            .map_err(|e| e.to_string())?;
        conversation.carry_on(&arriving)
    }
}

fn next_whole_line(from: &mut impl BufRead) -> Option<String> {
    let mut line = String::new();
    from.read_line(&mut line).ok()?;
    line.ends_with('\n').then(|| line.trim_end().to_string())
}

fn tell(events: &mpsc::Sender<Event>, event: Event) {
    #[expect(clippy::let_underscore_must_use, reason = "nobody listens once the conversation is over")]
    let _ = events.send(event);
}

struct Link {
    number: u64,
    stream: UnixStream,
}

struct Links<Start, Open> {
    relay: Relay<Start, Open>,
    events: mpsc::Sender<Event>,
    opened: u64,
    losses: VecDeque<Instant>,
}

impl<Start, Open> Links<Start, Open>
where
    Start: Fn() -> std::io::Result<Child>,
    Open: Fn() -> Result<Server, String>,
{
    fn lost_one(&mut self) {
        self.losses.push_back(Instant::now());
        self.losses.retain(|lost| lost.elapsed() < LOSSES_COUNT_FOR);
    }

    fn join_any(&mut self, memory: &SessionMemory) -> Result<Link, String> {
        if self.losses.len() < LOSSES_BEFORE_SERVING_ITSELF {
            for _ in 0..TRIES_PER_LOSS {
                let Ok(stream) = self.reach_the_shared_server() else { break };
                match self.introduce(stream, memory) {
                    Ok(link) => return Ok(link),
                    Err(NoLink::Refused(why)) => return Err(why),
                    Err(NoLink::Unreachable) => {}
                }
            }
        }
        self.open_its_own(memory)
    }

    fn reach_the_shared_server(&self) -> std::io::Result<UnixStream> {
        if let Ok(stream) = self.relay.place.connect() {
            return Ok(stream);
        }
        let give_up = Instant::now() + A_SERVER_LISTENS_WITHIN;
        let mut started = (self.relay.start_server)()?;
        loop {
            match self.relay.place.connect() {
                Ok(stream) => {
                    std::thread::Builder::new().name("mcp-server-exit".into()).spawn(move || started.wait())?;
                    return Ok(stream);
                }
                Err(e) if Instant::now() >= give_up => return Err(e),
                Err(_) => std::thread::sleep(LOOK_AGAIN_AFTER),
            }
            if let Some(ended) = started.try_wait()? {
                if !ended.success() {
                    return Err(std::io::Error::other("the shared server could not start"));
                }
                started = (self.relay.start_server)()?;
            }
        }
    }

    fn open_its_own(&mut self, memory: &SessionMemory) -> Result<Link, String> {
        let server = (self.relay.open_own_server)()?;
        server.start_pump();
        let (here, there) = UnixStream::pair().map_err(|e| e.to_string())?;
        let chat = server.config().chat.clone();
        let chat_now: ChatNow = Arc::new(move || chat.clone());
        std::thread::Builder::new()
            .name("mcp-own-server".into())
            .spawn(move || attend(&server, &there, &chat_now))
            .map_err(|e| e.to_string())?;
        self.introduce(here, memory).map_err(|e| match e {
            NoLink::Refused(why) => why,
            NoLink::Unreachable => "the server stopped as it started".into(),
        })
    }

    fn introduce(&mut self, stream: UnixStream, memory: &SessionMemory) -> Result<Link, NoLink> {
        let terms = SessionTerms { allow_write: self.relay.allow_write, client_key: self.relay.client_key.clone(), memory: memory.clone() };
        let gone = |_| NoLink::Unreachable;
        let terms = serde_json::to_string(&terms).expect("session terms are plain data");
        writeln!(&stream, "{terms}").map_err(gone)?;
        let mut answers = BufReader::new(stream.try_clone().map_err(gone)?);
        let mut first = String::new();
        answers.read_line(&mut first).map_err(gone)?;
        match serde_json::from_str(&first).ok().as_ref().and_then(ToRelay::in_message) {
            Some(ToRelay::Ready) => {}
            Some(ToRelay::Refused(why)) => return Err(NoLink::Refused(why)),
            _ => return Err(NoLink::Unreachable),
        }
        self.opened += 1;
        let number = self.opened;
        let events = self.events.clone();
        std::thread::Builder::new()
            .name("mcp-from-server".into())
            .spawn(move || {
                while let Some(line) = next_whole_line(&mut answers) {
                    tell(&events, Event::FromServer { link: number, line });
                }
                tell(&events, Event::ServerLeft { link: number });
            })
            .map_err(gone)?;
        Ok(Link { number, stream })
    }
}

#[derive(Default)]
struct OpenWork {
    initialize: Option<Value>,
    unanswered: Vec<Unanswered>,
    resources_followed: BTreeSet<String>,
    listening: BTreeMap<String, Listening>,
    repeated: u64,
    answers_to_drop: BTreeSet<String>,
    agent_left: bool,
}

struct Unanswered {
    request: Value,
    repeated: bool,
}

enum GivenUp {
    OutcomeUnknown(Value),
    StoppedTheServerTwice(Value),
}

struct Listening {
    request: Value,
    acknowledged: bool,
}

impl OpenWork {
    fn asked(&mut self, message: &Value) {
        let method = message["method"].as_str().unwrap_or_default();
        if method == "notifications/cancelled" {
            let cancelled = &message["params"]["requestId"];
            self.unanswered.retain(|u| u.request["id"] != *cancelled);
            self.listening.remove(&cancelled.to_string());
            return;
        }
        let Some(id) = message.get("id").filter(|_| !method.starts_with("notifications/")) else { return };
        let resource = || message["params"]["uri"].as_str().unwrap_or_default().to_string();
        match method {
            "subscriptions/listen" => {
                self.listening.insert(id.to_string(), Listening { request: message.clone(), acknowledged: false });
                return;
            }
            "initialize" => self.initialize = Some(message.clone()),
            "resources/subscribe" => {
                self.resources_followed.insert(resource());
            }
            "resources/unsubscribe" => {
                self.resources_followed.remove(&resource());
            }
            _ => {}
        }
        self.unanswered.push(Unanswered { request: message.clone(), repeated: false });
    }

    fn is_for_the_agent(&mut self, message: &Value) -> bool {
        if message["method"] == "notifications/subscriptions/acknowledged" {
            let id = message["params"]["_meta"][META_SUBSCRIPTION].to_string();
            return self.listening.get_mut(&id).is_none_or(|l| !std::mem::replace(&mut l.acknowledged, true));
        }
        if let Some(id) = message.get("id").filter(|_| message.get("method").is_none()) {
            self.unanswered.retain(|u| u.request["id"] != *id);
            self.listening.remove(&id.to_string());
            return !self.answers_to_drop.remove(&id.to_string());
        }
        true
    }

    fn again(&mut self, mut message: Value) -> Value {
        self.repeated += 1;
        message["jsonrpc"] = "2.0".into();
        message["id"] = format!("quire-relay-{}", self.repeated).into();
        self.answers_to_drop.insert(message["id"].to_string());
        message
    }

    fn repeats_after_a_loss(&mut self) -> Vec<Value> {
        let mut send = Vec::new();
        self.answers_to_drop.clear();
        if let Some(initialize) = self.initialize.clone() {
            let answered = !self.unanswered.iter().any(|u| u.request["id"] == initialize["id"]);
            send.push(if answered { self.again(initialize) } else { initialize });
        }
        for uri in self.resources_followed.clone() {
            let waiting = self
                .unanswered
                .iter()
                .map(|u| &u.request)
                .any(|m| m["method"] == "resources/subscribe" && m["params"]["uri"] == uri.as_str());
            if !waiting {
                send.push(self.again(json!({ "method": "resources/subscribe", "params": { "uri": uri } })));
            }
        }
        send.extend(self.listening.values().map(|l| l.request.clone()));
        send.extend(self.unanswered.iter().map(|u| &u.request).filter(|m| m["method"] != "initialize").cloned());
        send
    }

    fn give_up_what_cannot_be_repeated(&mut self) -> Vec<GivenUp> {
        let tools = ToolRegistry::standard();
        let changes = |m: &Value| {
            let tool = m["params"]["name"].as_str().filter(|_| m["method"] == "tools/call");
            tool.and_then(|name| tools.get(name)).is_some_and(|t| matches!(t.spec().access, Access::Write | Access::Network))
        };
        let mut given_up = Vec::new();
        for asked in std::mem::take(&mut self.unanswered) {
            if changes(&asked.request) {
                given_up.push(GivenUp::OutcomeUnknown(asked.request));
            } else if asked.repeated {
                given_up.push(GivenUp::StoppedTheServerTwice(asked.request));
            } else {
                self.unanswered.push(Unanswered { repeated: true, ..asked });
            }
        }
        given_up
    }

    fn answer_to(&self, given_up: GivenUp) -> Value {
        let (request, code, why) = match given_up {
            GivenUp::OutcomeUnknown(request) => (request, "outcome_unknown", OUTCOME_UNKNOWN),
            GivenUp::StoppedTheServerTwice(request) => (request, "server_stopped", GAVE_UP),
        };
        let mut answer = json!({ "jsonrpc": "2.0", "id": request["id"] });
        if request["method"] == "tools/call" {
            answer["result"] = tool_result(&self.era_of(&request), ToolOutput::error(code, why));
        } else {
            answer["error"] = protocol::error(protocol::code::INTERNAL, why);
        }
        answer
    }

    const fn is_over(&self) -> bool {
        self.agent_left && self.unanswered.is_empty()
    }

    fn era_of(&self, message: &Value) -> Era {
        let agreed = || self.initialize.as_ref().and_then(|m| m["params"]["protocolVersion"].as_str()).filter(|v| LEGACY.contains(v));
        requested_version(&message["params"])
            .and_then(|v| era_for(v).ok())
            .unwrap_or_else(|| Era::Legacy(agreed().unwrap_or(LEGACY[0]).to_string()))
    }
}

struct Conversation<Start, Open, Output> {
    links: Links<Start, Open>,
    output: Output,
    server: Option<Link>,
    memory: SessionMemory,
    open: OpenWork,
}

impl<Start, Open, Output: Write> Conversation<Start, Open, Output>
where
    Start: Fn() -> std::io::Result<Child>,
    Open: Fn() -> Result<Server, String>,
{
    fn join_a_server(&mut self) -> Result<(), String> {
        self.server = Some(self.links.join_any(&self.memory)?);
        Ok(())
    }

    fn carry_on(mut self, arriving: &mpsc::Receiver<Event>) -> Result<(), String> {
        for event in arriving {
            match event {
                Event::FromAgent(line) => {
                    if let Ok(message) = serde_json::from_str(&line) {
                        self.open.asked(&message);
                    }
                    self.tell_server(&line);
                }
                Event::AgentLeft => {
                    self.open.agent_left = true;
                    self.no_more_to_server();
                }
                Event::FromServer { link, line } if self.is_current(link) => self.hear_server(&line)?,
                Event::ServerLeft { link } if self.is_current(link) => {
                    if !self.open.is_over() {
                        self.answer_what_cannot_be_repeated()?;
                    }
                    if self.open.is_over() {
                        return Ok(());
                    }
                    self.recover()?;
                }
                Event::FromServer { .. } | Event::ServerLeft { .. } => {}
            }
        }
        Ok(())
    }

    fn is_current(&self, link: u64) -> bool {
        self.server.as_ref().is_some_and(|s| s.number == link)
    }

    fn hear_server(&mut self, line: &str) -> Result<(), String> {
        let Ok(message) = serde_json::from_str::<Value>(line) else { return Ok(()) };
        if let Some(ToRelay::Remember(memory)) = ToRelay::in_message(&message) {
            self.memory = memory;
            return Ok(());
        }
        if self.open.is_for_the_agent(&message) { self.tell_agent(line) } else { Ok(()) }
    }

    fn tell_agent(&mut self, line: &str) -> Result<(), String> {
        writeln!(self.output, "{line}").and_then(|()| self.output.flush()).map_err(|e| e.to_string())
    }

    fn tell_server(&self, line: &str) {
        let Some(server) = &self.server else { return };
        #[expect(clippy::let_underscore_must_use, reason = "a server that left is noticed by its reader, which repeats what it missed")]
        let _ = (&server.stream).write_all(format!("{line}\n").as_bytes());
    }

    fn no_more_to_server(&self) {
        let Some(server) = &self.server else { return };
        #[expect(clippy::let_underscore_must_use, reason = "a server that left needs no goodbye")]
        let _ = server.stream.shutdown(Shutdown::Write);
    }

    fn answer_what_cannot_be_repeated(&mut self) -> Result<(), String> {
        for given_up in self.open.give_up_what_cannot_be_repeated() {
            let answer = self.open.answer_to(given_up);
            self.tell_agent(&answer.to_string())?;
        }
        Ok(())
    }

    fn recover(&mut self) -> Result<(), String> {
        self.links.lost_one();
        self.join_a_server()?;
        for message in self.open.repeats_after_a_loss() {
            self.tell_server(&message.to_string());
        }
        if self.open.agent_left {
            self.no_more_to_server();
        }
        Ok(())
    }
}
