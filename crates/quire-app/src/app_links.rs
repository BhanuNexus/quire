// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::Path;

use quire_agent::canonical_path;
use quire_base::enc::{percent_decode_strict, percent_encode};
use quire_vault::NotePath;

use crate::Workspace;

pub const SCHEME: &str = "quire:";
const MAX_LEN: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppLink {
    pub vault_name_or_id: Option<String>,
    pub show: Show,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Show {
    Note { path: NotePath, place: Option<Place> },
    Search(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    HeadingOrBlockId(String),
    LineFromOne(u32),
}

pub fn is_app_link(s: &str) -> bool {
    s.get(..SCHEME.len()).is_some_and(|p| p.eq_ignore_ascii_case(SCHEME))
}

pub fn file_from_url(link: &str) -> Option<std::path::PathBuf> {
    url::Url::parse(link).ok()?.to_file_path().ok()
}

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
            "section" => place = Some(Place::HeadingOrBlockId(value)),
            "lines" => {
                let first = value.trim_matches(['[', ']', ' ']).split(['-', ',']).next().and_then(|n| n.trim().parse().ok());
                place = first.map(Place::LineFromOne);
            }
            _ => {}
        }
    }
    if let Some(f) = fragment.filter(|f| !f.is_empty()) {
        let Some(f) = percent_decode_strict(f) else { return bad("it is damaged") };
        place = Some(Place::HeadingOrBlockId(f));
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
    Ok(AppLink { vault_name_or_id: vault, show })
}

pub fn note_link(vault: Option<&str>, path: &NotePath) -> String {
    let vault = vault.map_or_else(String::new, |v| format!("?vault={}", percent_encode(v, b"")));
    format!("quire://note/{}{vault}", percent_encode(path.as_str(), b"/"))
}

impl Workspace {
    pub fn existing_note_for_link(&self, path: &NotePath) -> Result<NotePath, String> {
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

    pub fn switch_vault_unless_text_is_unsaved(&mut self, root: &Path, unsaved_elsewhere: Vec<String>) -> Result<(), String> {
        let mut unsaved = unsaved_elsewhere;
        unsaved.extend(crate::nav::unsaved_after_retry(self));
        if !unsaved.is_empty() {
            return Err(format!("Quire stayed in this vault, because these couldn't be saved: {}.", unsaved.join(", ")));
        }
        self.open_vault(root)
    }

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
            AppLink { vault_name_or_id: vault, show: Show::Note { path, place } } => (vault, path.to_string(), place),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn links_read_back_as_written() {
        let path = NotePath::new("Work/Q1 plan & é#1?.md");
        let link = note_link(Some("My notes"), &path);
        assert_eq!(link, "quire://note/Work/Q1%20plan%20%26%20%C3%A9%231%3F.md?vault=My%20notes");
        assert_eq!(note(&link), (Some("My notes".into()), path.to_string(), None));
        assert_eq!(note("QUIRE://Note/a.md#Next%20steps"), (None, "a.md".into(), Some(Place::HeadingOrBlockId("Next steps".into()))));
        assert_eq!(note("quire://note/a.md?section=Plan"), (None, "a.md".into(), Some(Place::HeadingOrBlockId("Plan".into()))));
        assert_eq!(note("quire://note/a.md?lines=10-40"), (None, "a.md".into(), Some(Place::LineFromOne(10))));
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
            assert_eq!(ws.existing_note_for_link(&NotePath::new(p)).unwrap().as_str(), "Work/Plan.md", "{p}");
        }
        assert!(ws.existing_note_for_link(&NotePath::new("Missing.md")).unwrap_err().contains("isn't in this vault"));
        assert!(!dir.path().join("Missing.md").exists());
        ws.open_note(&NotePath::new("Work/Plan.md")).unwrap();
        let name = dir.path().file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(ws.active_note_link(), Some(note_link(Some(&name), &NotePath::new("Work/Plan.md"))));
    }

    #[test]
    fn switching_vaults_is_refused_while_text_cannot_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b] = ["A", "B"].map(|n| dir.path().join(n));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let note = a.join("Plan.md");
        std::fs::write(&note, "old").unwrap();
        let mut ws = Workspace::new(crate::Settings::default());
        ws.open_vault(&a).unwrap();
        let id = ws.open_note(&NotePath::new("Plan.md")).unwrap();
        ws.active_doc_mut().unwrap().replace_minimally("typed text");
        std::fs::remove_file(&note).unwrap();
        std::fs::create_dir_all(note.join("a-folder-in-its-place")).unwrap();
        let refusal = ws.switch_vault_unless_text_is_unsaved(&b, Vec::new()).unwrap_err();
        assert!(refusal.contains("Plan"), "{refusal}");
        assert_eq!(ws.doc(id).unwrap().text().as_ref(), "typed text");

        std::fs::remove_dir_all(&note).unwrap();
        let refusal = ws.switch_vault_unless_text_is_unsaved(&b, vec!["Board.canvas".into()]).unwrap_err();
        assert!(refusal.contains("Board.canvas"), "{refusal}");
        ws.switch_vault_unless_text_is_unsaved(&b, Vec::new()).unwrap();
        assert_eq!(ws.vault_root(), Some(b.canonicalize().unwrap().as_path()));
    }
}
