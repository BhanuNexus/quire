// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use crate::codec::{Reader, Writer};

const ANCHOR: usize = 8;
const LITERAL: usize = 16;
const NEAR: [usize; 2] = [24, 256];
const FAR: usize = 64 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plain(Box<[u8]>);

impl Plain {
    pub(crate) fn of(plain: &str, src: &str) -> Self {
        let mut w = Writer::default();
        w.usize(plain.len());
        let (mut p, mut s) = (0, 0);
        let mut effort = src.len() * 64 + FAR;
        while p < plain.len() {
            let (literal, skip) = next_match(&plain[p..], &src[s..], &mut effort).unwrap_or((plain.len() - p, 0));
            let copied = shared(&plain[p + literal..], &src[s + skip..]);
            w.usize(skip);
            w.str(&plain[p..p + literal]);
            w.usize(copied);
            p += literal + copied;
            s += skip + copied;
        }
        Self(w.buf.into())
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> Self {
        Self(bytes.into())
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn text(&self, src: &str) -> String {
        self.start(src, usize::MAX)
    }

    pub fn start(&self, src: &str, at_least: usize) -> String {
        let mut r = Reader::new(&self.0);
        let mut out = String::with_capacity(r.usize().unwrap_or(0).min(at_least).min(src.len() * 2));
        let mut s = 0usize;
        while !r.is_empty() && out.len() < at_least {
            let part = (|| {
                let from = s.checked_add(r.usize()?)?;
                let literal = r.str()?;
                let to = from.checked_add(r.usize()?)?;
                Some((literal, src.get(from..to)?, to))
            })();
            let Some((literal, copied, to)) = part else { break };
            out.push_str(literal);
            out.push_str(copied);
            s = to;
        }
        out
    }
}

fn next_match(plain: &str, src: &str, effort: &mut usize) -> Option<(usize, usize)> {
    let mut literal = 0;
    while *effort > 0 {
        let rest = &plain[literal..];
        for within in NEAR {
            let mut best: Option<(usize, usize)> = None;
            for (i, _) in rest.char_indices().take(LITERAL) {
                if let Some(at) = find(&rest[i..], src, best.map_or(within, |b| b.1), effort) {
                    best = Some((literal + i, at));
                }
                if best.is_some_and(|b| b.1 <= i) {
                    break;
                }
            }
            if best.is_some() {
                return best;
            }
        }
        if let Some(at) = find(rest, src, FAR, effort) {
            return Some((literal, at));
        }
        literal += rest.char_indices().nth(LITERAL)?.0;
    }
    None
}

fn find(plain: &str, src: &str, within: usize, effort: &mut usize) -> Option<usize> {
    let hay = &src.as_bytes()[..src.len().min(within + ANCHOR)];
    let found = match plain.as_bytes().first_chunk::<ANCHOR>() {
        Some(needle) => hay.array_windows().position(|w| w == needle),
        None => src[..src.floor_char_boundary(hay.len())].find(plain),
    };
    *effort = effort.saturating_sub(found.unwrap_or(hay.len()));
    found
}

fn shared(a: &str, b: &str) -> usize {
    let same = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    a.floor_char_boundary(same)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(plain: &str, src: &str) -> usize {
        let kept = Plain::of(plain, src);
        assert_eq!(kept.text(src), plain);
        let start = kept.start(src, 10);
        assert!(plain.starts_with(&start) && start.len() >= plain.len().min(10), "{start:?}");
        kept.bytes().len()
    }

    #[test]
    fn any_text_comes_back_whatever_the_source() {
        let src = "---\ntitle: T\n---\n# Héading\n\nSome **bold** and\nwrapped [[Note|text]], `code` &amp; 字か.\n\n```\nskipped\n```\n- item\n- item\n";
        let plain = quire_markdown::extract(src).plain;
        round_trip(&plain, src);
        round_trip("", src);
        round_trip(&plain, "");
        round_trip("completely different 字", src);
        round_trip(src, src);
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % n as u64).expect("small")
        };
        let parts = ["a", "b ", "ab", "é", "字", "\n", "**", "[[", "]]", " ", "word ", "another "];
        for _ in 0..5_000 {
            let a: String = (0..next(60)).map(|_| parts[next(parts.len())]).collect();
            let b: String = (0..next(60)).map(|_| parts[next(parts.len())]).collect();
            round_trip(&a, &b);
        }
    }

    #[test]
    fn prose_costs_a_small_part_of_its_length() {
        let src =
            "Some **bold** prose that is\nwrapped at a [[Note|narrow]] width, and goes on for `a` while.\n\n- [ ] a task #tag\n".repeat(50);
        let plain = quire_markdown::extract(&src).plain;
        let kept = round_trip(&plain, &src);
        assert!(kept * 2 < plain.len(), "{kept} of {}", plain.len());
    }

    #[test]
    fn damaged_or_foreign_bytes_never_panic() {
        let src = "Some **bold** text, é\n\nand more";
        let kept = Plain::of(&quire_markdown::extract(src).plain, src);
        for cut in 0..kept.bytes().len() {
            Plain::from_bytes(&kept.bytes()[..cut]).text(src);
            for other in ["", "é", "Some", "ééééééééééééééééééé"] {
                kept.text(other);
            }
        }
        Plain::from_bytes(&[0xff; 40]).text(src);
    }
}
