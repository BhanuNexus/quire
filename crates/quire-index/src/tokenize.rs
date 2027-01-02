// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

use crate::words::each_word;

const fn is_diacritic(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

const fn decomposes(c: char) -> bool {
    matches!(c as u32, 0x00A0..=0x2FFF | 0xFB00..=0xFB4F | 0xFF00..=0xFFEF)
}

const fn letter_nfkd_keeps(c: char) -> Option<&'static str> {
    Some(match c {
        'ß' | 'ẞ' => "ss",
        'æ' | 'Æ' => "ae",
        'œ' | 'Œ' => "oe",
        'ø' | 'Ø' => "o",
        'ł' | 'Ł' => "l",
        'đ' | 'Đ' => "d",
        'ı' => "i",
        _ => return None,
    })
}

fn fold_char(c: char, emit: &mut impl FnMut(char)) {
    if c.is_ascii() {
        emit(c.to_ascii_lowercase());
        return;
    }
    let mut one = |d: char| {
        if is_diacritic(d) {
            return;
        }
        for l in d.to_lowercase() {
            if is_diacritic(l) {
                continue;
            }
            match letter_nfkd_keeps(l) {
                Some(s) => s.chars().for_each(&mut *emit),
                None => emit(l),
            }
        }
    };
    if let Some(s) = letter_nfkd_keeps(c) {
        s.chars().for_each(&mut *emit);
    } else if decomposes(c) {
        unicode_normalization::char::decompose_compatible(c, &mut one);
    } else {
        one(c);
    }
}

pub fn fold(s: &str) -> (String, Vec<u32>) {
    let mut out = String::with_capacity(s.len());
    let mut map = Vec::with_capacity(s.len());
    for (i, c) in s.chars().enumerate() {
        let i = u32::try_from(i).unwrap_or(u32::MAX);
        fold_char(c, &mut |f| {
            out.push(f);
            map.push(i);
        });
    }
    (out, map)
}

