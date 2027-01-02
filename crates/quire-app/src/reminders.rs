// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{HashMap, HashSet};

use crossbeam_channel::{Receiver, Sender, unbounded};
use quire_base::dates::{self, DateTime};
use quire_plan::reminders::{self, Reminder};
use quire_vault::NotePath;

use crate::workspace::{NoticeLevel, Workspace};

pub const SNOOZE_MINUTES: i64 = 10;
const SPREADS_OVER_BOTH_HALVES: u64 = 0x0001_0000_0001;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fired {
    pub reminder: Reminder,
    pub at: DateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Reply {
    Open(String),
    Snooze(String),
}

#[derive(Debug)]
pub struct RemindersState {
    pub schedule: Vec<Reminder>,
    schedule_version: Option<u64>,
    checked: Option<DateTime>,
    pub fired: Vec<Fired>,
    pub missed: Vec<Reminder>,
    missed_listed: bool,
    snoozed: HashMap<String, (DateTime, Reminder)>,
    pub dismissed: HashSet<String>,
    replies: (Sender<Reply>, Receiver<Reply>),
    locked_keys_seen: HashSet<String>,
    locked_shown: HashSet<String>,
}

impl Default for RemindersState {
    fn default() -> Self {
        Self {
            schedule: Vec::new(),
            schedule_version: None,
            checked: None,
            fired: Vec::new(),
            missed: Vec::new(),
            missed_listed: false,
            snoozed: HashMap::new(),
            dismissed: HashSet::new(),
            replies: unbounded(),
            locked_keys_seen: HashSet::new(),
            locked_shown: HashSet::new(),
        }
    }
}

impl RemindersState {
    pub fn next_due(&self, now: DateTime) -> Option<DateTime> {
        let next = reminders::next_after(&self.schedule, now).map(|r| r.at);
        let snooze = self.snoozed.values().map(|(t, _)| *t).filter(|t| *t > now).min();
        next.into_iter().chain(snooze).min()
    }

    pub fn active(&self) -> Vec<&Reminder> {
        let mut v: Vec<&Reminder> =
            self.fired.iter().map(|f| &f.reminder).chain(&self.missed).filter(|r| !self.dismissed.contains(&r.key())).collect();
        v.sort_by_key(|r| std::cmp::Reverse(r.at));
        v.dedup_by(|a, b| a.key() == b.key());
        v
    }

    #[cfg(test)]
    pub(crate) const fn checked_for_test(&mut self, at: DateTime) {
        self.checked = Some(at);
    }

    fn take_missed_while_locked(&mut self, unlocked: &[Reminder], now: DateTime) -> Vec<Reminder> {
        let fresh: Vec<Reminder> = unlocked.iter().filter(|r| !self.locked_keys_seen.contains(&r.key())).cloned().collect();
        let new: Vec<Reminder> = fresh.iter().filter(|r| !self.locked_shown.contains(&note_and_time(r))).cloned().collect();
        self.locked_keys_seen.extend(fresh.iter().map(Reminder::key));
        let missed: Vec<Reminder> = reminders::missed(&new, now, None).into_iter().cloned().collect();
        self.locked_shown.extend(missed.iter().map(note_and_time));
        missed
    }

    pub fn snooze(&mut self, r: &Reminder, now: DateTime) {
        self.dismissed.insert(r.key());
        self.snoozed.insert(r.key(), (dates::plus_seconds_dt(now, 60 * SNOOZE_MINUTES), r.clone()));
    }
}

fn note_and_time(r: &Reminder) -> String {
    format!("{}\u{1f}{}", r.path, dates::fmt_naive(r.at, "%Y-%m-%d %H:%M"))
}

fn desktop_allowed() -> bool {
    !cfg!(test) && std::env::var_os("QUIRE_NO_NOTIFICATIONS").is_none()
}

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
            let _ = (n.show(), tx, key);
        }
    });
}

