// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::workspace::Workspace;

pub(crate) const EVERY_MS: i64 = 86_400_000;
const OVERDUE_MS: i64 = 2 * EVERY_MS;
pub(crate) const IDLE: Duration = Duration::from_mins(5);
pub(crate) const RETRY: Duration = Duration::from_hours(1);
const LAST_RUN_FILE: &str = "manifest-verify";
const FIRST_SEEN_FILE: &str = "manifest-verify-first-seen";

#[derive(Default)]
pub(crate) struct VerifyState {
    pub(crate) opened: Option<Instant>,
    pub(crate) dir: Option<PathBuf>,
    pub(crate) last_ms: Option<i64>,
    pub(crate) first_ms: Option<i64>,
    running: Option<(JoinHandle<bool>, i64)>,
    retry_at: Option<Instant>,
}

impl VerifyState {
    pub(crate) fn finished(&mut self, read_every_note: bool, started: i64, now: Instant) -> bool {
        if read_every_note {
            self.last_ms = Some(started);
            self.retry_at = None;
        } else {
            self.retry_at = Some(now + RETRY);
        }
        read_every_note
    }
}

fn unless_in_the_future(time_ms: Option<i64>, now_ms: i64) -> Option<i64> {
    time_ms.filter(|t| *t <= now_ms)
}

pub(crate) fn due(last_ms: Option<i64>, first_ms: Option<i64>, now_ms: i64, idle_for: Duration) -> bool {
    let idle = idle_for >= IDLE;
    match unless_in_the_future(last_ms, now_ms) {
        Some(l) => (idle && now_ms - l >= EVERY_MS) || now_ms - l >= OVERDUE_MS,
        None => idle || unless_in_the_future(first_ms, now_ms).is_some_and(|f| now_ms - f >= OVERDUE_MS),
    }
}

pub(crate) fn due_at(last_ms: Option<i64>, first_ms: Option<i64>, now_ms: i64, now: Instant, active: Instant) -> Instant {
    let at = |t: i64, ms: i64| now + Duration::from_millis(u64::try_from(t + ms - now_ms).unwrap_or(0));
    let idle = (active + IDLE).max(now);
    match unless_in_the_future(last_ms, now_ms) {
        Some(l) => at(l, EVERY_MS).max(active + IDLE).min(at(l, OVERDUE_MS)),
        None => unless_in_the_future(first_ms, now_ms).map_or(idle, |f| idle.min(at(f, OVERDUE_MS))),
    }
}

pub(crate) fn last_run(dir: &Path) -> Option<i64> {
    std::fs::read_to_string(dir.join(LAST_RUN_FILE)).ok()?.trim().parse().ok()
}

pub(crate) fn first_seen(dir: &Path, now_ms: i64) -> i64 {
    if let Some(t) = std::fs::read_to_string(dir.join(FIRST_SEEN_FILE)).ok().and_then(|s| s.trim().parse().ok()) {
        return t;
    }
    crate::dropped::cache(quire_base::fs::write_atomic(
        &dir.join(FIRST_SEEN_FILE),
        now_ms.to_string().as_bytes(),
        quire_base::fs::Options::STATE,
    ));
    now_ms
}

pub(crate) fn record(dir: &Path, now_ms: i64) -> std::io::Result<()> {
    quire_base::fs::write_atomic(&dir.join(LAST_RUN_FILE), now_ms.to_string().as_bytes(), quire_base::fs::Options::STATE)
}

pub(crate) fn opened(ws: &mut Workspace, root: &Path) {
    let dir = quire_agent::approval::default_state_dir(root);
    let last_ms = dir.as_deref().and_then(last_run);
    let now_ms = crate::history_ops::now_ms();
    let first_ms = last_ms.is_none().then(|| dir.as_deref().map_or(now_ms, |d| first_seen(d, now_ms)));
    ws.verify = VerifyState { opened: Some(Instant::now()), dir, last_ms, first_ms, running: None, retry_at: None };
}

fn last_active(ws: &Workspace) -> Option<Instant> {
    crate::secure_state::last_activity(ws).into_iter().chain(ws.verify.opened).max()
}

pub(crate) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    ws.manifest()?;
    let now = Instant::now();
    if ws.verify.running.is_some() {
        return Some(now + Duration::from_secs(1));
    }
    let active = last_active(ws)?;
    let at = due_at(ws.verify.last_ms, ws.verify.first_ms, crate::history_ops::now_ms(), now, active);
    Some(ws.verify.retry_at.map_or(at, |r| at.max(r)))
}

