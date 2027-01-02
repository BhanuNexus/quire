// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{BufRead, BufReader, BufWriter, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use quire_app::intel::chat::ChatModel;

use super::meeting::MeetingPoint;
use super::{SessionTerms, ToRelay};
use crate::server::{Conn, LocalSession, Server};

const TERMS_ARRIVE_WITHIN: Duration = Duration::from_secs(10);
const PAUSE_AFTER_A_FAILED_ACCEPT: Duration = Duration::from_millis(100);

pub(super) type ChatNow = Arc<dyn Fn() -> Option<Arc<dyn ChatModel>> + Send + Sync>;

pub fn host(
    place: &MeetingPoint,
    open: impl FnOnce() -> Result<Server, String>,
    chat_now: impl Fn() -> Option<Arc<dyn ChatModel>> + Send + Sync + 'static,
    leave_when_empty_for: Duration,
) -> Result<(), String> {
    let Some(occupied) = place.occupy().map_err(|e| e.to_string())? else { return Ok(()) };
    let server = Arc::new(open()?);
    server.start_pump();
    let present = Arc::new(Attendance::default());
    let listener = occupied.listener.try_clone().map_err(|e| e.to_string())?;
    let chat_now: ChatNow = Arc::new(chat_now);
    let (while_open, counted) = (Arc::downgrade(&server), Arc::clone(&present));
    std::thread::Builder::new()
        .name("mcp-accept".into())
        .spawn(move || {
            for arrival in listener.incoming() {
                let Ok(stream) = arrival else {
                    std::thread::sleep(PAUSE_AFTER_A_FAILED_ACCEPT);
                    continue;
                };
                let Some(server) = while_open.upgrade() else { return };
                let here = Attendance::arrive(&counted);
                let chat_now = Arc::clone(&chat_now);
                let attending = std::thread::Builder::new().name("mcp-session".into()).spawn(move || {
                    let _here = here;
                    attend(&server, &stream, &chat_now)
                });
                drop(attending);
            }
        })
        .map_err(|e| e.to_string())?;
    present.wait_until_empty_for(leave_when_empty_for);
    drop(occupied);
    drop(server);
    Ok(())
}

pub(super) fn attend(server: &Server, stream: &UnixStream, chat_now: &ChatNow) -> std::io::Result<()> {
    let mut input = BufReader::new(stream);
    let mut output = BufWriter::new(stream);
    stream.set_read_timeout(Some(TERMS_ARRIVE_WITHIN))?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    let terms: SessionTerms = serde_json::from_str(&line)?;
    stream.set_read_timeout(None)?;
    let mut session = LocalSession { allow_write: terms.allow_write, client_key: terms.client_key, chat: None };
    if let Some(why) = server.refusal_for(&session) {
        writeln!(output, "{}", ToRelay::Refused(why).message())?;
        return output.flush();
    }
    session.chat = chat_now();
    let conn = Conn::local(server.new_conn(), session);
    server.carry_on_from(conn.id, terms.memory);
    writeln!(output, "{}", ToRelay::Ready.message())?;
    output.flush()?;
    crate::stdio::serve_a_relay(server, conn, input, output)
}

#[derive(Default)]
struct Attendance {
    sessions: Mutex<usize>,
    changed: Condvar,
}

struct Here(Arc<Attendance>);

impl Attendance {
    fn arrive(all: &Arc<Self>) -> Here {
        *all.sessions.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        all.changed.notify_all();
        Here(Arc::clone(all))
    }

    fn wait_until_empty_for(&self, long_enough: Duration) {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            sessions = self.changed.wait_while(sessions, |n| *n > 0).unwrap_or_else(PoisonError::into_inner);
            let (after, waited) =
                self.changed.wait_timeout_while(sessions, long_enough, |n| *n == 0).unwrap_or_else(PoisonError::into_inner);
            if waited.timed_out() {
                return;
            }
            sessions = after;
        }
    }
}

impl Drop for Here {
    fn drop(&mut self) {
        *self.0.sessions.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        self.0.changed.notify_all();
    }
}
