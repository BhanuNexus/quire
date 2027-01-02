// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test"
)]
#![allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly")]

use quire_markdown::format::{self, Edit, Inline, List};
use quire_text::{Buffer, Selection};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap_or(0)
    }
}

const PIECES: &[&str] = &[
    "a",
    "bc",
    "word",
    " ",
    " ",
    "**",
    "*",
    "_",
    "~~",
    "==",
    "`",
    "$",
    "2*3",
    "\\*",
    "`a**b`",
    "$a*b*c$",
    "**bold**",
    "_it_",
    "*em*",
    "~~gone~~",
    "==mark==",
    "`code`",
    "$x^2$",
    "[t](u*r*l)",
    "[[Note]]",
    "#tag",
    "é",
    "日本語",
    "👍🏽",
    "\n",
    "\n",
    "\r\n",
    "- ",
    "1. ",
    "- [ ] ",
    "# ",
    "> ",
    "```\n",
    "```js\n",
    "$$\n",
    "$$a$$ text",
    "snake_case",
];

const PIECES_WITHOUT_LONE_MARKERS: &[&str] = &[
    "a",
    "bc",
    "word",
    " ",
    " ",
    " 2*3 ",
    " **bold** ",
    " _it_ ",
    " ~~gone~~ ",
    " ==mark== ",
    " `code` ",
    " $x^2$ ",
    " [t](u) ",
    " [[Note]] ",
    " #tag ",
    "é",
    "日本語",
    "👍🏽",
    "\n",
    "\n\n",
    "\r\n",
    "- ",
    "1. ",
    "- [ ] ",
    "# ",
    "> ",
    " snake_case ",
];

fn doc(rng: &mut Rng) -> String {
    doc_of(rng, PIECES)
}

fn doc_of(rng: &mut Rng, pieces: &[&str]) -> String {
    let n = 1 + rng.below(14);
    let crlf = rng.below(3) == 0;
    let mut s = String::new();
    for _ in 0..n {
        let p = pieces[rng.below(pieces.len())];
        if crlf && p.ends_with('\n') && !p.ends_with("\r\n") {
            s.push_str(&p.replace('\n', "\r\n"));
        } else {
            s.push_str(p);
        }
    }
    s
}

fn selections(rng: &mut Rng, len: usize) -> Vec<Selection> {
    let k = 1 + rng.below(3);
    (0..k)
        .map(|_| {
            let a = rng.below(len + 1);
            if rng.below(2) == 0 { Selection::cursor(a) } else { Selection::new(a, rng.below(len + 1)) }
        })
        .collect()
}

fn is_fence(line: &str) -> bool {
    let t = line.trim_end_matches('\r');
    t == "$$" || (t.starts_with("```") && !t[3..].contains('`'))
}

fn kept(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|l| if is_fence(l) { String::new() } else { l.trim_end_matches('\r').chars().filter(|c| !"*_~=`$".contains(*c)).collect() })
        .filter(|l| !l.is_empty())
        .collect()
}

fn crlf_kept(text: &str, out: &str) -> bool {
    let lone_lf = |t: &str| t.replace("\r\n", "").contains('\n');
    !text.contains('\n') || lone_lf(text) || !lone_lf(out)
}

fn apply(text: &str, edit: Option<Edit>) -> (String, Option<Vec<Selection>>) {
    let mut buf = Buffer::from(text);
    match edit {
        Some((tx, sels)) => {
            tx.apply(&mut buf).expect("a toggle's edit applies");
            (buf.to_string(), Some(sels))
        }
        None => (text.to_string(), None),
    }
}

