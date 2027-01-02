// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task reminders while Quire runs (`docs/design/0.9.md` §E.2).
//!
//! The schedule is rebuilt from the index when it changes. A reminder that
//! comes due shows in the app (a notice and the Agenda) and, where the
//! system allows, as a desktop notification with "Open" and "Snooze 10
//! min". Snoozes are kept on this device for the session. Reminders missed
//! in the last week while Quire was closed are listed once at start.
//!
//! Kept in `ws.features.tasks.reminders`.

use std::collections::{HashMap, HashSet};

use crossbeam_channel::{Receiver, Sender, unbounded};
use quire_base::dates::{self, DateTime};
use quire_plan::reminders::{self, Reminder};
use quire_vault::NotePath;

use crate::workspace::{NoticeLevel, Workspace};

/// How long "Snooze" waits.
pub const SNOOZE_MINUTES: i64 = 10;

/// A reminder that came due this session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fired {
    pub reminder: Reminder,
    /// When it showed (it may have been snoozed first).
    pub at: DateTime,
}

/// What the person did with a desktop notification.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Reply {
    Open(String),
    Snooze(String),
}

#[derive(Debug)]
pub struct RemindersState {
    pub schedule: Vec<Reminder>,
    version: Option<u64>,
    /// Up to when reminders have been fired.
    checked: Option<DateTime>,
    /// Shown this session, newest last.
    pub fired: Vec<Fired>,
    /// Missed while Quire was closed (listed once at start).
    pub missed: Vec<Reminder>,
    missed_done: bool,
    snoozed: HashMap<String, (DateTime, Reminder)>,
    pub dismissed: HashSet<String>,
    replies: (Sender<Reply>, Receiver<Reply>),
    /// 0.12: reminders of notes in unlocked folders seen this session
    /// (memory only; never in the fired list on disk).
    locked_seen: HashSet<String>,
    /// 0.12: reminders of locked notes already shown this session (fired, or
    /// listed as missed), by note and time only: not the task's words, and
    /// they survive lock and unlock and edits to the task's text. Memory only.
    locked_done: HashSet<String>,
}

impl Default for RemindersState {
    fn default() -> Self {
        Self {
            schedule: Vec::new(),
            version: None,
            checked: None,
            fired: Vec::new(),
            missed: Vec::new(),
            missed_done: false,
            snoozed: HashMap::new(),
            dismissed: HashSet::new(),
            replies: unbounded(),
            locked_seen: HashSet::new(),
            locked_done: HashSet::new(),
        }
    }
}

impl RemindersState {
    /// The next time something is due (a reminder or a snooze ending).
    pub fn next_due(&self, now: DateTime) -> Option<DateTime> {
        let next = reminders::next_after(&self.schedule, now).map(|r| r.at);
        let snooze = self.snoozed.values().map(|(t, _)| *t).filter(|t| *t > now).min();
        next.into_iter().chain(snooze).min()
    }

    /// Reminders shown this session or missed, not yet dismissed, newest first.
    pub fn active(&self) -> Vec<&Reminder> {
        let mut v: Vec<&Reminder> =
            self.fired.iter().map(|f| &f.reminder).chain(&self.missed).filter(|r| !self.dismissed.contains(&r.key())).collect();
        v.sort_by_key(|r| std::cmp::Reverse(r.at));
        v.dedup_by(|a, b| a.key() == b.key());
        v
    }

    /// Reminders count as checked up to `at` (tests: time passes).
    #[cfg(test)]
    pub(crate) const fn checked_for_test(&mut self, at: DateTime) {
        self.checked = Some(at);
    }

    /// Which of `unlocked` (reminders of notes in unlocked folders now) came
    /// due unseen: not seen before this unlock, and not already shown this
    /// session. Remembers them all as seen.
    fn take_new_locked(&mut self, unlocked: &[Reminder], now: DateTime) -> Vec<Reminder> {
        let fresh: Vec<Reminder> = unlocked.iter().filter(|r| !self.locked_seen.contains(&r.key())).cloned().collect();
        let new: Vec<Reminder> = fresh.iter().filter(|r| !self.locked_done.contains(&shown_key(r))).cloned().collect();
        self.locked_seen.extend(fresh.iter().map(Reminder::key));
        let missed: Vec<Reminder> = reminders::missed(&new, now, None).into_iter().cloned().collect();
        // What is listed now is shown; what isn't due yet fires later and is marked then.
        self.locked_done.extend(missed.iter().map(shown_key));
        missed
    }

