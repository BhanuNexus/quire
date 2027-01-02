// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use std::fs;
use std::path::{Path, PathBuf};

const SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
const FOLDERS_THAT_DEFINE_THE_LOOK: [&str; 2] = ["design", "visual"];

const CALLS_THAT_TAKE_A_TOKEN: [(&str, &str); 10] = [
    (".size(", "font"),
    ("FontId::proportional(", "font"),
    ("FontId::monospace(", "font"),
    (".add_space(", "space"),
    ("Margin::same(", "inset"),
    ("Margin::symmetric(", "inset"),
    (".inner_margin(", "inset"),
    (".outer_margin(", "inset"),
    (".corner_radius(", "radius"),
    ("Stroke::new(", "stroke"),
];

fn rust_files(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).expect("the source folder is readable").flatten() {
        let path = entry.path();
        if path.is_dir() {
            if !FOLDERS_THAT_DEFINE_THE_LOOK.iter().any(|name| path.ends_with(name)) {
                rust_files(&path, found);
            }
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

fn starts_with_a_measure(argument: &str) -> bool {
    argument.starts_with(|c: char| c.is_ascii_digit() && c != '0')
}

fn tokens_replaced_by_numbers(line: &str) -> impl Iterator<Item = &'static str> {
    CALLS_THAT_TAKE_A_TOKEN
        .into_iter()
        .filter(move |(call, _)| line.match_indices(call).any(|(at, _)| starts_with_a_measure(&line[at + call.len()..])))
        .map(|(_, token)| token)
}

#[test]
fn sizes_and_spaces_come_from_the_design_tokens() {
    let mut files = Vec::new();
    rust_files(Path::new(SOURCE), &mut files);
    let mut literals = Vec::new();
    for file in &files {
        let source = fs::read_to_string(file).expect("a source file is text");
        let shipped = source.split("#[cfg(test)]\nmod ").next().unwrap_or_default();
        let name = file.strip_prefix(SOURCE).unwrap_or(file).display();
        for (number, line) in shipped.lines().enumerate() {
            for token in tokens_replaced_by_numbers(line) {
                literals.push(format!("{name}:{}: use crate::design::tokens::{token}: {}", number + 1, line.trim()));
            }
        }
    }
    assert!(literals.is_empty(), "{}", literals.join("\n"));
}
