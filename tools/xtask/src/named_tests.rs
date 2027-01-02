// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeSet;

const MARK_OF_A_RULE_HELD_BY_TESTS: &str = "[test]";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Missing {
    pub(crate) guide: String,
    pub(crate) name: String,
}

pub(crate) struct Code {
    functions_and_modules: BTreeSet<String>,
    files: Vec<String>,
}

impl Code {
    pub(crate) fn new<'a>(files: impl IntoIterator<Item = (String, &'a str)>) -> Self {
        let mut code = Self { functions_and_modules: BTreeSet::new(), files: Vec::new() };
        for (path, source) in files {
            code.functions_and_modules.extend(names_of_functions_and_modules(source).map(str::to_owned));
            code.files.push(path);
        }
        code
    }

    fn has(&self, name: &str) -> bool {
        if is_a_rust_file(name) {
            return self.files.iter().any(|file| file == name || file.ends_with(&format!("/{name}")));
        }
        match name.split_once('*') {
            Some((start, end)) => self.functions_and_modules.iter().any(|known| known.starts_with(start) && known.ends_with(end)),
            None => self.functions_and_modules.contains(name),
        }
    }
}

pub(crate) fn missing(guide: &str, text: &str, code: &Code) -> Vec<Missing> {
    let mut names: Vec<&str> = claims(text).flat_map(quoted).filter(|name| names_a_test(name)).collect();
    names.sort_unstable();
    names.dedup();
    names.into_iter().filter(|name| !code.has(name)).map(|name| Missing { guide: guide.to_owned(), name: name.to_owned() }).collect()
}

fn claims(text: &str) -> impl Iterator<Item = &str> {
    text.split(MARK_OF_A_RULE_HELD_BY_TESTS).skip(1).map(|after| {
        let ends = ["\n- ", "\n\n", "\n#", "\n|", " ["];
        &after[..ends.iter().filter_map(|end| after.find(end)).min().unwrap_or(after.len())]
    })
}

fn quoted(text: &str) -> impl Iterator<Item = &str> {
    text.split('`').skip(1).step_by(2)
}

fn names_a_test(name: &str) -> bool {
    let is_a_file = is_a_rust_file(name) && !name.contains(' ');
    let is_a_function = name.contains('_') && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '*'));
    is_a_file || is_a_function
}

fn is_a_rust_file(name: &str) -> bool {
    std::path::Path::new(name).extension().is_some_and(|extension| extension == "rs")
}

fn names_of_functions_and_modules(source: &str) -> impl Iterator<Item = &str> {
    ["fn ", "mod "].into_iter().flat_map(|keyword| source.match_indices(keyword)).map(|(at, word)| {
        let after = &source[at + word.len()..];
        &after[..after.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(after.len())]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code() -> Code {
        Code::new([("crates/quire-base/src/fs/tests.rs".to_owned(), "#[test]\nfn a_link_is_kept() {}\nfn skips_links() {}\n")])
    }

    fn names_missing_in(text: &str) -> Vec<String> {
        missing("AGENTS.md", text, &code()).into_iter().map(|missing| missing.name).collect()
    }

    #[test]
    fn a_renamed_test_is_found_wherever_the_rule_names_it() {
        let guide = "- Keep links. [test] `a_link_is_kept`,\n  `a_link_was_kept` (`fs/tests.rs`)\n- Next `not_a_claim`.";
        assert_eq!(names_missing_in(guide), ["a_link_was_kept"]);
    }

    #[test]
    fn files_and_patterns_are_looked_up_too() {
        assert_eq!(names_missing_in("[test] the `skips_*` tests in `fs/tests.rs`"), Vec::<String>::new());
        assert_eq!(names_missing_in("[test] `keeps_*` in `tests/fs.rs`"), ["keeps_*", "tests/fs.rs"]);
    }

    #[test]
    fn code_that_is_no_test_and_rules_held_by_review_are_left_alone() {
        assert_eq!(
            names_missing_in("`gone_test` [review only]. [test] `ToolRegistry::standard()` and `quire-mcp` [lint] `gone_lint`"),
            Vec::<String>::new()
        );
    }
}