    pub fn snooze(&mut self, r: &Reminder, now: DateTime) {
        self.dismissed.insert(r.key());
        self.snoozed.insert(r.key(), (dates::plus_seconds_dt(now, 60 * SNOOZE_MINUTES), r.clone()));
    }
}

/// A locked reminder's identity for "already shown": its note and time.
fn shown_key(r: &Reminder) -> String {
    format!("{}\u{1f}{}", r.path, dates::fmt_naive(r.at, "%Y-%m-%d %H:%M"))
}

/// Desktop notifications are off in tests and when `QUIRE_NO_NOTIFICATIONS` is set.
fn desktop_allowed() -> bool {
    !cfg!(test) && std::env::var_os("QUIRE_NO_NOTIFICATIONS").is_none()
}

/// Show a desktop notification on its own thread (the system call can
/// block); the answer comes back on `tx`.
///
/// `locked`: the task is in a locked folder. The system may keep its
/// notifications on disk, so it gets only the note's name (visible on disk
/// anyway), never the task's text.
fn notify_desktop(r: &Reminder, tx: Sender<Reply>, locked: bool) {
    let note = r.path.trim_end_matches(".md").to_string();
    let (key, text) = (r.key(), if locked { "A reminder in a locked note".to_string() } else { r.text.clone() });
    #[expect(clippy::let_underscore_must_use, reason = "the app shows the reminder as a notice too")]
    let _ = std::thread::Builder::new().name("quire-reminder".into()).spawn(move || {
        let mut n = notify_rust::Notification::new();
        n.summary("Quire reminder").body(&format!("{text}\n{note}")).appname("Quire");
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            n.action("open", "Open").action("snooze", "Snooze 10 min");
            if let Ok(handle) = n.show() {
                handle.wait_for_action(|action| match action {
                    "open" | "default" => {
                        crate::dropped::unheard(tx.send(Reply::Open(key.clone())));
                    }
                    "snooze" => {
                        crate::dropped::unheard(tx.send(Reply::Snooze(key.clone())));
                    }
                    _ => {}
                });
            }
        }
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        {
            // Actions need a reply channel these platforms don't give us
            // here; the in-app notice carries Open and Snooze.
            let _ = (n.show(), tx, key);
        }
    });
}

