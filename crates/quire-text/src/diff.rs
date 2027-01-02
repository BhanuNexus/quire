// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;

use similar::algorithms::{Capture, Compact, Replace, myers};
pub use similar::{ChangeTag, DiffOp, DiffTag};

#[derive(Debug, Clone)]
pub struct LineDiff<'a> {
    old: Vec<&'a str>,
    new: Vec<&'a str>,
    ops: Vec<DiffOp>,
}

impl<'a> LineDiff<'a> {
    pub fn between(old: &'a str, new: &'a str) -> Self {
        let (old, new) = (lines_with_their_ends(old), lines_with_their_ends(new));
        let ops = diff_items(&old, &new);
        Self { old, new, ops }
    }

    pub fn ops(&self) -> &[DiffOp] {
        &self.ops
    }

    pub fn hunks(&self, context: usize) -> Vec<Vec<DiffOp>> {
        similar::group_diff_ops(self.ops.clone(), context)
    }

    pub fn lines_of(&self, op: &DiffOp) -> impl Iterator<Item = (ChangeTag, &'a str)> {
        let (tag, old, new) = op.as_tag_tuple();
        let (kept, gone, added) = match tag {
            DiffTag::Equal => (old, 0..0, 0..0),
            DiffTag::Delete | DiffTag::Insert | DiffTag::Replace => (0..0, old, new),
        };
        tagged(ChangeTag::Equal, &self.old[kept])
            .chain(tagged(ChangeTag::Delete, &self.old[gone]))
            .chain(tagged(ChangeTag::Insert, &self.new[added]))
    }

    pub fn all_lines(&self) -> impl Iterator<Item = (ChangeTag, &'a str)> {
        self.ops.iter().flat_map(|op| self.lines_of(op))
    }

    pub fn unified(&self, context: usize, old_name: &str, new_name: &str) -> String {
        let mut out = String::new();
        for hunk in self.hunks(context) {
            let (Some(first), Some(last)) = (hunk.first(), hunk.last()) else { continue };
            if out.is_empty() {
                out = format!("--- {old_name}\n+++ {new_name}\n");
            }
            let old = hunk_range(first.old_range().start..last.old_range().end);
            let new = hunk_range(first.new_range().start..last.new_range().end);
            writeln!(out, "@@ -{old} +{new} @@").expect("a String takes any text");
            for (tag, line) in hunk.iter().flat_map(|op| self.lines_of(op)) {
                write!(out, "{tag}{line}").expect("a String takes any text");
                if !line.ends_with(['\r', '\n']) {
                    out.push_str("\n\\ No newline at end of file\n");
                }
            }
        }
        out
    }
}

fn tagged<'a>(tag: ChangeTag, lines: &[&'a str]) -> impl Iterator<Item = (ChangeTag, &'a str)> {
    lines.iter().map(move |line| (tag, *line))
}

fn hunk_range(lines: Range<usize>) -> String {
    match lines.len() {
        0 => format!("{},0", lines.start),
        1 => (lines.start + 1).to_string(),
        len => format!("{},{len}", lines.start + 1),
    }
}

fn lines_with_their_ends(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(['\r', '\n']) {
        let end = if rest[at..].starts_with("\r\n") { at + 2 } else { at + 1 };
        let (line, after) = rest.split_at(end);
        lines.push(line);
        rest = after;
    }
    if !rest.is_empty() {
        lines.push(rest);
    }
    lines
}

pub fn diff_items(old: &[&str], new: &[&str]) -> Vec<DiffOp> {
    let mut number_of: HashMap<&str, usize> = HashMap::with_capacity(old.len());
    let mut numbers = Vec::with_capacity(old.len() + new.len());
    for &item in old.iter().chain(new) {
        let next = number_of.len();
        numbers.push(*number_of.entry(item).or_insert(next));
    }
    let (old, new) = numbers.split_at(old.len());
    let mut hook = Compact::new(Replace::new(Capture::new()), old, new);
    let Ok(()) = myers::diff(&mut hook, old, 0..old.len(), new, 0..new.len());
    hook.into_inner().into_inner().into_ops()
}

#[cfg(test)]
mod tests {
    use similar::{Algorithm, TextDiff, capture_diff_slices};

    use super::*;

    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            usize::try_from(self.0 % limit as u64).unwrap()
        }

        fn text(&mut self, lines: usize, different_lines: usize) -> String {
            let mut text = String::new();
            for _ in 0..lines {
                text.push_str(&self.below(different_lines).to_string());
                text.push_str(["\n", "\n", "\n", "\n", "\r\n", "\r", "é\n", "\n\n"][self.below(8)]);
            }
            if self.below(2) == 0 {
                text.push_str("the last line has no end");
            }
            text
        }

        fn edited(&mut self, text: &str, one_in: usize) -> String {
            let mut out = String::new();
            for line in text.split_inclusive('\n') {
                match self.below(one_in * 3) {
                    0 => {}
                    1 => out.push_str("changed\n"),
                    2 => {
                        out.push_str(line);
                        out.push_str(line);
                    }
                    _ => out.push_str(line),
                }
            }
            out
        }
    }

    fn assert_same_as_similar(old: &str, new: &str) {
        let (ours, theirs) = (LineDiff::between(old, new), TextDiff::from_lines(old, new));
        assert_eq!(ours.ops(), theirs.ops(), "{old:?} → {new:?}");
        let their_lines: Vec<_> = theirs.iter_all_changes().map(|c| (c.tag(), c.value())).collect();
        assert_eq!(ours.all_lines().collect::<Vec<_>>(), their_lines);
        for context in [0, 2, 3] {
            assert_eq!(ours.hunks(context), theirs.grouped_ops(context));
            let their_text = theirs.unified_diff().context_radius(context).header("a/Old", "b/New").to_string();
            assert_eq!(ours.unified(context, "a/Old", "b/New"), their_text);
        }
        let (old, new): (Vec<&str>, Vec<&str>) = (old.split_inclusive('\n').collect(), new.split_inclusive('\n').collect());
        assert_eq!(diff_items(&old, &new), capture_diff_slices(Algorithm::Myers, &old, &new));
    }

    #[test]
    fn a_line_diff_is_the_one_similar_makes_on_its_edge_cases() {
        for (old, new) in [
            ("", ""),
            ("", "a"),
            ("a", ""),
            ("a", "a\n"),
            ("a\n", "b"),
            ("a\r\nb\rc\n", "a\nb\rc"),
            ("\n\n\n", "\n\n"),
            ("same\n", "same\n"),
            ("a\nb\nc\n", "c\nb\na\n"),
        ] {
            assert_same_as_similar(old, new);
        }
    }

    #[test]
    fn a_line_diff_is_the_one_similar_makes_on_random_texts_of_every_size_it_treats_differently() {
        let mut random = Random(42);
        for (rounds, lines) in [(3000, 12), (300, 130), (40, 1500)] {
            for _ in 0..rounds {
                let different_lines = [3, 30, 100_000][random.below(3)];
                let old_len = random.below(lines);
                let old = random.text(old_len, different_lines);
                let one_in = [2, 10, 100][random.below(3)];
                let edited = random.edited(&old, one_in);
                let new_len = random.below(lines);
                let unrelated = random.text(new_len, different_lines);
                assert_same_as_similar(&old, &edited);
                assert_same_as_similar(&old, &unrelated);
            }
        }
    }
}
