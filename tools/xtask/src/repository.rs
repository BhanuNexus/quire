// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::comment_count::{Language, comment_lines};
use crate::{named_tests, rust_code};

pub(crate) type LinesByArea = BTreeMap<String, usize>;

const AREAS_SPLIT_BY_SUBFOLDER: [&str; 3] = ["apps", "crates", "tools"];
const GUIDES: [&str; 2] = ["*AGENTS.md", "*DECISIONS.md"];
const FIXTURE_FOLDERS: [&str; 3] = ["fixtures", "testdata", "regressions"];

pub(crate) fn root() -> Result<PathBuf, String> {
    Ok(PathBuf::from(git(Path::new("."), &["rev-parse", "--show-toplevel"])?.trim_end()))
}

pub(crate) fn comment_lines_by_area(root: &Path) -> Result<LinesByArea, String> {
    let listing = git(root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--deduplicate"])?;
    let mut lines = LinesByArea::new();
    for path in listing.split_terminator('\0').filter(|path| !is_fixture(path)) {
        let Some(language) = Language::of_path(path) else { continue };
        if root.join(path).exists() {
            *lines.entry(area_of(path)).or_default() += comment_lines(language, &read(root, path)?);
        }
    }
    Ok(lines)
}

pub(crate) fn strip_rust_comments(root: &Path, folder: &str) -> Result<usize, String> {
    let listing = git(root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--deduplicate", "--", folder])?;
    let mut stripped = 0;
    for path in listing.split_terminator('\0').filter(|path| Language::of_path(path) == Some(Language::Rust) && !is_fixture(path)) {
        let source = read(root, path)?;
        let bare = rust_code::without_comments(&source);
        if bare != source {
            write(root, path, &bare)?;
            stripped += 1;
        }
    }
    Ok(stripped)
}

pub(crate) fn rust_files_with_changed_code(root: &Path, since: &str) -> Result<Vec<String>, String> {
    let listing = git(root, &["diff", "--name-only", "--no-renames", "-z", since, "--", "*.rs"])?;
    let mut changed = Vec::new();
    for path in listing.split_terminator('\0') {
        let before = git(root, &["show", &format!("{since}:{path}")]);
        let same = before.is_ok_and(|before| read(root, path).is_ok_and(|now| rust_code::is_same_code(&before, &now)));
        if !same {
            changed.push(path.to_owned());
        }
    }
    Ok(changed)
}

pub(crate) fn tests_named_but_missing(root: &Path) -> Result<Vec<named_tests::Missing>, String> {
    let sources: Vec<(String, String)> =
        files(root, "*.rs")?.into_iter().map(|path| read(root, &path).map(|source| (path, source))).collect::<Result<_, _>>()?;
    let code = named_tests::Code::new(sources.iter().map(|(path, source)| (path.clone(), source.as_str())));
    let mut missing = Vec::new();
    for pattern in GUIDES {
        for guide in files(root, pattern)? {
            missing.extend(named_tests::missing(&guide, &read(root, &guide)?, &code));
        }
    }
    Ok(missing)
}

pub(crate) fn files(root: &Path, pattern: &str) -> Result<Vec<String>, String> {
    Ok(git(root, &["ls-files", "-z", "--", pattern])?.split_terminator('\0').map(str::to_owned).collect())
}

pub(crate) fn files_changed_since_branching(root: &Path, from: &str) -> Result<Vec<String>, String> {
    let branched_at = git(root, &["merge-base", from, "HEAD"])?;
    let committed_or_edited = git(root, &["diff", "--name-only", "--no-renames", "-z", branched_at.trim_end()])?;
    let not_added_yet = git(root, &["ls-files", "-z", "--others", "--exclude-standard"])?;
    Ok(committed_or_edited.split_terminator('\0').chain(not_added_yet.split_terminator('\0')).map(str::to_owned).collect())
}

fn read(root: &Path, path: &str) -> Result<String, String> {
    std::fs::read_to_string(root.join(path)).map_err(|error| format!("cannot read {path}: {error}"))
}

#[expect(clippy::disallowed_methods, reason = "a repository tool, never shipped: git keeps the old file")]
pub(crate) fn write(root: &Path, path: &str, text: &str) -> Result<(), String> {
    std::fs::write(root.join(path), text).map_err(|error| format!("cannot write {path}: {error}"))
}

fn is_fixture(path: &str) -> bool {
    path.split('/').any(|folder| FIXTURE_FOLDERS.contains(&folder))
}

fn area_of(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    match parts.as_slice() {
        [top, sub, _, ..] if AREAS_SPLIT_BY_SUBFOLDER.contains(top) => format!("{top}/{sub}"),
        [top, _, ..] => (*top).to_owned(),
        _ => "top level".to_owned(),
    }
}

#[expect(clippy::disallowed_methods, reason = "a repository tool, never shipped: git lists the files")]
fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git").current_dir(folder).args(args).output().map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim_end()));
    }
    String::from_utf8(output.stdout).map_err(|error| format!("git printed a name that is not UTF-8: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_crate_and_app_is_its_own_area() {
        assert_eq!(area_of("crates/quire-base/src/lib.rs"), "crates/quire-base");
        assert_eq!(area_of("apps/quire-cli/Cargo.toml"), "apps/quire-cli");
    }

    #[test]
    fn other_folders_are_one_area_each() {
        assert_eq!(area_of(".github/workflows/ci.yml"), ".github");
        assert_eq!(area_of("packaging/linux/package.sh"), "packaging");
        assert_eq!(area_of("Cargo.toml"), "top level");
    }

    #[test]
    fn fixtures_are_data_not_code() {
        assert!(is_fixture("crates/quire-import/tests/fixtures/web/code.js"));
        assert!(!is_fixture("crates/quire-import/tests/web.rs"));
    }
}
