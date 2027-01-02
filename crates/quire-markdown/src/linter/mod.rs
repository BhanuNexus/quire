// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod analysis;
mod front;
mod options;
mod rules;
#[cfg(test)]
mod tests;

pub use options::{
    Emphasis, HeadingStyle, LineEndings, ListIndent, ListMarker, Options, RULES, Rule, Sort, TagsCase, TagsFormat, TwoSpace,
};

use analysis::{HeadingLevels, analyze, signature, split_lines};

#[derive(Debug, Clone, Copy, Default)]
pub struct Cx<'a> {
    pub stamp: &'a str,
    pub edited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub rule: &'static str,
    pub lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Outcome {
    pub text: String,
    pub fixes: Vec<Fix>,
    pub reverted: Vec<&'static str>,
    pub notes: Vec<String>,
}

impl Outcome {
    pub fn changed(&self, original: &str) -> bool {
        self.text != original
    }
}

fn changed_lines(a: &str, b: &str) -> usize {
    let (la, lb): (Vec<&str>, Vec<&str>) = (a.split_inclusive('\n').collect(), b.split_inclusive('\n').collect());
    let pre = la.iter().zip(&lb).take_while(|(x, y)| x == y).count();
    let suf = la[pre..].iter().rev().zip(lb[pre..].iter().rev()).take_while(|(x, y)| x == y).count();
    (la.len() - pre - suf).max(lb.len() - pre - suf)
}

fn step(cur: &mut String, name: &'static str, levels: HeadingLevels, f: &dyn Fn(&str) -> Option<String>, out: &mut Outcome) {
    let Some(new) = f(cur) else { return };
    if new == *cur {
        return;
    }
    if signature(cur, levels) != signature(&new, levels) {
        out.reverted.push(name);
        return;
    }
    out.fixes.push(Fix { rule: name, lines: changed_lines(cur, &new) });
    *cur = new;
}

pub fn lint(text: &str, opts: &Options, cx: &Cx<'_>) -> Outcome {
    let mut out = Outcome { text: text.to_string(), ..Outcome::default() };
    if has_lone_cr(text) {
        out.notes.push("The file has old Mac line endings (a lone CR); it was left alone".into());
        return out;
    }
    let eol = rules::dominant_eol(text);
    let mut cur = text.to_string();

    let first = analyze(&cur);
    if first.metadata_in_the_middle {
        out.notes.push(
            "The parser reads a front matter block in the middle of the note (a `---` line near the start); it was left alone".into(),
        );
        return out;
    }
    let parser_reads_front_matter = first.front.is_some();
    let opens_with_a_fence = cur.lines().next().is_some_and(|l| l.trim_end() == "---");
    if parser_reads_front_matter
        && (opts.front_matter
            || opts.tags_format != TagsFormat::Keep
            || opts.tags_case != TagsCase::Keep
            || !opts.front_matter_order.is_empty()
            || opts.front_matter_sort != Sort::Keep)
    {
        tidy_front(&mut cur, opts, &mut out);
    }
    if opts.heading_increment || opts.heading_start > 0 || opts.heading_style == HeadingStyle::Atx {
        step(&mut cur, "headings", HeadingLevels::Ignored, &|t| Some(rules::headings(t, &analyze(t), opts)), &mut out);
    }
    if opts.list_marker != ListMarker::Keep {
        step(&mut cur, "list-marker", HeadingLevels::Compared, &|t| Some(rules::list_marker(t, &analyze(t), opts)), &mut out);
    }
    if opts.list_indent != ListIndent::Keep {
        step(&mut cur, "list-indent", HeadingLevels::Compared, &|t| rules::list_indent(t, &analyze(t), opts), &mut out);
    }
    if opts.emphasis != Emphasis::Keep || opts.strong != Emphasis::Keep {
        step(&mut cur, "emphasis", HeadingLevels::Compared, &|t| Some(rules::emphasis(t, &analyze(t), opts)), &mut out);
    }
    if opts.link_spacing {
        step(&mut cur, "link-spacing", HeadingLevels::Compared, &|t| Some(rules::link_spacing(t, &analyze(t))), &mut out);
    }
    if opts.trailing_spaces {
        step(&mut cur, "trailing-spaces", HeadingLevels::Compared, &|t| Some(rules::trailing_spaces(t, &analyze(t), opts)), &mut out);
    }
    if opts.blank_lines {
        step(&mut cur, "blank-lines", HeadingLevels::Compared, &|t| Some(rules::blank_lines(t, &analyze(t), opts, eol)), &mut out);
    }
    if opts.final_newline {
        step(&mut cur, "final-newline", HeadingLevels::Compared, &|t| Some(rules::final_newline(t, &analyze(t), eol)), &mut out);
    }
    if opts.date_modified && !cx.stamp.is_empty() && opens_with_a_fence && !parser_reads_front_matter {
        out.notes.push("The front matter isn't read as front matter; \"date modified\" wasn't set".into());
    } else if opts.date_modified && !cx.stamp.is_empty() && (cx.edited || cur != text) {
        let before = cur.clone();
        match front::set_modified(&cur, &opts.date_modified_key, cx.stamp, eol) {
            front::Result::Same => {}
            front::Result::Changed(new) => {
                if signature(&before, HeadingLevels::Compared) == signature(&new, HeadingLevels::Compared) && analyze(&new).front.is_some()
                {
                    out.fixes.push(Fix { rule: "date-modified", lines: changed_lines(&before, &new) });
                    cur = new;
                    if (!opts.front_matter_order.is_empty() || opts.front_matter_sort != Sort::Keep)
                        && let front::Result::Changed(sorted) = front::tidy(&cur, opts)
                        && front::same_meaning(&cur, &sorted, opts)
                        && analyze(&sorted).front.is_some()
                    {
                        cur = sorted;
                    }
                } else {
                    out.reverted.push("date-modified");
                }
            }
            front::Result::Unreadable => out.notes.push("The front matter can't be read; \"date modified\" wasn't set".into()),
        }
    }
    if opts.line_endings != LineEndings::Keep {
        step(&mut cur, "line-endings", HeadingLevels::Compared, &|t| Some(rules::line_endings(t, opts.line_endings)), &mut out);
    }
    out.text = cur;
    out
}

fn tidy_front(cur: &mut String, opts: &Options, out: &mut Outcome) {
    if !front::is_valid_yaml(cur) {
        out.notes.push("The front matter isn't valid YAML; it was left alone".into());
        return;
    }
    match front::tidy(cur, opts) {
        front::Result::Same => {}
        front::Result::Changed(new) => {
            if front::same_meaning(cur, &new, opts) && analyze(&new).front.is_some() {
                out.fixes.push(Fix { rule: "front-matter", lines: changed_lines(cur, &new) });
                *cur = new;
            } else {
                out.reverted.push("front-matter");
            }
        }
        front::Result::Unreadable => out.notes.push("The front matter can't be read; it was left alone".into()),
    }
}

fn has_lone_cr(text: &str) -> bool {
    let b = text.as_bytes();
    b.iter().enumerate().any(|(i, c)| *c == b'\r' && b.get(i + 1) != Some(&b'\n'))
}

pub fn line_count(text: &str) -> usize {
    split_lines(text).len()
}