type Toggle = (&'static str, fn(&Buffer, &[Selection]) -> Option<Edit>);

const INLINE: &[Toggle] = &[
    ("bold", |b, s| format::toggle_inline(b, s, Inline::Bold)),
    ("italic", |b, s| format::toggle_inline(b, s, Inline::Italic)),
    ("strike", |b, s| format::toggle_inline(b, s, Inline::Strike)),
    ("highlight", |b, s| format::toggle_inline(b, s, Inline::Highlight)),
    ("code", |b, s| format::toggle_inline(b, s, Inline::Code)),
    ("math", |b, s| format::toggle_inline(b, s, Inline::Math)),
    ("code block", format::toggle_code_block),
    ("math block", format::toggle_math_block),
];

const OTHERS: &[Toggle] = &[
    ("heading", |b, s| format::set_heading(b, s, 2)),
    ("bullets", |b, s| format::toggle_list(b, s, List::Bullet)),
    ("numbers", |b, s| format::toggle_list(b, s, List::Numbered)),
    ("quote", format::toggle_quote),
    ("task", format::toggle_task),
    ("callout", |b, s| format::toggle_callout(b, s, "note")),
    ("link", format::toggle_link),
    ("wikilink", format::toggle_wikilink),
    ("footnote", format::insert_footnote),
    ("rule", format::insert_rule),
    ("table", format::insert_table),
];

#[test]
fn toggles_only_add_or_remove_markup() {
    let mut rng = Rng(0x5eed_0011);
    for case in 0..10_000 {
        let text = doc(&mut rng);
        let buf = Buffer::from(text.as_str());
        let sels = selections(&mut rng, buf.len_chars() + 2);
        for (name, f) in INLINE {
            let (out, _) = apply(&text, f(&buf, &sels));
            assert_eq!(kept(&out), kept(&text), "case {case}: {name} on {text:?} with {sels:?} gave {out:?}");
            assert!(crlf_kept(&text, &out), "case {case}: {name} on {text:?} with {sels:?} broke CRLF: {out:?}");
        }
        for (name, f) in OTHERS {
            let (out, _) = apply(&text, f(&buf, &sels));
            let may_drop_text = ["link", "numbers", "bullets"].contains(name);
            if may_drop_text {
                continue;
            }
            let mut got = out.chars().filter(|c| c.is_alphabetic());
            assert!(
                text.chars().filter(|c| c.is_alphabetic()).all(|c| got.any(|g| g == c)),
                "case {case}: {name} lost text from {text:?} ({sels:?}): {out:?}"
            );
        }
    }
}

#[test]
fn toggling_twice_gives_the_original_back() {
    let mut rng = Rng(0x0011_7066);
    let mut checked = 0;
    for case in 0..20_000 {
        let text = doc_of(&mut rng, PIECES_WITHOUT_LONE_MARKERS);
        let buf = Buffer::from(text.as_str());
        let chars: Vec<char> = text.chars().collect();
        let words: Vec<(usize, usize)> = {
            let mut v = Vec::new();
            let mut i = 0;
            while i < chars.len() {
                if chars[i].is_alphanumeric() {
                    let s = i;
                    while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                        i += 1;
                    }
                    v.push((s, i));
                } else {
                    i += 1;
                }
            }
            v
        };
        if words.is_empty() {
            continue;
        }
        let (ws, we) = words[rng.below(words.len())];
        let marker = |i: Option<usize>| i.and_then(|i| chars.get(i)).is_some_and(|c| "*_~=`$\\[]()".contains(*c));
        let ambiguous_to_markdown = marker(ws.checked_sub(1)) || marker(Some(we));
        if ambiguous_to_markdown {
            continue;
        }
        let sels = if rng.below(2) == 0 { vec![Selection::cursor(ws + rng.below(we - ws + 1))] } else { vec![Selection::new(ws, we)] };
        for (name, f) in INLINE.iter().chain(&OTHERS[..1]).chain(&OTHERS[3..4]) {
            let (once, after) = apply(&text, f(&buf, &sels));
            let Some(after) = after else { continue };
            let unwrapped = once.chars().count() <= text.chars().count();
            if unwrapped {
                continue;
            }
            let level_was_set_not_toggled = *name == "heading" && buf.line(buf.char_to_line(ws)).starts_with('#');
            if level_was_set_not_toggled {
                continue;
            }
            let may_pair_with_its_own_fence = name.ends_with("block") && text.split('\n').any(is_fence);
            if may_pair_with_its_own_fence {
                continue;
            }
            let (twice, _) = apply(&once, f(&Buffer::from(once.as_str()), &after));
            assert_eq!(twice, text, "case {case}: {name} twice on {text:?} with {sels:?} (once: {once:?}, {after:?})");
            checked += 1;
        }
    }
    assert!(checked > 10_000, "only {checked} cases were checked");
}