pub(crate) fn tick(ws: &mut Workspace, now: Instant) {
    if let Some((handle, started)) = ws.verify.running.take() {
        if !handle.is_finished() {
            ws.verify.running = Some((handle, started));
            return;
        }
        let read_every_note = handle.join().unwrap_or(false);
        if ws.verify.finished(read_every_note, started, now)
            && let Some(dir) = &ws.verify.dir
        {
            crate::dropped::cache(record(dir, started));
        }
    }
    if ws.verify.retry_at.is_some_and(|r| now < r) {
        return;
    }
    let (Some(manifest), Some(active)) = (ws.manifest().cloned(), last_active(ws)) else { return };
    let now_ms = crate::history_ops::now_ms();
    if !due(ws.verify.last_ms, ws.verify.first_ms, now_ms, now.saturating_duration_since(active)) {
        return;
    }
    let handle = std::thread::Builder::new().name("quire-verify".into()).spawn(move || {
        quire_index::background::lower_priority();
        manifest.verify_where(&|p| p.is_markdown()).is_ok()
    });
    match handle {
        Ok(h) => ws.verify.running = Some((h, now_ms)),
        Err(_) => ws.verify.retry_at = Some(now + RETRY),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_795_000_000_000;

    #[test]
    fn a_verify_is_due_once_a_day_when_idle() {
        let idle = IDLE;
        assert!(due(None, None, NOW, idle), "never ran");
        assert!(!due(None, None, NOW, idle.saturating_sub(Duration::from_secs(1))), "not idle long enough");
        assert!(!due(Some(NOW - EVERY_MS + 1), None, NOW, idle), "ran less than a day ago");
        assert!(due(Some(NOW - EVERY_MS), None, NOW, idle), "a day ago");
        assert!(due(Some(NOW + 60_000), None, NOW, idle), "a clock set back");
        assert!(!due(Some(NOW - EVERY_MS), None, NOW, Duration::ZERO), "a day late waits for idle");
        assert!(due(Some(NOW - 2 * EVERY_MS), None, NOW, Duration::ZERO), "two days late: whatever the person does");
        assert!(!due(None, Some(NOW), NOW, Duration::ZERO), "never ran, just seen: when idle");
    }

    #[test]
    fn a_vault_never_verified_counts_two_days_from_when_it_was_first_seen() {
        assert!(!due(None, Some(NOW), NOW, Duration::ZERO), "just seen: waits for idle");
        assert!(due(None, Some(NOW), NOW, IDLE), "idle: at once");
        assert!(!due(None, Some(NOW - 2 * EVERY_MS + 1), NOW, Duration::ZERO));
        assert!(due(None, Some(NOW - 2 * EVERY_MS), NOW, Duration::ZERO), "two days after first seen");
        let busy = Instant::now() + IDLE * 100;
        assert_eq!(due_at(None, Some(NOW - 2 * EVERY_MS + 60_000), NOW, busy, busy), busy + Duration::from_mins(1));
        let dir = tempfile::tempdir().expect("temp");
        assert_eq!(first_seen(dir.path(), NOW), NOW);
        assert_eq!(first_seen(dir.path(), NOW + EVERY_MS), NOW, "the first time stays");
    }

    #[test]
    fn only_a_verify_that_read_the_notes_counts() {
        let now = Instant::now();
        let mut v = VerifyState::default();
        assert!(!v.finished(false, NOW, now));
        assert_eq!((v.last_ms, v.retry_at), (None, Some(now + RETRY)));
        assert!(v.finished(true, NOW, now + RETRY));
        assert_eq!((v.last_ms, v.retry_at), (Some(NOW), None));
    }

    #[test]
    fn the_wake_up_is_the_later_of_a_day_and_idle() {
        let active = Instant::now();
        assert_eq!(due_at(None, None, NOW, active, active), active + IDLE);
        let later = active + IDLE * 2;
        assert_eq!(due_at(None, None, NOW, later, active), later, "due now");
        let hour = Duration::from_hours(1);
        assert_eq!(due_at(Some(NOW - EVERY_MS + 3_600_000), None, NOW, later, active), later + hour);
        let busy = active + IDLE * 100;
        assert_eq!(due_at(Some(NOW - 2 * EVERY_MS + 60_000), None, NOW, busy, busy), busy + Duration::from_mins(1));
    }

    #[test]
    fn the_last_run_is_kept_in_the_state_folder() {
        let dir = tempfile::tempdir().expect("temp");
        assert_eq!(last_run(dir.path()), None);
        record(dir.path(), NOW).expect("write");
        assert_eq!(last_run(dir.path()), Some(NOW));
        std::fs::write(dir.path().join(LAST_RUN_FILE), "junk").expect("write");
        assert_eq!(last_run(dir.path()), None, "unreadable: as never run");
    }
}