/// Per-frame reminder work; true when something changed.
pub(crate) fn tick(ws: &mut Workspace) -> bool {
    let now = dates::now_local().datetime();
    let mut changed = false;
    let version = ws.index.version();
    let ready = !ws.index.status().busy && version > 0;
    // 0.12: tasks of notes in unlocked folders have reminders too, from the
    // in-memory overlay; they leave the schedule when the folder locks.
    let (_, overlay) = ws.notes_version();
    let key = version.wrapping_mul(0x0001_0000_0001) ^ overlay.rotate_left(32);
    if ws.features.tasks.reminders.version != Some(key) && ready {
        let schedule = ws.with_notes(|ix| {
            let tasks: Vec<(String, quire_markdown::Task)> =
                ix.records().flat_map(|r| r.tasks.iter().map(|t| (r.path.as_str().to_string(), t.clone()))).collect();
            reminders::schedule(tasks.iter().map(|(p, t)| (p.as_str(), t)))
        });
        forget_locked_reminders(ws);
        let in_locked: Vec<Reminder> = schedule.iter().filter(|r| locked(ws, r)).cloned().collect();
        let st = &mut ws.features.tasks.reminders;
        st.schedule = schedule;
        st.version = Some(key);
        // A folder was unlocked: its reminders missed in the last week (while it was
        // locked, or Quire closed) are listed, once a session: never again after a
        // lock and unlock, or an edit to the task's words.
        let missed = st.take_new_locked(&in_locked, now);
        if st.missed_done {
            st.missed.extend(missed);
        }
        if !st.missed_done {
            st.missed_done = true;
            st.missed = reminders::missed(&st.schedule, now, None).into_iter().cloned().collect();
            st.checked = Some(now);
            let n = st.missed.len();
            if n > 0 {
                ws.notify(
                    NoticeLevel::Info,
                    format!("{n} reminder{} came due while Quire was closed (see the Agenda)", if n == 1 { "" } else { "s" }),
                );
            }
        }
        changed = true;
    }
    if !ws.features.tasks.reminders.missed_done {
        return changed;
    }
    // Replies from desktop notifications.
    while let Ok(reply) = ws.features.tasks.reminders.replies.1.try_recv() {
        changed = true;
        let find =
            |ws: &Workspace, key: &str| ws.features.tasks.reminders.fired.iter().map(|f| f.reminder.clone()).find(|r| r.key() == key);
        match reply {
            Reply::Open(key) => {
                if let Some(r) = find(ws, &key) {
                    open_reminder(ws, &r);
                }
            }
            Reply::Snooze(key) => {
                if let Some(r) = find(ws, &key) {
                    ws.features.tasks.reminders.snooze(&r, now);
                }
            }
        }
    }
    let after = ws.features.tasks.reminders.checked.unwrap_or(now);
    if now <= after {
        return changed;
    }
    let root = ws.vault_root().map(std::path::Path::to_path_buf);
    let st = &mut ws.features.tasks.reminders;
    let due = reminders::due_in(&st.schedule, after, now).into_iter().cloned();
    // 0.12: a reminder of a note in an unlocked folder never goes into the
    // fired list on disk (it holds the task's text); `quire-cli remind`
    // can't read such notes, so it never shows one either.
    let (in_locked, plain): (Vec<Reminder>, Vec<Reminder>) =
        due.partition(|r| ws.vault.as_ref().is_some_and(|v| v.locked_folder(&NotePath::new(&r.path)).is_some()));
    // 0.10: `quire-cli remind` may have shown some already (and learns of these).
    let mut due = crate::remind_bg::not_yet_shown(root.as_deref(), plain, now);
    due.extend(in_locked);
    let st = &mut ws.features.tasks.reminders;
    let woke: Vec<String> = st.snoozed.iter().filter(|(_, (t, _))| *t <= now).map(|(k, _)| k.clone()).collect();
    for k in woke {
        if let Some((_, r)) = st.snoozed.remove(&k) {
            st.dismissed.remove(&k);
            due.push(r);
        }
    }
    st.checked = Some(now);
    // Reminders of notes in locked folders fire only while the folder is unlocked.
    due.retain(|r| !locked(ws, r) || ws.in_unlocked_folder(&NotePath::new(&r.path)));
    if due.is_empty() {
        return changed;
    }
    let desktop = ws.settings.tasks.reminders && desktop_allowed();
    for r in due {
        let in_locked = locked(ws, &r);
        if in_locked {
            ws.features.tasks.reminders.locked_done.insert(shown_key(&r));
        }
        ws.features.tasks.reminders.fired.push(Fired { reminder: r.clone(), at: now });
        ws.notify(NoticeLevel::Info, format!("Reminder: {} ({})", r.text, r.path.trim_end_matches(".md")));
        if desktop {
            notify_desktop(&r, ws.features.tasks.reminders.replies.0.clone(), in_locked);
        }
    }
    true
}

/// Whether `r` is a task of a note in a locked folder (unlocked or not).
fn locked(ws: &Workspace, r: &Reminder) -> bool {
    ws.vault().is_some_and(|v| v.locked_folder(&NotePath::new(&r.path)).is_some())
}

/// Reminders of notes in folders that are locked now leave memory: shown,
/// missed and snoozed ones (they hold the task's text).
fn forget_locked_reminders(ws: &mut Workspace) {
    let gone = |ws: &Workspace, r: &Reminder| locked(ws, r) && !ws.in_unlocked_folder(&NotePath::new(&r.path));
    let fired: Vec<bool> = ws.features.tasks.reminders.fired.iter().map(|f| gone(ws, &f.reminder)).collect();
    let missed: Vec<bool> = ws.features.tasks.reminders.missed.iter().map(|r| gone(ws, r)).collect();
    let snoozed: Vec<String> =
        ws.features.tasks.reminders.snoozed.iter().filter(|(_, (_, r))| gone(ws, r)).map(|(k, _)| k.clone()).collect();
    let seen: Vec<String> = ws
        .features
        .tasks
        .reminders
        .locked_seen
        .iter()
        .filter(|k| k.split('\u{1f}').next().is_none_or(|p| !ws.in_unlocked_folder(&NotePath::new(p))))
        .cloned()
        .collect();
    let st = &mut ws.features.tasks.reminders;
    for k in seen {
        st.locked_seen.remove(&k);
    }
    let mut i = 0;
    st.fired.retain(|_| {
        i += 1;
        !fired[i - 1]
    });
    let mut i = 0;
    st.missed.retain(|_| {
        i += 1;
        !missed[i - 1]
    });
    for k in snoozed {
        st.snoozed.remove(&k);
        st.dismissed.remove(&k);
        st.locked_seen.remove(&k);
    }
}

