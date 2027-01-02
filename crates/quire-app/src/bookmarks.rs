// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use quire_vault::NotePath;

use crate::workspace::{NoticeLevel, UiRequest, Workspace};

const SEARCH_PREFIX: &str = "search:";
const NOTE_BEFORE_HEADING: &str = ".md#";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bookmark {
    Note(NotePath),
    Heading { note: NotePath, heading: String },
    Folder(String),
    Search(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedBookmark {
    pub bookmark: Bookmark,
    pub name: String,
}

impl Bookmark {
    pub fn from_entry(entry: &str) -> Self {
        if let Some(query) = entry.strip_prefix(SEARCH_PREFIX) {
            return Self::Search(query.to_string());
        }
        if let Some(folder) = entry.strip_suffix('/') {
            return Self::Folder(folder.to_string());
        }
        match entry.split_once(NOTE_BEFORE_HEADING) {
            Some((stem, heading)) => Self::Heading { note: NotePath::new(format!("{stem}.md")), heading: heading.to_string() },
            None => Self::Note(NotePath::new(entry)),
        }
    }

    pub fn entry(&self) -> String {
        match self {
            Self::Note(note) => note.as_str().to_string(),
            Self::Heading { note, heading } => format!("{note}#{heading}"),
            Self::Folder(folder) => format!("{folder}/"),
            Self::Search(query) => format!("{SEARCH_PREFIX}{query}"),
        }
    }

    pub const fn note(&self) -> Option<&NotePath> {
        match self {
            Self::Note(note) | Self::Heading { note, .. } => Some(note),
            Self::Folder(_) | Self::Search(_) => None,
        }
    }

    pub fn location(&self) -> String {
        match self {
            Self::Note(note) => note.as_str().to_string(),
            Self::Heading { note, heading } => format!("{note} › {heading}"),
            Self::Folder(folder) => format!("{folder}/"),
            Self::Search(query) => format!("Search for {query}"),
        }
    }

    pub fn name(&self, title_of: impl Fn(&NotePath) -> Option<String>) -> Option<String> {
        match self {
            Self::Note(note) => title_of(note),
            Self::Heading { note, heading } => title_of(note).map(|_| heading.clone()),
            Self::Folder(folder) => Some(folder.rsplit('/').next().unwrap_or(folder).to_string()),
            Self::Search(query) => Some(query.clone()),
        }
    }

    fn after_move(&self, from: &NotePath, to: &NotePath) -> Option<Self> {
        match self {
            Self::Note(note) if note == from => Some(Self::Note(to.clone())),
            Self::Heading { note, heading } if note == from => Some(Self::Heading { note: to.clone(), heading: heading.clone() }),
            _ => None,
        }
    }
}

impl Workspace {
    pub fn is_bookmarked(&self, bookmark: &Bookmark) -> bool {
        let entry = bookmark.entry();
        self.switch_prefs().home.pinned.contains(&entry)
    }

    pub fn toggle_bookmark(&mut self, bookmark: &Bookmark) {
        let entry = bookmark.entry();
        let mut home = self.switch_prefs().home.clone();
        let was_bookmarked = home.pinned.contains(&entry);
        home.pinned.retain(|kept| *kept != entry);
        if !was_bookmarked {
            home.pinned.push(entry);
        }
        if self.set_home_config(home) {
            let done = if was_bookmarked { "Removed the bookmark" } else { "Bookmarked" };
            self.notify(NoticeLevel::Info, format!("{done} “{}”", bookmark.location()));
        }
    }

    pub fn bookmarks(&self) -> Option<Vec<NamedBookmark>> {
        let prefs = self.switch_prefs();
        let index = self.index().try_read()?;
        let title_of = |note: &NotePath| index.get(note).map(|record| record.title.clone());
        let named = |entry: &String| {
            let bookmark = Bookmark::from_entry(entry);
            bookmark.name(title_of).map(|name| NamedBookmark { bookmark, name })
        };
        Some(prefs.home.pinned.iter().filter_map(named).collect())
    }

    pub fn open_bookmark(&mut self, bookmark: &Bookmark) {
        match bookmark {
            Bookmark::Note(note) => self.request_ui(UiRequest::OpenFile(note.clone())),
            Bookmark::Heading { note, heading } => {
                if self.open_link(note.as_str(), Some(heading)).is_some() {
                    self.request_ui(UiRequest::RevealCaret);
                }
            }
            Bookmark::Folder(folder) => self.features.nav.reveal_folder = Some(folder.clone()),
            Bookmark::Search(query) => self.request_ui(UiRequest::SearchFor(query.clone())),
        }
    }

    pub(crate) fn keep_bookmarks_of_moved_note(&mut self, from: &NotePath, to: &NotePath) {
        let mut home = self.switch_prefs().home.clone();
        let mut moved = false;
        for entry in &mut home.pinned {
            if let Some(bookmark) = Bookmark::from_entry(entry).after_move(from, to) {
                *entry = bookmark.entry();
                moved = true;
            }
        }
        if moved {
            self.set_home_config(home);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::switch_state::tests::ws;

    #[test]
    fn every_kind_survives_being_saved() {
        for (entry, bookmark) in [
            ("Projects/Plan.md", Bookmark::Note("Projects/Plan.md".into())),
            ("Plan.md#Next steps", Bookmark::Heading { note: "Plan.md".into(), heading: "Next steps".into() }),
            ("C# tips.md", Bookmark::Note("C# tips.md".into())),
            ("Projects/", Bookmark::Folder("Projects".into())),
            ("search:#idea -draft", Bookmark::Search("#idea -draft".into())),
        ] {
            assert_eq!(Bookmark::from_entry(entry), bookmark);
            assert_eq!(bookmark.entry(), entry);
        }
    }

    #[test]
    fn bookmarks_toggle_and_follow_a_renamed_note() {
        let mut w = ws(&[("Plan.md", "# Plan\n\n## Next\n")]);
        let heading = Bookmark::Heading { note: "Plan.md".into(), heading: "Next".into() };
        w.toggle_bookmark(&Bookmark::Note("Plan.md".into()));
        w.toggle_bookmark(&heading);
        assert!(w.is_bookmarked(&heading));
        w.open_note(&"Plan.md".into());
        w.rename_active("Roadmap").expect("renamed");
        w.index().flush();
        let entries: Vec<String> = w.bookmarks().expect("the index is free").iter().map(|b| b.bookmark.entry()).collect();
        assert_eq!(entries, ["Roadmap.md", "Roadmap.md#Next"]);
        w.toggle_bookmark(&Bookmark::Note("Roadmap.md".into()));
        assert!(!w.is_bookmarked(&Bookmark::Note("Roadmap.md".into())));
    }
}
