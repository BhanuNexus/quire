// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::comment_count::{Language, comment_lines};

pub(crate) type LinesByArea = BTreeMap<String, usize>;

const AREAS_SPLIT_BY_SUBFOLDER: [&str; 3] = ["apps", "crates", "tools"];
const FIXTURE_FOLDERS: [&str; 3] = ["fixtures", "testdata", "regressions"];

pub(crate) fn root() -> Result<PathBuf, String> {
    Ok(PathBuf::from(git(Path::new("."), &["rev-parse", "--show-toplevel"])?.trim_end()))
}

pub(crate) fn comment_lines_by_area(root: &Path) -> Result<LinesByArea, String> {
    let listing = git(root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--deduplicate"])?;
    let mut lines = LinesByArea::new();
    for path in listing.split_terminator('\0').filter(|path| !is_fixture(path)) {
        let Some(language) = Language::of_path(path) else { continue };
        let file = root.join(path);
        if !file.exists() {
            continue;
        }
        let source = std::fs::read_to_string(&file).map_err(|error| format!("cannot read {path}: {error}"))?;
        *lines.entry(area_of(path)).or_default() += comment_lines(language, &source);
    }
    Ok(lines)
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
