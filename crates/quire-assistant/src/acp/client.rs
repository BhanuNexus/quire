// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quire_app::intel::chat::CancelFlag;
use serde_json::{Value, json};

use super::{AcpAgent, AcpEvent, AcpHost, PermissionOption, PermissionRequest};

pub const PROTOCOL_VERSION: u64 = 1;

type Writer = Box<dyn Write + Send>;

pub struct AcpClient {
    writer: Arc<Mutex<Writer>>,
    incoming: Receiver<Value>,
    next_id: u64,
    child: Option<Child>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    session: Option<String>,
    pub agent_info: Value,
}

impl Drop for AcpClient {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

const SETUP_TIMEOUT: Duration = Duration::from_mins(1);

impl AcpClient {
    pub fn spawn(agent: &AcpAgent, cwd: &Path) -> Result<Self, String> {
        #[expect(clippy::disallowed_methods, reason = "starts the ACP agent the person set up in settings, in the vault folder")]
        let mut child = Command::new(&agent.command)
            .args(&agent.args)
            .envs(agent.env.iter().map(|(k, v)| (k, v)))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("couldn't start {}: {e}", agent.command))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
        if let Some(err) = child.stderr.take() {
            let tail = Arc::clone(&tail);
            std::thread::Builder::new()
                .name("quire-acp-stderr".into())
                .spawn(move || {
                    for line in BufReader::new(err).lines() {
                        let Ok(line) = line else { break };
                        let mut t = tail.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        t.push_back(line.chars().take(300).collect());
                        while t.len() > 5 {
                            t.pop_front();
                        }
                    }
                })
                .expect("the system starts a thread");
        }
        let mut c = Self::with_io(stdout, stdin);
        c.child = Some(child);
        c.stderr = tail;
        Ok(c)
    }

    pub fn with_io(reader: impl Read + Send + 'static, writer: impl Write + Send + 'static) -> Self {
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("quire-acp-read".into())
            .spawn(move || {
                for line in BufReader::new(reader).lines() {
                    let Ok(line) = line else { break };
                    if let Ok(v) = serde_json::from_str::<Value>(line.trim())
                        && v.get("jsonrpc").is_some()
                        && tx.send(v).is_err()
                    {
                        break;
                    }
                }
            })
            .expect("the system starts a thread");
        Self {
            writer: Arc::new(Mutex::new(Box::new(writer))),
            incoming: rx,
            next_id: 1,
            child: None,
            stderr: Arc::default(),
            session: None,
            agent_info: Value::Null,
        }
    }

    fn send(&self, v: &Value) -> Result<(), String> {
        let mut w = self.writer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        writeln!(w, "{v}").and_then(|()| w.flush()).map_err(|e| format!("the agent stopped: {e}"))
    }

    fn ended(&self) -> String {
        let tail = self.stderr.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().cloned().collect::<Vec<_>>().join(" ");
        if tail.is_empty() { "the agent stopped".into() } else { format!("the agent stopped: {tail}") }
    }

