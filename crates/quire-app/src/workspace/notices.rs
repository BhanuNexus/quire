// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::{Duration, Instant};

use quire_vault::NotePath;

use super::Workspace;
use crate::document::{DocId, Document};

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
    Note(DocId),
    File(NotePath),
    Settings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

    pub(super) fn forget_notices_of_saved_notes(&mut self) -> bool {
        let told = self.notices.len();
        let (open, embedded) = (&self.docs, &self.features.nav.hidden);
        let not_saved = |id: DocId| open.iter().chain(embedded).any(|d| d.id == id && Document::last_save_failed(d));
        self.notices.retain(|n| !matches!(n.until_saved, Some(NotSaved::Note(id)) if !not_saved(id)));
        self.notices.len() != told
    }

    fn keep_notice(&mut self, level: NoticeLevel, text: String, until_saved: Option<NotSaved>) {
        self.notices.retain(|n| !(n.stays_until_dismissed() && n.level == level && n.text == text && n.until_saved == until_saved));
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

    pub fn dismiss_notice(&mut self, dismissed: &Notice) {
        self.notices.retain(|n| n != dismissed);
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
        let failed = ws.notices_on_screen(Instant::now()).last().unwrap().clone();
        ws.dismiss_notice(&failed);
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

    #[test]
    fn the_same_words_about_two_notes_are_two_notices() {
        let mut ws = Workspace::new(Settings::default());
        let (a, b) = (NotSaved::File("a/Plan.md".into()), NotSaved::File("b/Plan.md".into()));
        ws.notify_not_saved(a.clone(), "Couldn't save “Plan”");
        ws.notify_not_saved(b, "Couldn't save “Plan”");
        ws.saved_after_all(&a);
        assert_eq!(shown(&ws, SHOWN_FOR), ["Couldn't save “Plan”"]);
    }

    struct FolderInTheWay(std::path::PathBuf);

    impl FolderInTheWay {
        fn of(note: std::path::PathBuf) -> Self {
            std::fs::remove_file(&note).unwrap();
            std::fs::create_dir_all(&note).unwrap();
            Self(note)
        }

        fn replace_by(self, text: &str) {
            std::fs::remove_dir(&self.0).unwrap();
            std::fs::write(&self.0, text).unwrap();
        }
    }

    fn with_a_failed_save() -> (tempfile::TempDir, Workspace, DocId, FolderInTheWay) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("N.md"), "old").unwrap();
        let mut ws = Workspace::new(Settings::default());
        ws.open_vault(dir.path()).unwrap();
        let id = ws.open_note(&"N.md".into()).unwrap();
        ws.insert_text("new ");
        let in_the_way = FolderInTheWay::of(dir.path().join("N.md"));
        assert!(!ws.save(id));
        ws.forget_notices_of_saved_notes();
        assert_eq!(shown(&ws, SHOWN_FOR).len(), 1, "told while it isn't saved");
        (dir, ws, id, in_the_way)
    }

    #[test]
    fn a_failed_save_is_forgotten_when_the_note_is_saved_under_another_name() {
        let (_dir, mut ws, id, _in_the_way) = with_a_failed_save();
        ws.docs.iter_mut().find(|d| d.id == id).unwrap().path = Some("Renamed.md".into());
        ws.vault().unwrap().write(&"Renamed.md".into(), "old").unwrap();
        assert!(ws.save(id));
        assert!(ws.forget_notices_of_saved_notes());
        assert_eq!(shown(&ws, SHOWN_FOR), [] as [&str; 0]);
    }

    #[test]
    fn a_failed_save_is_forgotten_when_the_version_on_disk_is_taken() {
        let (_dir, mut ws, id, in_the_way) = with_a_failed_save();
        in_the_way.replace_by("theirs");
        ws.docs.iter_mut().find(|d| d.id == id).unwrap().reload("theirs");
        assert!(!ws.doc(id).unwrap().last_save_failed());
        assert!(ws.forget_notices_of_saved_notes());
        assert_eq!(shown(&ws, SHOWN_FOR), [] as [&str; 0]);
    }
}
