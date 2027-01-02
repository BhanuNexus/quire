// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::{Duration, Instant};

use quire_vault::NotePath;

use super::Workspace;

const MOST_KEPT: usize = 20;
const SHOWN_FOR: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotSaved {
    File(NotePath),
    Settings,
}

#[derive(Debug, Clone)]
pub struct Notice {
    pub level: NoticeLevel,
    pub text: String,
    pub at: Instant,
    until_saved: Option<NotSaved>,
}

impl Notice {
    pub fn stays_until_dismissed(&self) -> bool {
        self.level == NoticeLevel::Error
    }

    pub fn time_left(&self, now: Instant) -> Option<Duration> {
        if self.stays_until_dismissed() {
            return Some(Duration::MAX);
        }
        SHOWN_FOR.checked_sub(now.saturating_duration_since(self.at)).filter(|left| !left.is_zero())
    }
}

impl Workspace {
    pub fn notify(&mut self, level: NoticeLevel, text: impl Into<String>) {
        self.keep_notice(level, text.into(), None);
    }

    pub fn notify_not_saved(&mut self, what: NotSaved, text: impl Into<String>) {
        self.keep_notice(NoticeLevel::Error, text.into(), Some(what));
    }

    pub fn saved_after_all(&mut self, what: &NotSaved) {
        self.notices.retain(|n| n.until_saved.as_ref() != Some(what));
    }

    fn keep_notice(&mut self, level: NoticeLevel, text: String, until_saved: Option<NotSaved>) {
        self.notices.retain(|n| !(n.stays_until_dismissed() && n.level == level && n.text == text));
        self.notices.push(Notice { level, text, at: Instant::now(), until_saved });
        if self.notices.len() > MOST_KEPT {
            let least_needed = self.notices.iter().position(|n| !n.stays_until_dismissed()).unwrap_or(0);
            self.notices.remove(least_needed);
        }
    }

    pub fn notices(&self, max_age: Duration) -> impl Iterator<Item = &Notice> {
        let now = Instant::now();
        self.notices.iter().filter(move |n| now.duration_since(n.at) < max_age)
    }

    pub fn notices_on_screen(&self, now: Instant) -> impl Iterator<Item = &Notice> {
        self.notices.iter().rev().filter(move |n| n.time_left(now).is_some())
    }

    pub fn dismiss_notice(&mut self, text: &str) {
        self.notices.retain(|n| n.text != text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    fn shown(ws: &Workspace, after: Duration) -> Vec<&str> {
        ws.notices_on_screen(Instant::now() + after).map(|n| n.text.as_str()).collect()
    }

    #[test]
    fn an_error_stays_until_it_is_dismissed() {
        let mut ws = Workspace::new(Settings::default());
        ws.notify(NoticeLevel::Error, "It failed");
        ws.notify(NoticeLevel::Info, "It worked");
        assert_eq!(shown(&ws, Duration::ZERO), ["It worked", "It failed"]);
        let much_later = Duration::from_hours(1);
        assert_eq!(shown(&ws, much_later), ["It failed"]);
        ws.dismiss_notice("It failed");
        assert_eq!(shown(&ws, much_later), [] as [&str; 0]);
    }

    #[test]
    fn a_standing_error_is_shown_once_and_not_pushed_out() {
        let mut ws = Workspace::new(Settings::default());
        ws.notify(NoticeLevel::Error, "It failed");
        ws.notify(NoticeLevel::Error, "It failed");
        for n in 0..2 * MOST_KEPT {
            ws.notify(NoticeLevel::Info, format!("Note {n} moved"));
        }
        assert_eq!(shown(&ws, SHOWN_FOR), ["It failed"]);
    }

    #[test]
    fn a_failed_save_is_no_longer_told_once_the_file_is_saved() {
        let mut ws = Workspace::new(Settings::default());
        let (a, b) = (NotSaved::File("A.md".into()), NotSaved::File("B.md".into()));
        ws.notify_not_saved(a.clone(), "Couldn't save A");
        ws.notify_not_saved(b, "Couldn't save B");
        ws.saved_after_all(&a);
        assert_eq!(shown(&ws, SHOWN_FOR), ["Couldn't save B"]);
    }
}
