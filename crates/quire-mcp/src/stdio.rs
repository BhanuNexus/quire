// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};

use quire_app::intel::chat::CancelFlag;
use serde_json::{Value, json};

use crate::protocol::code;
use crate::server::{Conn, Reply, Server};
use crate::subs::Sink;

const WORKERS: usize = 2;

struct Job {
    msg: Value,
    id: Value,
    conn: Conn,
    cancel: CancelFlag,
}

pub fn serve(server: &Server, conn: Conn, input: impl BufRead, output: impl Write + Send) -> std::io::Result<()> {
    serve_with(server, conn, input, output, &|_| {})
}

#[cfg(unix)]
pub(crate) fn serve_a_relay(server: &Server, conn: Conn, input: impl BufRead, output: impl Write + Send) -> std::io::Result<()> {
    use crate::shared::ToRelay;
    let conn_id = conn.id;
    let last_sent = Mutex::new(Value::Null);
    serve_with(server, conn, input, output, &|to_relay| {
        let mut last_sent = last_sent.lock().unwrap_or_else(PoisonError::into_inner);
        let now = ToRelay::Remember(server.memory_of(conn_id)).message();
        if *last_sent != now {
            last_sent.clone_from(&now);
            send_unless_closed(to_relay, now);
        }
    })
}

type BeforeAnAnswer<'a> = &'a (dyn Fn(&mpsc::Sender<Value>) + Sync);

fn serve_with(
    server: &Server,
    conn: Conn,
    input: impl BufRead,
    output: impl Write + Send,
    before_an_answer: BeforeAnAnswer<'_>,
) -> std::io::Result<()> {
    let (out_tx, out_rx) = mpsc::channel::<Value>();
    let (job_tx, job_rx) = mpsc::channel::<Job>();
    let job_rx = Arc::new(Mutex::new(job_rx));
    let in_flight: Arc<Mutex<HashMap<String, CancelFlag>>> = Arc::default();
    let mut conn = conn;
    let conn_id = conn.id;
    let mut write_err = None;
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || -> std::io::Result<()> {
            let mut output = output;
            for v in out_rx {
                writeln!(output, "{v}")?;
                output.flush()?;
            }
            Ok(())
        });
        for _ in 0..WORKERS {
            let rx = Arc::clone(&job_rx);
            let tx = out_tx.clone();
            let flights = Arc::clone(&in_flight);
            let server = server.clone();
            scope.spawn(move || {
                loop {
                    let job = { rx.lock().unwrap_or_else(PoisonError::into_inner).recv() };
                    let Ok(job) = job else { break };
                    let reply = server.handle(&job.msg, &job.conn, &job.cancel);
                    flights.lock().unwrap_or_else(PoisonError::into_inner).remove(&job.id.to_string());
                    if job.cancel.is_cancelled() {
                        continue;
                    }
                    if let Reply::Response(v) = reply {
                        before_an_answer(&tx);
                        send_unless_closed(&tx, v);
                    }
                }
            });
        }
        let sink: Sink = {
            let tx = Mutex::new(out_tx.clone());
            Arc::new(move |v| {
                send_unless_closed(&tx.lock().unwrap_or_else(PoisonError::into_inner), v);
            })
        };
        for line in input.lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            let msg = match serde_json::from_str::<Value>(&line) {
                Ok(m) => m,
                Err(e) => {
                    send_unless_closed(
                        &out_tx,
                        json!({ "jsonrpc": "2.0", "id": null, "error": { "code": code::PARSE_ERROR, "message": e.to_string() } }),
                    );
                    continue;
                }
            };
            let method = msg.get("method").and_then(Value::as_str).unwrap_or_default();
            if method == "notifications/cancelled" {
                let rid = msg.pointer("/params/requestId").cloned().unwrap_or(Value::Null);
                if let Some(flag) = in_flight.lock().unwrap_or_else(PoisonError::into_inner).get(&rid.to_string()) {
                    flag.cancel();
                }
                server.cancel_listen(conn_id, &rid);
                continue;
            }
            let id = msg.get("id").cloned();
            if changes_connection_state(method) {
                match server.handle(&msg, &conn, &CancelFlag::new()) {
                    Reply::Initialized { response, version, client, caps } => {
                        conn.legacy = Some(version);
                        conn.client = client;
                        conn.client_caps = caps;
                        before_an_answer(&out_tx);
                        send_unless_closed(&out_tx, response);
                    }
                    Reply::Listen { id, filter, sees } => {
                        server.listen(conn_id, id, &filter, Arc::clone(&sink), sees);
                    }
                    Reply::Subscribe { response, uri, subscribe, sees } => {
                        server.subscribe_legacy(conn_id, &uri, subscribe, Arc::clone(&sink), sees);
                        send_unless_closed(&out_tx, response);
                    }
                    Reply::Response(v) => {
                        send_unless_closed(&out_tx, v);
                    }
                    Reply::None => {}
                }
                continue;
            }
            let Some(id) = id else { continue };
            let cancel = CancelFlag::new();
            in_flight.lock().unwrap_or_else(PoisonError::into_inner).insert(id.to_string(), cancel.clone());
            send_unless_closed(&job_tx, Job { msg, id, conn: conn.clone(), cancel });
        }
        drop(job_tx);
        drop(sink);
        wait_until_workers_finish(&job_rx);
        server.close_conn(conn_id);
        drop(out_tx);
        if let Ok(Err(e)) = writer.join() {
            write_err = Some(e);
        }
    });
    write_err.map_or(Ok(()), Err)
}

fn changes_connection_state(method: &str) -> bool {
    method == "initialize" || method == "subscriptions/listen" || (method.starts_with("resources/") && method.ends_with("subscribe"))
}

fn send_unless_closed<T>(to: &mpsc::Sender<T>, message: T) {
    #[expect(clippy::let_underscore_must_use, reason = "the receiver is gone only when the connection closed; nothing to tell")]
    let _ = to.send(message);
}

fn wait_until_workers_finish<T>(held_by_each_worker: &Arc<T>) {
    while Arc::strong_count(held_by_each_worker) > 1 {
        std::thread::yield_now();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}
