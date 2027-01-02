// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::{Component, Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    NoteFile,
    VaultFolder,
    ViewFolder,
    PlainNote,
    BucketPrefix,
    HideEntry,
    InsideRoot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathError {
    NotAFile,
    Empty,
    ControlCharacter,
    NotRelative,
    BadSegment,
    Hidden,
}

impl std::fmt::Display for PathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotAFile => "not a file path",
            Self::Empty => "empty",
            Self::ControlCharacter => "contains control characters",
            Self::NotRelative => "must be relative to the vault",
            Self::BadSegment => "has an empty, `.` or `..` segment",
            Self::Hidden => "is inside a hidden folder",
        })
    }
}

impl std::error::Error for PathError {}

impl Rule {
    pub fn check(self, s: &str) -> Result<(), PathError> {
        match self {
            Self::NoteFile => {
                if s.is_empty() || s.ends_with('/') {
                    return Err(PathError::NotAFile);
                }
                check_plain_names(s, Colons::Refused, |seg| seg.eq_ignore_ascii_case(QUIRE_FOLDER_THAT_POLICY_GUARDS))
            }
            Self::VaultFolder | Self::PlainNote | Self::ViewFolder => {
                if s.is_empty() {
                    return Err(PathError::Empty);
                }
                if leaves_root(s) || (self == Self::ViewFolder && s.contains(':')) {
                    return Err(PathError::NotRelative);
                }
                check_plain_names(s, Colons::AllowedInNames, |_| false)
            }
            Self::BucketPrefix | Self::HideEntry => {
                if s.is_empty() {
                    return Err(PathError::Empty);
                }
                if self == Self::BucketPrefix && s.chars().any(char::is_control) {
                    return Err(PathError::ControlCharacter);
                }
                if s.contains('\\') {
                    return Err(PathError::NotRelative);
                }
                if s.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
                    return Err(PathError::BadSegment);
                }
                Ok(())
            }
            Self::InsideRoot => {
                if s.split('/').any(|seg| seg == "..") {
                    return Err(PathError::BadSegment);
                }
                if leaves_root(s) {
                    return Err(PathError::NotRelative);
                }
                Ok(())
            }
        }
    }

    pub fn accepts(self, s: &str) -> bool {
        self.check(s).is_ok()
    }
}

const QUIRE_FOLDER_THAT_POLICY_GUARDS: &str = ".quire";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Colons {
    AllowedInNames,
    Refused,
}

fn check_plain_names(s: &str, colons: Colons, hidden_ok: impl Fn(&str) -> bool) -> Result<(), PathError> {
    if s.chars().any(char::is_control) {
        return Err(PathError::ControlCharacter);
    }
    if s.starts_with('/') || (colons == Colons::Refused && s.contains(':')) || s.contains('\\') {
        return Err(PathError::NotRelative);
    }
    for seg in s.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(PathError::BadSegment);
        }
        if seg.starts_with('.') && !hidden_ok(seg) {
            return Err(PathError::Hidden);
        }
    }
    Ok(())
}

pub fn leaves_root(p: &str) -> bool {
    let b = p.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    drive
        || p.starts_with('/')
        || p.starts_with('\\')
        || Path::new(p).components().any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
}

pub fn clean_import_entry(raw: &str, max_name: usize, max_depth: usize) -> Result<String, &'static str> {
    let p = raw.replace('\\', "/");
    if p.chars().any(|c| c == '\0' || c.is_control()) {
        return Err("a control character in its name");
    }
    if p.starts_with('/') || p.as_bytes().get(1) == Some(&b':') {
        return Err("an absolute path");
    }
    let mut parts = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => return Err("a path that leaves the export (..)"),
            s if s.len() > max_name => return Err("a name that is too long"),
            s if reserved_on_windows(s) => return Err("a name Windows reserves"),
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        return Err("an empty name");
    }
    if parts.len() > max_depth + 1 {
        return Err("folders nested too deeply");
    }
    Ok(parts.join("/"))
}