    fn request(
        &mut self,
        method: &str,
        params: &Value,
        host: &mut dyn AcpHost,
        cancel: &CancelFlag,
        timeout: Option<Duration>,
    ) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        let started = Instant::now();
        let mut cancel_sent = false;
        loop {
            if cancel.is_cancelled() && !cancel_sent {
                if let Some(s) = &self.session {
                    let _ = self.send(&json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": s } }));
                }
                cancel_sent = true;
            }
            if timeout.is_some_and(|t| started.elapsed() > t) {
                return Err(format!("the agent didn't answer {method} in time"));
            }
            let msg = match self.incoming.recv_timeout(Duration::from_millis(100)) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(self.ended()),
            };
            let is_response = msg.get("method").is_none();
            if is_response {
                if msg["id"].as_u64() == Some(id) {
                    if let Some(e) = msg.get("error") {
                        return Err(format!("the agent said: {}", e["message"].as_str().unwrap_or("an error")));
                    }
                    return Ok(msg["result"].clone());
                }
                continue;
            }
            self.serve(&msg, host, cancel)?;
        }
    }

    fn serve(&self, msg: &Value, host: &mut dyn AcpHost, cancel: &CancelFlag) -> Result<(), String> {
        let method = msg["method"].as_str().unwrap_or_default();
        let p = &msg["params"];
        let id = msg.get("id").cloned();
        let reply = |r: Result<Value, String>| -> Result<(), String> {
            let Some(id) = id.clone() else { return Ok(()) };
            let m = match r {
                Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
                Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e } }),
            };
            self.send(&m)
        };
        match method {
            "session/update" => {
                let u = &p["update"];
                let text = |v: &Value| v["content"]["text"].as_str().map_or_default(str::to_string);
                match u["sessionUpdate"].as_str().unwrap_or_default() {
                    "agent_message_chunk" => host.event(AcpEvent::Text(text(u))),
                    "agent_thought_chunk" => host.event(AcpEvent::Thought(text(u))),
                    "tool_call" => host.event(AcpEvent::ToolCall {
                        id: u["toolCallId"].as_str().unwrap_or_default().into(),
                        title: u["title"].as_str().unwrap_or_default().into(),
                        kind: u["kind"].as_str().unwrap_or("other").into(),
                        status: u["status"].as_str().unwrap_or("pending").into(),
                    }),
                    "tool_call_update" => host.event(AcpEvent::ToolUpdate {
                        id: u["toolCallId"].as_str().unwrap_or_default().into(),
                        status: u["status"].as_str().unwrap_or_default().into(),
                        detail: content_text(&u["content"]),
                    }),
                    "plan" => host.event(AcpEvent::Plan(
                        u["entries"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|e| {
                                (
                                    e["content"].as_str().unwrap_or_default().to_string(),
                                    e["status"].as_str().unwrap_or_default().to_string(),
                                )
                            })
                            .collect(),
                    )),
                    _ => {}
                }
                Ok(())
            }
            "fs/read_text_file" => reply(
                host.read_text_file(p["path"].as_str().unwrap_or_default(), p["line"].as_u64(), p["limit"].as_u64())
                    .map(|c| json!({ "content": c })),
            ),
            "fs/write_text_file" => reply(
                host.write_text_file(p["path"].as_str().unwrap_or_default(), p["content"].as_str().unwrap_or_default())
                    .map(|()| Value::Null),
            ),
            "session/request_permission" => {
                let tc = &p["toolCall"];
                let req = PermissionRequest {
                    title: tc["title"].as_str().unwrap_or("The agent asks for permission").into(),
                    kind: tc["kind"].as_str().unwrap_or("other").into(),
                    detail: content_text(&tc["content"]).chars().take(4000).collect::<String>() + &raw_input(&tc["rawInput"]),
                    options: p["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|o| PermissionOption {
                            id: o["optionId"].as_str().unwrap_or_default().into(),
                            name: o["name"].as_str().unwrap_or_default().into(),
                            kind: o["kind"].as_str().unwrap_or_default().into(),
                        })
                        .collect(),
                };
                let answer = if cancel.is_cancelled() { None } else { host.permission(&req, cancel) };
                let answer = answer.filter(|a| req.offered().iter().any(|o| &o.id == a));
                reply(Ok(match answer {
                    Some(a) => json!({ "outcome": { "outcome": "selected", "optionId": a } }),
                    None => json!({ "outcome": { "outcome": "cancelled" } }),
                }))
            }
            m if m.starts_with("terminal/") => reply(Err("Quire doesn't run commands for agents".into())),
            _ => reply(Err(format!("{method} isn't supported by Quire"))),
        }
    }

    pub fn start_session(&mut self, cwd: &Path, mcp: Option<(&Path, &str)>, host: &mut dyn AcpHost) -> Result<(), String> {
        let cancel = CancelFlag::new();
        let init = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": { "fs": { "readTextFile": true, "writeTextFile": true }, "terminal": false },
            "clientInfo": { "name": "quire", "version": env!("CARGO_PKG_VERSION") },
        });
        self.agent_info = self.request("initialize", &init, host, &cancel, Some(SETUP_TIMEOUT))?;
        let servers: Vec<Value> = mcp.map_or_default(|(cli, key)| {
            vec![json!({ "name": "quire", "command": cli.to_string_lossy(), "args": mcp_args(cwd, key), "env": [] })]
        });
        let r = self.request(
            "session/new",
            &json!({ "cwd": cwd.to_string_lossy(), "mcpServers": servers }),
            host,
            &cancel,
            Some(SETUP_TIMEOUT),
        )?;
        self.session = Some(r["sessionId"].as_str().ok_or("the agent didn't start a session")?.to_string());
        Ok(())
    }

    pub fn prompt(&mut self, text: &str, host: &mut dyn AcpHost, cancel: &CancelFlag) -> Result<String, String> {
        let session = self.session.clone().ok_or("no session")?;
        let r = self.request(
            "session/prompt",
            &json!({ "sessionId": session, "prompt": [{ "type": "text", "text": text }] }),
            host,
            cancel,
            None,
        )?;
        Ok(r["stopReason"].as_str().unwrap_or("end_turn").to_string())
    }
}

pub fn mcp_args(cwd: &Path, key: &str) -> Vec<String> {
    vec!["mcp".into(), cwd.to_string_lossy().into_owned(), "--allow-write".into(), "--client".into(), key.into()]
}

fn content_text(v: &Value) -> String {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|c| match c["type"].as_str() {
            Some("diff") => format!("Change to {}", c["path"].as_str().unwrap_or_default()),
            _ => c["content"]["text"].as_str().or_else(|| c["text"].as_str()).unwrap_or_default().to_string(),
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn raw_input(v: &Value) -> String {
    if v.is_null() {
        return String::new();
    }
    let s = v.get("command").and_then(Value::as_str).map_or_else(|| v.to_string(), str::to_string);
    format!("\n{}", s.chars().take(2000).collect::<String>())
}
