// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

const CHARACTERS_WINDOWS_REFUSES: &[char] = &['<', '>', ':', '"', '\\', '|', '?', '*'];

const NAMES_WINDOWS_KEEPS_FOR_DEVICES: &[&str] = &["con", "prn", "aux", "nul", "conin$", "conout$"];

const LONGEST_NAME_IN_UTF16_UNITS_ON_WINDOWS: usize = 255;
const LONGEST_NAME_IN_BYTES_ON_UNIX: usize = 255;

pub fn windows_problem(path: &str) -> Option<String> {
    for part in path.split('/') {
        if let Some(c) = part.chars().find(|c| CHARACTERS_WINDOWS_REFUSES.contains(c) || c.is_control()) {
            let shown = if c.is_control() { "a control character".to_string() } else { format!("“{c}”") };
            return Some(format!("Windows doesn't allow {shown} in a name"));
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return Some("Windows doesn't allow a name that ends with a dot or a space".into());
        }
        let name = name_windows_compares_with_devices(part);
        if NAMES_WINDOWS_KEEPS_FOR_DEVICES.contains(&name.as_str()) || is_numbered_port(&name) {
            return Some(format!("“{name}” is a name Windows keeps for itself"));
        }
        if part.encode_utf16().count() > LONGEST_NAME_IN_UTF16_UNITS_ON_WINDOWS {
            return Some("the name is too long for this computer".into());
        }
    }
    None
}

fn name_windows_compares_with_devices(part: &str) -> String {
    let before_the_first_dot = part.split('.').next().unwrap_or_default();
    before_the_first_dot.trim_end_matches(' ').to_ascii_lowercase()
}

fn is_numbered_port(name: &str) -> bool {
    let Some(number) = name.strip_prefix("com").or_else(|| name.strip_prefix("lpt")) else { return false };
    let mut digits = number.chars();
    matches!(digits.next(), Some('1'..='9' | '¹' | '²' | '³')) && digits.next().is_none()
}

pub fn unix_problem(path: &str) -> Option<String> {
    for part in path.split('/') {
        if part.contains('\0') {
            return Some("a name can't contain a null character".into());
        }
        if part.len() > LONGEST_NAME_IN_BYTES_ON_UNIX {
            return Some("the name is too long for this computer".into());
        }
    }
    None
}

pub fn problem_here(path: &str) -> Option<String> {
    if cfg!(windows) { windows_problem(path) } else { unix_problem(path) }
}

pub fn fold_case(path: &str) -> String {
    path.chars()
        .map(|c| {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(one_letter), None) => one_letter,
                _ => c,
            }
        })
        .collect()
}

pub fn same_ignoring_case(a: &str, b: &str) -> bool {
    a == b || fold_case(a) == fold_case(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_refuses_these_names() {
        for bad in [
            "a:b.md",
            "Why?.md",
            "x*y.md",
            "<tag>.md",
            "a|b.md",
            "say \"hi\".md",
            "back\\slash.md",
            "Folder./Note.md",
            "Note.md.",
            "Note.md ",
            "trailing /Note.md",
            "aux.md",
            "AUX.md",
            "con",
            "Notes/nul.txt",
            "com1.md",
            "LPT9.md",
            "com¹.md",
            "aux .md",
            "tab\there.md",
        ] {
            assert!(windows_problem(bad).is_some(), "{bad} should be refused");
        }
    }

    #[test]
    fn windows_takes_these_names() {
        for good in [
            "Plan.md",
            "Notes/Plan.md",
            "auxiliary.md",
            "console.md",
            "com10.md",
            "com.md",
            "lpt.md",
            "a.b.c.md",
            "Résumé.md",
            "日本語.md",
            ".hidden.md",
        ] {
            assert_eq!(windows_problem(good), None, "{good}");
        }
    }

    #[test]
    fn long_names_are_refused_by_length_per_system() {
        let ascii = format!("{}.md", "a".repeat(252));
        assert_eq!(windows_problem(&ascii), None);
        assert_eq!(unix_problem(&ascii), None);
        let three_bytes_but_one_utf16_unit_a_letter = format!("{}.md", "語".repeat(100));
        assert_eq!(windows_problem(&three_bytes_but_one_utf16_unit_a_letter), None);
        assert!(unix_problem(&three_bytes_but_one_utf16_unit_a_letter).is_some());
        assert!(windows_problem(&format!("{}.md", "a".repeat(253))).is_some());
    }

    #[test]
    fn case_folding_matches_names_that_differ_only_in_capitals() {
        assert!(same_ignoring_case("Plan.md", "plan.md"));
        assert!(same_ignoring_case("Notes/PLAN.md", "notes/plan.md"));
        assert!(same_ignoring_case("Ärger.md", "ärger.md"));
        assert!(!same_ignoring_case("Plan.md", "Plan 2.md"));
        assert_eq!(fold_case("İ.md"), "İ.md", "a letter that lowers to two characters is kept");
    }

    #[cfg(windows)]
    #[test]
    fn this_windows_refuses_what_the_rules_say() {
        let dir = tempfile::tempdir().unwrap();
        for bad in ["Why?.md", "x*y.md", "<tag>.md", "a|b.md", "say \"hi\".md"] {
            assert!(windows_problem(bad).is_some());
            assert!(std::fs::write(dir.path().join(bad), "x").is_err(), "{bad} was written");
        }
        assert!(problem_here("a:b.md").is_some());
        std::fs::write(dir.path().join("Plan.md"), "one").unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("plan.md")).unwrap(), "one", "names that differ only in capitals are one file");
    }
}
