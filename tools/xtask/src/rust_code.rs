// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};

const LICENCE_MARK: &str = "SPDX-";

pub(crate) struct Token<'a> {
    pub kind: TokenKind,
    pub text: &'a str,
}

impl Token<'_> {
    pub(crate) fn is_removable_comment(&self) -> bool {
        self.is_comment() && !self.text.contains(LICENCE_MARK)
    }

    const fn is_comment(&self) -> bool {
        matches!(self.kind, TokenKind::LineComment { .. } | TokenKind::BlockComment { .. })
    }

    const fn is_code(&self) -> bool {
        !self.is_comment() && !matches!(self.kind, TokenKind::Whitespace)
    }

    const fn closes_a_group(&self) -> bool {
        matches!(self.kind, TokenKind::CloseParen | TokenKind::CloseBrace | TokenKind::CloseBracket)
    }
}

pub(crate) fn tokens(source: &str) -> impl Iterator<Item = Token<'_>> {
    let mut rest = source;
    tokenize(source, FrontmatterAllowed::No).map(move |token| {
        let (text, after) = rest.split_at(token.len as usize);
        rest = after;
        Token { kind: token.kind, text }
    })
}

pub(crate) fn without_comments(source: &str) -> String {
    let mut kept = String::with_capacity(source.len());
    let mut comment_stood_alone = false;
    for token in tokens(source) {
        if token.is_removable_comment() {
            let line_so_far = kept.rsplit('\n').next().unwrap_or_default();
            comment_stood_alone = line_so_far.trim().is_empty();
            kept.truncate(kept.trim_end_matches([' ', '\t']).len());
            continue;
        }
        let text = if comment_stood_alone { token.text.strip_prefix('\n').unwrap_or(token.text) } else { token.text };
        comment_stood_alone = false;
        kept.push_str(text);
    }
    kept
}

pub(crate) fn is_same_code(one: &str, other: &str) -> bool {
    code_without_trailing_commas(one) == code_without_trailing_commas(other)
}

fn code_without_trailing_commas(source: &str) -> Vec<&str> {
    let mut code: Vec<&str> = Vec::new();
    for token in tokens(source).filter(Token::is_code) {
        if token.closes_a_group() && code.last() == Some(&",") {
            code.pop();
        }
        code.push(token.text);
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comment_on_its_own_line_takes_the_line_with_it() {
        assert_eq!(without_comments("/// Doc.\n#[test]\nfn f() {\n    // why\n    g();\n}\n"), "#[test]\nfn f() {\n    g();\n}\n");
    }

    #[test]
    fn a_trailing_comment_leaves_its_code() {
        assert_eq!(without_comments("f(); // why\ng(/* a */ 1);\n"), "f();\ng( 1);\n");
    }

    #[test]
    fn strings_and_licence_headers_are_kept() {
        let source = "// SPDX-License-Identifier: AGPL-3.0-or-later\nconst A: &str = \"// not a comment\";\n";
        assert_eq!(without_comments(source), source);
    }

    #[test]
    fn removing_comments_never_changes_the_code() {
        for source in
            [include_str!("rust_code.rs"), include_str!("main.rs"), "//! a\n\n/* b */ fn f(a: u8 /* c */, b: u8) -> u8 { a / b } // d"]
        {
            assert!(is_same_code(source, &without_comments(source)));
        }
    }

    #[test]
    fn layout_is_not_code_but_every_word_is() {
        assert!(is_same_code("f(\n    a,\n    b,\n);", "f(a, b);"));
        assert!(!is_same_code("f(a, b);", "f(b, a);"));
        assert!(!is_same_code("f(a, b);", "f(a b);"));
    }
}