/// Open the note of a reminder at its task.
pub fn open_reminder(ws: &mut Workspace, r: &Reminder) {
    let path = NotePath::new(&r.path);
    if ws.open_note(&path).is_some() {
        ws.jump_to_byte(r.offset);
    }
}

impl Workspace {
    /// Snooze a reminder for ten minutes.
    pub fn snooze_reminder(&mut self, r: &Reminder) {
        let now = dates::now_local().datetime();
        self.features.tasks.reminders.snooze(r, now);
    }

    /// Hide a reminder from the Agenda's list.
    pub fn dismiss_reminder(&mut self, r: &Reminder) {
        self.features.tasks.reminders.dismissed.insert(r.key());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missed_then_due_then_snoozed() {
        let soon = dates::fmt_naive(dates::plus_seconds_dt(dates::now_local().datetime(), 2 * 3600), "%Y-%m-%d %H:%M");
        let past = dates::fmt_naive(dates::plus_seconds_dt(dates::now_local().datetime(), -86_400), "%Y-%m-%d %H:%M");
        let mut w = Workspace::new(crate::Settings::default());
        w.attach_vault(quire_vault::Vault::in_memory(&[(
            "T.md",
            &format!("- [ ] Call Bo ⏰ {past}\n- [ ] Ship ⏰ {soon}\n- [x] Done ⏰ {past}\n"),
        )]));
        w.index().flush();
        assert!(tick(&mut w));
        let st = &w.features.tasks.reminders;
        assert_eq!(st.schedule.len(), 2);
        assert_eq!(st.missed.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["Call Bo"]);
        assert!(w.notices.iter().any(|n| n.text.contains("came due while Quire was closed")));
        // Pretend time passed: everything up to now+2min is due.
        w.features.tasks.reminders.checked = Some(dates::plus_seconds_dt(dates::now_local().datetime(), -120));
        w.features.tasks.reminders.schedule[1].at = dates::plus_seconds_dt(dates::now_local().datetime(), -60);
        assert!(tick(&mut w));
        assert_eq!(w.features.tasks.reminders.fired.len(), 1);
        assert_eq!(w.features.tasks.reminders.active().len(), 2);
        let r = w.features.tasks.reminders.fired[0].reminder.clone();
        w.snooze_reminder(&r);
        assert_eq!(w.features.tasks.reminders.active().len(), 1);
        assert!(w.features.tasks.reminders.next_due(dates::now_local().datetime()).is_some());
    }

    /// 0.12 review M8: a locked note's reminder that was shown is not listed as "came due
    /// while Quire was closed" after its folder locks and unlocks, or after its text is edited.
    #[test]
    fn a_shown_locked_reminder_is_not_announced_again() {
        let at = reminders::parse_at("2026-11-10 09:00").unwrap();
        let now = reminders::parse_at("2026-11-10 12:00").unwrap();
        let r = Reminder { at, path: "Journal/Day.md".into(), offset: 6, text: "call the clinic".into() };
        let mut st = RemindersState::default();
        // Unlocked for the first time: it came due while locked, so it is listed once.
        assert_eq!(st.take_new_locked(std::slice::from_ref(&r), now), vec![r.clone()]);
        // Unlocked again: still seen, nothing new.
        assert_eq!(st.take_new_locked(std::slice::from_ref(&r), now), []);
        // The folder locked: what it kept is dropped (as `forget_locked_reminders` does).
        st.locked_seen.clear();
        assert!(st.take_new_locked(std::slice::from_ref(&r), now).is_empty(), "not announced again after lock and unlock");
        // The task's words changed (another key, same note and time): not again.
        let edited = Reminder { text: "call the clinic at noon".into(), offset: 9, ..r.clone() };
        assert_eq!(st.take_new_locked(&[edited], now), []);
        // A different time is a new reminder.
        let later = Reminder { at: reminders::parse_at("2026-11-10 10:00").unwrap(), ..r };
        assert_eq!(st.take_new_locked(std::slice::from_ref(&later), now), vec![later]);
        // Shown_key holds no words.
        assert!(st.locked_done.iter().all(|k| !k.contains("clinic")));
    }
}
