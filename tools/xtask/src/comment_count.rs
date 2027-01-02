// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use std::collections::BTreeSet;

use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};

const LICENCE_MARK: &str = "SPDX-";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Language {
    Rust,
    HashComments,
    SlashComments,
}

impl Language {
    pub(crate) fn of_path(path: &str) -> Option<Self> {
        let name = path.rsplit('/').next()?;
        if name == "Dockerfile" {
            return Some(Self::HashComments);
        }
        match name.rsplit_once('.')?.1 {
            "rs" => Some(Self::Rust),
            "py" | "sh" | "toml" | "yml" | "yaml" => Some(Self::HashComments),
            "js" | "css" => Some(Self::SlashComments),
            _ => None,
        }
    }
}

pub(crate) fn comment_lines(language: Language, source: &str) -> usize {
    match language {
        Language::Rust => rust_comment_lines(source),
        Language::HashComments => source.lines().filter(|line| is_hash_comment(line.trim_start())).count(),
        Language::SlashComments => slash_comment_lines(source),
    }
}

fn rust_comment_lines(source: &str) -> usize {
    let mut commented = BTreeSet::new();
    let mut offset = 0;
    let mut line = 0;
    let mut last_code = TokenKind::Eof;
    let mut doc_attribute_may_follow = false;
    for token in tokenize(source, FrontmatterAllowed::No) {
        let end = offset + token.len as usize;
        let text = &source[offset..end];
        let last_line = line + text.matches('\n').count();
        match token.kind {
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => {
                if !text.contains(LICENCE_MARK) {
                    commented.extend(line..=last_line);
                }
            }
            TokenKind::Whitespace => {}
            kind => {
                if doc_attribute_may_follow && kind == TokenKind::Eq {
                    commented.insert(line);
                }
                doc_attribute_may_follow = text == "doc" && last_code == TokenKind::OpenBracket;
                last_code = kind;
            }
        }
        offset = end;
        line = last_line;
    }
    commented.len()
}

fn is_hash_comment(line: &str) -> bool {
    line.starts_with('#') && !is_read_by_a_tool(line) && !line.contains(LICENCE_MARK)
}

fn is_read_by_a_tool(line: &str) -> bool {
    ["#!", "# shellcheck ", "# syntax="].iter().any(|mark| line.starts_with(mark))
}

fn slash_comment_lines(source: &str) -> usize {
    let mut inside_block = false;
    source
        .lines()
        .filter(|line| {
            let line = line.trim();
            let opens_block = line.starts_with("/*");
            let commented = inside_block || opens_block || line.starts_with("//");
            if inside_block || opens_block {
                inside_block = !line.contains("*/");
            }
            commented && !line.contains(LICENCE_MARK)
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_of_rust_comment_counts_by_line() {
        let source = "//! crate\n/// item\nfn f() {} // trailing\n/* one\n two */\n";
        assert_eq!(comment_lines(Language::Rust, source), 5);
    }

    #[test]
    fn slashes_inside_strings_are_not_comments() {
        let source =
            "const A: &str = \"https://quire.example // no\";\nconst B: &str = r#\"/* no */ \"// no\" \"#;\nconst C: char = '\"';\n";
        assert_eq!(comment_lines(Language::Rust, source), 0);
    }

    #[test]
    fn a_doc_attribute_is_a_comment_in_disguise() {
        assert_eq!(comment_lines(Language::Rust, "#[doc = \"text\"]\nfn f() {}\n"), 1);
        assert_eq!(comment_lines(Language::Rust, "#[doc(hidden)]\nfn f() { let doc = 1; }\n"), 0);
    }

    #[test]
    fn two_comments_on_one_line_count_once() {
        assert_eq!(comment_lines(Language::Rust, "f(/* a */ 1, /* b */ 2);\n"), 1);
    }

    #[test]
    fn licence_headers_do_not_count() {
        assert_eq!(comment_lines(Language::Rust, "// SPDX-License-Identifier: AGPL-3.0-or-later\nfn f() {}\n"), 0);
        assert_eq!(comment_lines(Language::HashComments, "# SPDX-License-Identifier: AGPL-3.0-or-later\n"), 0);
    }

    #[test]
    fn lines_a_tool_reads_do_not_count() {
        assert_eq!(comment_lines(Language::HashComments, "#!/bin/sh\n# shellcheck disable=SC2086\n  # why\necho hi\n"), 1);
    }

    #[test]
    fn slash_comments_count_to_the_end_of_the_block() {
        assert_eq!(comment_lines(Language::SlashComments, "/* a\n b */\na { color: red }\n// c\n"), 3);
    }

    #[test]
    fn the_file_name_decides_the_language() {
        assert_eq!(Language::of_path("crates/a/src/lib.rs"), Some(Language::Rust));
        assert_eq!(Language::of_path("apps/a/Dockerfile"), Some(Language::HashComments));
        assert_eq!(Language::of_path("README.md"), None);
    }
}