pub fn fold_str(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        fold_char(c, &mut |f| out.push(f));
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Folded {
    pub text: String,
    origin: Vec<(u32, u32)>,
}

impl Folded {
    pub fn new(s: &str) -> Self {
        if s.is_ascii() {
            return Self { text: s.to_ascii_lowercase(), origin: Vec::new() };
        }
        let mut text = String::with_capacity(s.len());
        let mut origin = Vec::with_capacity(s.len());
        for (at, c) in s.char_indices() {
            let span = (u32::try_from(at).unwrap_or(u32::MAX), u32::try_from(at + c.len_utf8()).unwrap_or(u32::MAX));
            fold_char(c, &mut |f| {
                text.push(f);
                origin.extend(std::iter::repeat_n(span, f.len_utf8()));
            });
        }
        Self { text, origin }
    }

    pub fn original(&self, r: Range<usize>) -> Range<usize> {
        if self.origin.is_empty() {
            let end = self.text.len();
            return r.start.min(end)..r.end.min(end).max(r.start.min(end));
        }
        let Some(&(start, _)) = self.origin.get(r.start) else {
            let end = self.origin.last().map_or(0, |o| o.1 as usize);
            return end..end;
        };
        let end = if r.end > r.start { self.origin.get(r.end - 1).map_or(start, |o| o.1) } else { start };
        start as usize..end as usize
    }

    pub fn find_all(&self, needle: &str) -> Vec<Range<usize>> {
        if needle.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut from = 0;
        while let Some(i) = self.text[from..].find(needle) {
            let s = from + i;
            out.push(self.original(s..s + needle.len()));
            from = s + needle.len();
        }
        out
    }
}

pub fn tokens(text: &str) -> impl Iterator<Item = String> + use<> {
    let mut out = Vec::new();
    each_word(text, |w| out.push(stem_owned(fold_str(w))));
    out.into_iter()
}

pub fn stem(w: &str) -> String {
    stem_owned(w.to_string())
}

pub(crate) fn stem_owned(mut w: String) -> String {
    stem_in_place(&mut w);
    w
}

pub(crate) fn stem_in_place(w: &mut String) {
    if !w.is_ascii() || w.len() <= 3 {
        return;
    }
    if w.ends_with("ies") && w.len() >= 5 {
        w.truncate(w.len() - 3);
        w.push('y');
        return;
    }
    for suf in ["sses", "shes", "ches", "xes", "zes"] {
        if w.ends_with(suf) {
            w.truncate(w.len() - 2);
            return;
        }
    }
    if w.ends_with('s') && !w.ends_with("ss") && !w.ends_with("us") && !w.ends_with("is") {
        w.truncate(w.len() - 1);
    }
}

pub(crate) fn fold_into(s: &str, out: &mut String) {
    out.clear();
    if s.is_ascii() {
        out.push_str(s);
        out.make_ascii_lowercase();
        return;
    }
    for c in s.chars() {
        fold_char(c, &mut |f| out.push(f));
    }
}

#[cfg(test)]
const STOPWORDS: &[&str] = &[
    "a", "about", "after", "all", "also", "an", "and", "any", "are", "as", "at", "be", "because", "been", "but", "by", "can", "could",
    "do", "does", "for", "from", "get", "had", "has", "have", "he", "her", "his", "how", "i", "if", "in", "into", "is", "it", "its",
    "just", "like", "may", "me", "more", "most", "my", "no", "not", "now", "of", "on", "one", "only", "or", "other", "our", "out", "over",
    "she", "so", "some", "such", "than", "that", "the", "their", "them", "then", "there", "these", "they", "this", "those", "through",
    "to", "too", "up", "us", "use", "very", "was", "we", "were", "what", "when", "where", "which", "while", "who", "why", "will", "with",
    "would", "you", "your",
];

pub fn is_stopword(t: &str) -> bool {
    matches!(
        t,
        "a" | "about"
            | "after"
            | "all"
            | "also"
            | "an"
            | "and"
            | "any"
            | "are"
            | "as"
            | "at"
            | "be"
            | "because"
            | "been"
            | "but"
            | "by"
            | "can"
            | "could"
            | "do"
            | "does"
            | "for"
            | "from"
            | "get"
            | "had"
            | "has"
            | "have"
            | "he"
            | "her"
            | "his"
            | "how"
            | "i"
            | "if"
            | "in"
            | "into"
            | "is"
            | "it"
            | "its"
            | "just"
            | "like"
            | "may"
            | "me"
            | "more"
            | "most"
            | "my"
            | "no"
            | "not"
            | "now"
            | "of"
            | "on"
            | "one"
            | "only"
            | "or"
            | "other"
            | "our"
            | "out"
            | "over"
            | "she"
            | "so"
            | "some"
            | "such"
            | "than"
            | "that"
            | "the"
            | "their"
            | "them"
            | "then"
            | "there"
            | "these"
            | "they"
            | "this"
            | "those"
            | "through"
            | "to"
            | "too"
            | "up"
            | "us"
            | "use"
            | "very"
            | "was"
            | "we"
            | "were"
            | "what"
            | "when"
            | "where"
            | "which"
            | "while"
            | "who"
            | "why"
            | "will"
            | "with"
            | "would"
            | "you"
            | "your"
    )
}

pub fn content_tokens(text: &str) -> impl Iterator<Item = String> + use<> {
    let mut out = Vec::new();
    each_word(text, |w| {
        let word = fold_str(w);
        if is_content(&word) {
            out.push(stem_owned(word));
        }
    });
    out.into_iter()
}

pub(crate) fn is_content(folded: &str) -> bool {
    let short_ascii = folded.len() < 3 && folded.is_ascii();
    !short_ascii && !is_stopword(folded) && !folded.chars().all(|c| c.is_ascii_digit())
}

#[derive(Debug, Default, Clone, Copy)]
pub struct FastHash;

impl std::hash::BuildHasher for FastHash {
    type Hasher = FxHasher;
    fn build_hasher(&self) -> FxHasher {
        FxHasher(0)
    }
}

#[derive(Debug)]
pub struct FxHasher(u64);

const HIGH_BITS_TO_THE_LOW_ONES_HASHBROWN_READS: u32 = 26;

impl FxHasher {
    const fn add(&mut self, w: u64) {
        self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

impl std::hash::Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rest) = bytes.as_chunks::<8>();
        for c in chunks {
            self.add(u64::from_le_bytes(*c));
        }
        if !rest.is_empty() {
            let mut b = [0u8; 8];
            b[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(b) ^ ((rest.len() as u64) << 59));
        }
    }

    fn write_u8(&mut self, i: u8) {
        self.add(u64::from(i));
    }

    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }

    fn finish(&self) -> u64 {
        self.0.rotate_left(HIGH_BITS_TO_THE_LOW_ONES_HASHBROWN_READS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopwords_sorted() {
        let mut v = STOPWORDS.to_vec();
        v.sort_unstable();
        assert_eq!(v, STOPWORDS);
        assert!(STOPWORDS.iter().all(|w| is_stopword(w)), "is_stopword and STOPWORDS are the same words");
        for w in ["rope", "ab", "abouts", "them2", "", "zz", "yours", "wh"] {
            assert!(!is_stopword(w), "{w}");
        }
    }

    #[test]
    fn tokenizes_unicode() {
        let t: Vec<_> = tokens("Rope-based Editors, नमस्ते दुनिया").collect();
        assert_eq!(t, vec!["rope", "based", "editor", "नमस्ते", "दुनिया"]);
        let s: Vec<_> = ["ropes", "libraries", "boxes", "class", "status", "analysis", "branches", "bus"].iter().map(|w| stem(w)).collect();
        assert_eq!(s, vec!["rope", "library", "box", "class", "status", "analysis", "branch", "bus"]);
        let c: Vec<_> = content_tokens("The ropes is in a B-tree 2026 does this").collect();
        assert_eq!(c, vec!["rope", "tree"]);
    }

    #[test]
    fn folds_diacritics_and_special_letters() {
        let cases = [
            ("Café", "cafe"),
            ("Ångström", "angstrom"),
            ("Straße", "strasse"),
            ("Łódź", "lodz"),
            ("Tiếng Việt có dấu", "tieng viet co dau"),
            ("Ærø Œuvre đi ı", "aero oeuvre di i"),
            ("ﬁnal ＡＢＣ", "final abc"),
            ("İstanbul", "istanbul"),
            ("Ελληνικά", "ελληνικα"),
            ("Ёлка", "елка"),
            ("東京 タワー 한국어", "東京 タワー 한국어"),
            ("नमस्ते", "नमस्ते"),
            ("が", "が"),
        ];
        for (s, want) in cases {
            assert_eq!(fold_str(s), want, "{s}");
            assert_eq!(fold(s).0, want, "{s}");
        }
        let words: Vec<_> = tokens("Cafés in Łódź").collect();
        assert_eq!(words, ["cafe", "in", "lodz"]);
    }

    #[test]
    fn maps_back_to_the_original() {
        let (f, map) = fold("aßé");
        assert_eq!(f, "asse");
        assert_eq!(map, [0, 1, 1, 2]);
        let src = "Die Straße in Łódź, Tiếng Việt.";
        let folded = Folded::new(src);
        for (needle, want) in [("strasse", "Straße"), ("lodz", "Łódź"), ("viet", "Việt"), ("s", "S")] {
            let r = folded.find_all(needle)[0].clone();
            assert_eq!(&src[r], want);
        }
        let r = folded.find_all("sse")[0].clone();
        assert_eq!(&src[r], "ße", "half of ß takes the whole letter");
        for a in 0..=folded.text.len() {
            for b in a..=folded.text.len() {
                let r = folded.original(a..b);
                assert!(r.start <= r.end && r.end <= src.len() && src.is_char_boundary(r.start) && src.is_char_boundary(r.end));
            }
        }
        assert_eq!(Folded::new("").original(0..0), 0..0);
    }
}
