// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::Path;

use quire_app::vault::NotePath;

fn in_nfc_and_lower_case(s: &str) -> String {
    quire_agent::canonical_path(&NotePath::new(s)).map_or_else(|_| s.to_lowercase(), |p| p.as_str().to_lowercase())
}

enum Found {
    Exactly,
    DiffersInCaseOrUnicodeForm(String),
    Nowhere,
}

fn find(vault: &Path, folder: &str) -> Found {
    let mut at = vault.to_path_buf();
    let mut near: Vec<String> = Vec::new();
    let mut exact = true;
    for seg in folder.trim_end_matches('/').split('/').filter(|s| !s.is_empty()) {
        let names: Vec<String> = std::fs::read_dir(&at).map_or_default(|r| {
            r.flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().to_str().map(str::to_string)).collect()
        });
        let found = if names.iter().any(|n| n == seg) {
            seg.to_string()
        } else if let Some(n) = names.iter().find(|n| in_nfc_and_lower_case(n) == in_nfc_and_lower_case(seg)) {
            exact = false;
            n.clone()
        } else {
            return Found::Nowhere;
        };
        at.push(&found);
        near.push(found);
    }
    if exact { Found::Exactly } else { Found::DiffersInCaseOrUnicodeForm(format!("{}/", near.join("/"))) }
}

pub(crate) fn warnings(vault: &Path, flag: &str, folders: &[String]) -> Vec<String> {
    folders
        .iter()
        .filter_map(|f| match find(vault, f) {
            Found::Exactly => None,
            Found::DiffersInCaseOrUnicodeForm(near) => Some(format!(
                "warning: {flag} “{f}” matches no folder here; did you mean “{near}”? Folder names are compared exactly, letter case included."
            )),
            Found::Nowhere => Some(format!("warning: {flag} “{f}” matches no folder in {} (yet).", vault.display())),
        })
        .collect()
}

pub(crate) fn warn(vault: &Path, only: &[String], exclude: &[String]) {
    for w in warnings(vault, "--only", only).into_iter().chain(warnings(vault, "--exclude", exclude)) {
        eprintln!("{w}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mistyped_folder_is_named_with_the_one_meant() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Journal/2026")).unwrap();
        std::fs::create_dir_all(dir.path().join("Café")).unwrap();
        std::fs::write(dir.path().join("Notes.md"), "x").unwrap();
        assert_eq!(warnings(dir.path(), "--exclude", &["Journal/".into(), "Journal/2026/".into()]), Vec::<String>::new());
        let w = warnings(dir.path(), "--exclude", &["journal/".into()]);
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("did you mean “Journal/”") && w[0].contains("letter case"), "{w:?}");
        let w = warnings(dir.path(), "--exclude", &["JOURNAL/2026/".into()]);
        assert!(w[0].contains("“Journal/2026/”"), "{w:?}");
        let another_unicode_form = "Cafe\u{301}/";
        let w = warnings(dir.path(), "--only", &[another_unicode_form.into()]);
        assert!(w[0].contains("did you mean") && w[0].starts_with("warning: --only"), "{w:?}");
        let w = warnings(dir.path(), "--exclude", &["Private/".into(), "Notes.md/".into()]);
        assert_eq!(w.len(), 2);
        assert!(w.iter().all(|x| x.contains("matches no folder in")), "{w:?}");
    }
}
