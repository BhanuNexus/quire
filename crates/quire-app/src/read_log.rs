// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::time::{Duration, Instant};

use quire_agent::LedgerEntry;
use quire_base::dates;
use quire_vault::NotePath;

use crate::agent_state::Bg;
use crate::workspace::Workspace;

pub const DAYS_KEPT: i64 = 30;
const DAY_MS: i64 = 86_400_000;
const LOOK_FOR_RESULT_EVERY: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct ReadLogNotice {
    agents_have_read: Bg<bool>,
    due: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteRead {
    pub agent: String,
    pub note: NotePath,
    pub day: String,
    pub last_at: i64,
    pub times: usize,
}

pub fn start_of_log() -> i64 {
    quire_base::time::now_ms() - DAYS_KEPT * DAY_MS
}

pub fn reads_by_day(newest_first: &[LedgerEntry]) -> Vec<NoteRead> {
    let mut reads: Vec<NoteRead> = Vec::new();
    let mut seen: HashMap<(String, NotePath, String), usize> = HashMap::new();
    for entry in newest_first {
        let Some(note) = entry.path.clone() else { continue };
        let day = dates::fmt_local_ms(entry.at, "%Y-%m-%d").unwrap_or_default();
        let agent = entry.actor.label.clone();
        let place = *seen.entry((agent.clone(), note.clone(), day.clone())).or_insert(reads.len());
        match reads.get_mut(place) {
            Some(read) => read.times += 1,
            None => reads.push(NoteRead { agent, note, day, last_at: entry.at, times: 1 }),
        }
    }
    reads
}

impl Workspace {
    pub const fn read_log_notice_is_due(&self) -> bool {
        self.features.read_log_notice.due
    }

    pub fn dismiss_read_log_notice(&mut self) {
        self.features.read_log_notice.due = false;
        self.settings.trust.read_log_notice_seen = true;
        self.save_settings();
    }

    pub fn load_read_log(&self, into: &mut Bg<Vec<NoteRead>>) {
        let Some(agent) = self.agent_store().cloned() else { return };
        into.start(move || {
            let mut reads = agent.read_log(start_of_log());
            reads.reverse();
            reads_by_day(&reads)
        });
    }
}

pub(crate) fn vault_opened(ws: &mut Workspace) {
    ws.features.read_log_notice = ReadLogNotice::default();
    if ws.settings.trust.read_log_notice_seen {
        return;
    }
    let Some(agent) = ws.agent_store().cloned() else { return };
    ws.features.read_log_notice.agents_have_read.start(move || agent.device_state().read_log && !agent.read_log(start_of_log()).is_empty());
}

pub(crate) fn tick(ws: &mut Workspace) -> bool {
    let Some(agents_have_read) = ws.features.read_log_notice.agents_have_read.poll() else { return false };
    ws.features.read_log_notice.due = agents_have_read;
    agents_have_read
}

pub(crate) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    ws.features.read_log_notice.agents_have_read.busy().then(|| Instant::now() + LOOK_FOR_RESULT_EVERY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;
    use quire_agent::{Actor, Op, Via};
    use quire_vault::Vault;

    fn wait_for<T: Send + 'static>(background: &mut Bg<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(result) = background.poll() {
                return result;
            }
            assert!(Instant::now() < deadline, "no result");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_note_an_agent_read_is_listed_and_announced_until_erased() {
        let mut ws = Workspace::new(Settings::default());
        ws.attach_vault(Vault::in_memory(&[("A.md", "# A\n")]));
        let agent = ws.agent_store().unwrap().clone();
        let reader = Actor::agent("mcp:reader", "Reader", Via::McpStdio, &agent.device().id);
        agent.gave(&reader, &"A.md".into(), "# A\n");

        let mut loading = Bg::default();
        ws.load_read_log(&mut loading);
        let rows = wait_for(&mut loading);
        assert_eq!(rows.iter().map(|row| (row.agent.as_str(), row.note.as_str())).collect::<Vec<_>>(), [("Reader", "A.md")]);
        vault_opened(&mut ws);
        assert!(wait_for(&mut ws.features.read_log_notice.agents_have_read));

        ws.erase_read_log().unwrap();
        vault_opened(&mut ws);
        assert!(!wait_for(&mut ws.features.read_log_notice.agents_have_read));
    }

    #[test]
    fn reads_of_one_note_on_one_day_are_one_row() {
        let noon = 1_790_000_000_000;
        let read = |agent: &str, note: &str, at: i64| {
            LedgerEntry::new(Actor::agent("mcp:x", agent, Via::McpStdio, "device"), Op::Read, at).path(&note.into())
        };
        let log = [
            read("Claude", "A.md", noon + 2),
            read("Codex", "A.md", noon + 1),
            read("Claude", "A.md", noon),
            read("Claude", "A.md", noon - 3 * DAY_MS),
        ];
        let rows = reads_by_day(&log);
        let counted: Vec<(&str, usize)> = rows.iter().map(|row| (row.agent.as_str(), row.times)).collect();
        assert_eq!(counted, [("Claude", 2), ("Codex", 1), ("Claude", 1)]);
        assert_eq!(rows[0].last_at, noon + 2);
    }
}
