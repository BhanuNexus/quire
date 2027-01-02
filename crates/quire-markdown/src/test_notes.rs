// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use proptest::prelude::*;

pub(crate) fn cases(at_least: u32) -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse::<u32>().ok()).map_or(at_least, |n| n.max(at_least))
}

pub(crate) fn fixture_notes() -> Vec<String> {
    fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|e| e == "md") {
                out.push(std::fs::read_to_string(&p).unwrap());
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut out = Vec::new();
    walk(&root.join("sample-vault"), &mut out);
    out.push(std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/design-note.md")).unwrap());
    assert!(out.len() > 5, "the fixture notes were not found");
    out
}

pub(crate) fn open_brackets(n: usize) -> String {
    "[".repeat(n)
}

pub(crate) fn open_links(n: usize) -> String {
    "[[x\n".repeat(n)
}

pub(crate) fn open_marks(n: usize) -> String {
    "== a ".repeat(n / 5)
}

pub(crate) fn nearly_all_verbatim_note(bytes: usize) -> String {
    use std::fmt::Write as _;
    let mut s = String::from("---\ntitle: Dense\n---\n");
    let mut i = 0;
    while s.len() < bytes {
        write!(s, "`c{i}` ==m{i}== @k{i} [[n{i}]] ^b{i}\n\n```\nx\n```\n$$\ny ^2\n$$\n> [!note] T{i}\ntext ^i{i}\n\nQ{i}\n?\nA{i}\n\n")
            .unwrap();
        i += 1;
    }
    s
}

pub(crate) fn note_lines() -> impl Strategy<Value = String> {
    let line = prop::sample::select(vec![
        "",
        "",
        "---",
        "title: x",
        "text",
        "text ^id1",
        "^id2",
        "x ^id-3 ",
        "- item ^id4",
        "```",
        "```rust",
        "~~~",
        "$$",
        "x ^2 $$",
        "    indented ^id5",
        "\tcode",
        "> [!note] Title",
        "> [!warning]- Folded ^id6",
        "> body ^id7",
        "Question",
        "?",
        "Answer",
        "Q :: A",
        "a {{c1::cloze}} b",
        "==mark== and `code ==x==`",
        "@key and [@key, p. 1] and [[link]]",
        "[[open",
        "see [[a]] and [[b",
        "[x](u) `a` <b>h</b> ![[e]]",
        "a\r",
    ]);
    prop::collection::vec(line, 0..40).prop_map(|v| v.join("\n"))
}