pub fn reserved_on_windows(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    const INPUTS: [&str; 21] = [
        "notes/a.md",
        "../x.md",
        "a/../b.md",
        "a\\..\\b.md",
        "C:/x.md",
        "c:x.md",
        "/abs.md",
        "a//b.md",
        "./a.md",
        ".hidden/a.md",
        ".quire/x.json",
        ".QUIRE/x",
        "a/.git/x",
        "a\u{7}b.md",
        "a:b.md",
        "a..b.md",
        "a/",
        "",
        "  notes  ",
        "a/./b",
        "x/...md",
    ];

    fn accepted(rule: Rule) -> Vec<&'static str> {
        INPUTS.iter().copied().filter(|s| rule.accepts(s)).collect()
    }

    #[test]
    fn note_file_lets_quires_own_folder_through_for_the_policy_to_decide() {
        assert_eq!(accepted(Rule::NoteFile), ["notes/a.md", ".quire/x.json", ".QUIRE/x", "a..b.md", "  notes  "]);
        assert_eq!(Rule::NoteFile.check("a/").unwrap_err().to_string(), "not a file path");
        assert_eq!(Rule::NoteFile.check("a\u{7}").unwrap_err().to_string(), "contains control characters");
        assert_eq!(Rule::NoteFile.check("C:/x").unwrap_err().to_string(), "must be relative to the vault");
        assert_eq!(Rule::NoteFile.check("a/./b").unwrap_err().to_string(), "has an empty, `.` or `..` segment");
        assert_eq!(Rule::NoteFile.check(".git/x").unwrap_err().to_string(), "is inside a hidden folder");
    }

    #[test]
    fn vault_folder_and_plain_note_refuse_every_hidden_segment_drive_and_control_character() {
        let want = ["notes/a.md", "a..b.md", "  notes  "];
        assert_eq!(accepted(Rule::VaultFolder), want);
        assert_eq!(accepted(Rule::PlainNote), want);
        assert_eq!(accepted(Rule::ViewFolder), want);
        assert!(Rule::VaultFolder.accepts("Q1: Plans") && Rule::PlainNote.accepts("Imported/Q1: Plans.md"));
        assert_eq!(Rule::ViewFolder.check("Q1: Plans"), Err(PathError::NotRelative));
        assert_eq!(Rule::VaultFolder.check("C:/x"), Err(PathError::NotRelative));
        assert!(Rule::VaultFolder.accepts("Projects/v1..v2"), "two dots inside a name are not a step up");
        assert_eq!(Rule::VaultFolder.check(".quire"), Err(PathError::Hidden));
        assert_eq!(Rule::PlainNote.check(".quire/agents/x.md"), Err(PathError::Hidden));
    }

    #[test]
    fn bucket_prefix_allows_hidden_segments_and_colons() {
        assert_eq!(
            accepted(Rule::BucketPrefix),
            [
                "notes/a.md",
                "C:/x.md",
                "c:x.md",
                ".hidden/a.md",
                ".quire/x.json",
                ".QUIRE/x",
                "a/.git/x",
                "a:b.md",
                "a..b.md",
                "  notes  ",
                "x/...md"
            ]
        );
    }

    #[test]
    fn hide_entry_keeps_more_than_bucket_prefix_because_dropping_one_shows_more() {
        let hide = accepted(Rule::HideEntry);
        assert!(accepted(Rule::BucketPrefix).iter().all(|s| hide.contains(s)));
        assert!(hide.contains(&"a\u{7}b.md"));
        assert!(!hide.contains(&"a\\..\\b.md") && !hide.contains(&"a//b.md"));
    }

    #[test]
    fn inside_root_refuses_only_what_leaves_the_root() {
        assert_eq!(
            INPUTS.iter().copied().filter(|s| !Rule::InsideRoot.accepts(s)).collect::<Vec<_>>(),
            ["../x.md", "a/../b.md", "C:/x.md", "c:x.md", "/abs.md", "a:b.md"]
        );
        assert!(leaves_root("\\\\server\\share") && leaves_root("\\x") && !leaves_root("a\\b"));
    }

    #[test]
    fn import_entries_are_normalized_or_refused() {
        let ok: Vec<&str> = INPUTS.iter().copied().filter(|s| clean_import_entry(s, 255, 64).is_ok()).collect();
        assert_eq!(
            ok,
            [
                "notes/a.md",
                "a//b.md",
                "./a.md",
                ".hidden/a.md",
                ".quire/x.json",
                ".QUIRE/x",
                "a/.git/x",
                "a..b.md",
                "a/",
                "  notes  ",
                "a/./b",
                "x/...md"
            ]
        );
        assert_eq!(clean_import_entry("a\\b//./c.md", 255, 64).as_deref(), Ok("a/b/c.md"));
        assert_eq!(clean_import_entry("a\\..\\b.md", 255, 64), Err("a path that leaves the export (..)"));
        assert_eq!(clean_import_entry("x/NUL.txt", 255, 64), Err("a name Windows reserves"));
        assert_eq!(clean_import_entry("x/com1", 255, 64), Err("a name Windows reserves"));
        assert_eq!(clean_import_entry("abcd", 3, 64), Err("a name that is too long"));
        assert_eq!(clean_import_entry("a/b/c", 255, 1), Err("folders nested too deeply"));
        assert_eq!(clean_import_entry("./", 255, 64), Err("an empty name"));
    }
}
