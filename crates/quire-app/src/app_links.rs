// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Links that open Quire from another app (`docs/design/0.15-clipper.md` §1).
//!
//! `quire://note/<path>?vault=<name>#<heading>` and `quire://search?q=<words>`.
//! A web page, a mail or an agent can write one, so a link only ever shows
//! something: it can't create, change or delete a note, and it can't open a
//! folder this device hasn't opened as a vault before.

use quire_agent::canonical_path;
use quire_base::enc::{percent_decode_strict, percent_encode};
use quire_vault::NotePath;

use crate::Workspace;

pub const SCHEME: &str = "quire:";
const MAX_LEN: usize = 8 * 1024;

/// What a link asks Quire to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppLink {
    /// A vault's name or id; `None` is the one that is open.
    pub vault: Option<String>,
    pub show: Show,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Show {
    Note { path: NotePath, place: Option<Place> },
    Search(String),
}

/// Where in the note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// A heading, or `^id` for a paragraph.
    Section(String),
    /// Counted from 1.
    Line(u32),
}

/// Whether `s` is meant for [`parse`] (the system passes it as an argument).
pub fn is_app_link(s: &str) -> bool {
    s.get(..SCHEME.len()).is_some_and(|p| p.eq_ignore_ascii_case(SCHEME))
}

/// The path a `file:` URL means.
pub fn file_from_url(link: &str) -> Option<std::path::PathBuf> {
    url::Url::parse(link).ok()?.to_file_path().ok()
}

/// Read a link. The error is a sentence for the person.
pub fn parse(link: &str) -> Result<AppLink, String> {
    let bad = |why: &str| Err(format!("Quire can't open this link: {why}."));
    if link.len() > MAX_LEN {
        return bad("it is too long");
    }
    let Some(rest) = is_app_link(link).then(|| link[SCHEME.len()..].trim_start_matches('/')) else {
        return bad("it isn't a quire:// link");
    };
    let (rest, fragment) = rest.split_once('#').map_or((rest, None), |(r, f)| (r, Some(f)));
    let (target, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (mut vault, mut words, mut place) = (None, None, None);
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let Some(value) = percent_decode_strict(&value.replace('+', " ")) else {
            return bad("it is damaged");
        };
        match key {
            "vault" => vault = Some(value),
            "q" => words = Some(value),
            "section" => place = Some(Place::Section(value)),
            "lines" => {
                let first = value.trim_matches(['[', ']', ' ']).split(['-', ',']).next().and_then(|n| n.trim().parse().ok());
                place = first.map(Place::Line);
            }
            _ => {}
        }
    }
    if let Some(f) = fragment.filter(|f| !f.is_empty()) {
        let Some(f) = percent_decode_strict(f) else { return bad("it is damaged") };
        place = Some(Place::Section(f));
    }
    let (what, path) = target.split_once('/').unwrap_or((target, ""));
    let show = match what.to_ascii_lowercase().as_str() {
        "note" => {
            let Some(path) = percent_decode_strict(path).filter(|p| !p.trim().is_empty()) else {
                return bad("it names no note");
            };
            let Ok(path) = canonical_path(&NotePath::new(path)) else {
                return bad("its path leads outside the vault");
            };
            if path.as_str().split('/').any(|s| s.starts_with('.')) {
                return bad("it points at a hidden folder");
            }
            Show::Note { path, place }
        }
        "search" => Show::Search(words.unwrap_or_default()),
        _ => return bad("this version doesn't know what it asks for"),
    };
    Ok(AppLink { vault, show })
}

/// The link to `path` in the vault called `vault`.
pub fn note_link(vault: Option<&str>, path: &NotePath) -> String {
    let vault = vault.map_or_else(String::new, |v| format!("?vault={}", percent_encode(v, b"")));
    format!("quire://note/{}{vault}", percent_encode(path.as_str(), b"/"))
}

impl Workspace {
    /// The note a link means, in the open vault: the path as written, with
    /// `.md` added, or a note of that name. Never creates one.
    pub fn linked_note(&self, path: &NotePath) -> Result<NotePath, String> {
        let vault = self.vault().ok_or("Open a vault first, then follow the link again.")?;
        let with_md = NotePath::new(format!("{path}.md"));
        for p in [path, &with_md] {
            if vault.exists(p) {
                return Ok(p.clone());
            }
        }
        let name = path.as_str().strip_suffix(".md").unwrap_or(path.as_str());
        self.index()
            .read()
            .resolve(name, None)
            .or_else(|| crate::secure_state::resolve_locked(self, name))
            .ok_or_else(|| format!("{path} isn't in this vault. It may have been moved, renamed or deleted."))
    }

    /// The link that opens the active note from another app.
    pub fn active_note_link(&self) -> Option<String> {
        let path = self.active_doc()?.path.clone()?;
        let name = self.vault_root()?.file_name()?.to_string_lossy().into_owned();
        Some(note_link(Some(&name), &path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(link: &str) -> (Option<String>, String, Option<Place>) {
        match parse(link).unwrap() {
            AppLink { vault, show: Show::Note { path, place } } => (vault, path.to_string(), place),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn links_read_back_as_written() {
        let path = NotePath::new("Work/Q1 plan & é#1?.md");
        let link = note_link(Some("My notes"), &path);
        assert_eq!(link, "quire://note/Work/Q1%20plan%20%26%20%C3%A9%231%3F.md?vault=My%20notes");
        assert_eq!(note(&link), (Some("My notes".into()), path.to_string(), None));
        assert_eq!(note("QUIRE://Note/a.md#Next%20steps"), (None, "a.md".into(), Some(Place::Section("Next steps".into()))));
        assert_eq!(note("quire://note/a.md?section=Plan"), (None, "a.md".into(), Some(Place::Section("Plan".into()))));
        assert_eq!(note("quire://note/a.md?lines=10-40"), (None, "a.md".into(), Some(Place::Line(10))));
        assert_eq!(parse("quire://search?q=rope+notes").unwrap().show, Show::Search("rope notes".into()));
    }

    #[test]
    fn a_link_reaches_nothing_but_notes() {
        for bad in [
            "https://example.org",
            "quire://note/",
            "quire://note/../../etc/passwd",
            "quire://note/%2e%2e/secret.md",
            "quire://note/.quire/policy.toml",
            "quire://note/Work/.hidden/a.md",
            "quire://note/a%ZZ.md",
            "quire://note/a%00.md",
            "quire://new/a.md",
            "quire://delete/a.md",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(note("quire://note//etc/passwd").1, "etc/passwd", "inside the vault");
        assert!(parse(&format!("quire://note/{}", "a".repeat(MAX_LEN))).is_err());
    }

    #[test]
    fn a_linked_note_is_found_but_never_made() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Work")).unwrap();
        std::fs::write(dir.path().join("Work/Plan.md"), "# Plan\n").unwrap();
        let mut ws = Workspace::new(crate::Settings::default());
        ws.open_vault(dir.path()).unwrap();
        ws.index().flush();
        for p in ["Work/Plan.md", "Work/Plan", "Plan"] {
            assert_eq!(ws.linked_note(&NotePath::new(p)).unwrap().as_str(), "Work/Plan.md", "{p}");
        }
        assert!(ws.linked_note(&NotePath::new("Missing.md")).unwrap_err().contains("isn't in this vault"));
        assert!(!dir.path().join("Missing.md").exists());
        ws.open_note(&NotePath::new("Work/Plan.md")).unwrap();
        let name = dir.path().file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(ws.active_note_link(), Some(note_link(Some(&name), &NotePath::new("Work/Plan.md"))));
    }
}