pub(crate) fn tick(ws: &mut Workspace) -> bool {
    let now = dates::now_local().datetime();
    let mut changed = false;
    let version = ws.index.version();
    let ready = !ws.index.status().busy && version > 0;
    let (_, unlocked_version) = ws.notes_version();
    let key = version.wrapping_mul(SPREADS_OVER_BOTH_HALVES) ^ unlocked_version.rotate_left(32);
    if ws.features.tasks.reminders.schedule_version != Some(key) && ready {
        let schedule = ws.with_notes(|ix| {
            let tasks: Vec<(String, quire_markdown::Task)> =
                ix.records().flat_map(|r| r.tasks.iter().map(|t| (r.path.as_str().to_string(), t.clone()))).collect();
            reminders::schedule(tasks.iter().map(|(p, t)| (p.as_str(), t)))
        });
        forget_locked_reminders(ws);
        let in_locked: Vec<Reminder> = schedule.iter().filter(|r| is_in_a_locked_folder(ws, r)).cloned().collect();
        let st = &mut ws.features.tasks.reminders;
        st.schedule = schedule;
        st.schedule_version = Some(key);
        let missed = st.take_missed_while_locked(&in_locked, now);
        if st.missed_listed {
            st.missed.extend(missed);
        }
        if !st.missed_listed {
            st.missed_listed = true;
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
    if !ws.features.tasks.reminders.missed_listed {
        return changed;
    }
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
    let due = reminders::due_in(&ws.features.tasks.reminders.schedule, after, now).into_iter().cloned();
    let (in_locked, plain): (Vec<Reminder>, Vec<Reminder>) = due.partition(|r| is_in_a_locked_folder(ws, r));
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
    due.retain(|r| !is_in_a_locked_folder(ws, r) || ws.in_unlocked_folder(&NotePath::new(&r.path)));
    if due.is_empty() {
        return changed;
    }
    let desktop = ws.settings.tasks.reminders && desktop_allowed();
    for r in due {
        let in_locked = is_in_a_locked_folder(ws, &r);
        if in_locked {
            ws.features.tasks.reminders.locked_shown.insert(note_and_time(&r));
        }
        ws.features.tasks.reminders.fired.push(Fired { reminder: r.clone(), at: now });
        ws.notify(NoticeLevel::Info, format!("Reminder: {} ({})", r.text, r.path.trim_end_matches(".md")));
        if desktop {
            notify_desktop(&r, ws.features.tasks.reminders.replies.0.clone(), in_locked);
        }
    }
    true
}

fn is_in_a_locked_folder(ws: &Workspace, r: &Reminder) -> bool {
    ws.vault().is_some_and(|v| v.locked_folder(&NotePath::new(&r.path)).is_some())
}

fn forget_locked_reminders(ws: &mut Workspace) {
    let gone = |ws: &Workspace, r: &Reminder| is_in_a_locked_folder(ws, r) && !ws.in_unlocked_folder(&NotePath::new(&r.path));
    let fired: Vec<bool> = ws.features.tasks.reminders.fired.iter().map(|f| gone(ws, &f.reminder)).collect();
    let missed: Vec<bool> = ws.features.tasks.reminders.missed.iter().map(|r| gone(ws, r)).collect();
    let snoozed: Vec<String> =
        ws.features.tasks.reminders.snoozed.iter().filter(|(_, (_, r))| gone(ws, r)).map(|(k, _)| k.clone()).collect();
    let seen: Vec<String> = ws
        .features
        .tasks
        .reminders
        .locked_keys_seen
        .iter()
        .filter(|k| k.split('\u{1f}').next().is_none_or(|p| !ws.in_unlocked_folder(&NotePath::new(p))))
        .cloned()
        .collect();
    let st = &mut ws.features.tasks.reminders;
    for k in seen {
        st.locked_keys_seen.remove(&k);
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
        st.locked_keys_seen.remove(&k);
    }
}

pub fn open_reminder(ws: &mut Workspace, r: &Reminder) {
    let path = NotePath::new(&r.path);
    if ws.open_note(&path).is_some() {
        ws.jump_to_byte(r.offset);
    }
}

impl Workspace {
    pub fn snooze_reminder(&mut self, r: &Reminder) {
        let now = dates::now_local().datetime();
        self.features.tasks.reminders.snooze(r, now);
    }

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

    #[test]
    fn a_shown_locked_reminder_is_not_announced_again() {
        let at = reminders::parse_at("2026-11-10 09:00").unwrap();
        let now = reminders::parse_at("2026-11-10 12:00").unwrap();
        let r = Reminder { at, path: "Journal/Day.md".into(), offset: 6, text: "call the clinic".into() };
        let mut st = RemindersState::default();
        assert_eq!(st.take_missed_while_locked(std::slice::from_ref(&r), now), vec![r.clone()], "listed at the first unlock");
        assert_eq!(st.take_missed_while_locked(std::slice::from_ref(&r), now), [], "listed once");
        st.locked_keys_seen.clear();
        assert!(st.take_missed_while_locked(std::slice::from_ref(&r), now).is_empty(), "not announced again after lock and unlock");
        let edited = Reminder { text: "call the clinic at noon".into(), offset: 9, ..r.clone() };
        assert_eq!(st.take_missed_while_locked(&[edited], now), [], "other words, same note and time");
        let later = Reminder { at: reminders::parse_at("2026-11-10 10:00").unwrap(), ..r };
        assert_eq!(st.take_missed_while_locked(std::slice::from_ref(&later), now), vec![later], "another time is another reminder");
        assert!(st.locked_shown.iter().all(|k| !k.contains("clinic")), "what survives locking holds no words of the task");
    }
}
