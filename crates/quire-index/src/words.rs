// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use quire_markdown::{word_indices, words};

use crate::tokenize::{fold_into, fold_str, stem_in_place, stem_owned};

const SHORTEST_CAMEL_PART: usize = 3;

const fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '\u{2019}')
}

const fn joins_words(c: char) -> bool {
    matches!(c, '_' | '.' | ':') || is_apostrophe(c)
}

pub(crate) const fn is_unspaced(c: char) -> bool {
    matches!(c as u32,
        0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1780..=0x17FF
        | 0x3005..=0x3007 | 0x3041..=0x30FF | 0x31F0..=0x31FF
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF66..=0xFF9F | 0x20000..=0x3FFFF)
}

fn has_joiner(word: &str) -> bool {
    word.bytes().any(|b| matches!(b, b'_' | b'.' | b':' | b'\'' | 0xE2))
}

pub(crate) fn split_joined<'a>(word: &'a str, emit: &mut impl FnMut(&'a str)) {
    if !has_joiner(word) {
        emit(word);
        return;
    }
    let digit_at = |i: usize| word.as_bytes().get(i).is_some_and(u8::is_ascii_digit);
    let mut start = 0;
    let mut after_apostrophe = false;
    for (at, c) in word.char_indices() {
        if !joins_words(c) || (c == '.' && at > 0 && digit_at(at - 1) && digit_at(at + 1)) {
            continue;
        }
        let part = &word[start..at];
        let elided = is_apostrophe(c) && part.chars().nth(1).is_none();
        if !part.is_empty() && !elided {
            emit(part);
        }
        start = at + c.len_utf8();
        after_apostrophe = is_apostrophe(c);
    }
    let last = &word[start..];
    let contracted = after_apostrophe && last.chars().nth(2).is_none();
    if !last.is_empty() && !contracted {
        emit(last);
    }
}

pub(crate) fn each_word<'a>(text: &'a str, mut emit: impl FnMut(&'a str)) {
    for word in words(text) {
        split_joined(word, &mut emit);
    }
}

fn has_inner_capital(word: &str) -> bool {
    word.as_bytes().iter().skip(1).any(u8::is_ascii_uppercase)
}

fn camel_parts(word: &str) -> Vec<&str> {
    let bytes = word.as_bytes();
    let cuts: Vec<usize> = (1..bytes.len()).filter(|&i| bytes[i].is_ascii_uppercase() && bytes[i - 1].is_ascii_lowercase()).collect();
    let starts_small = bytes.first().is_some_and(u8::is_ascii_lowercase);
    if cuts.is_empty() || (cuts.len() == 1 && !starts_small) {
        return Vec::new();
    }
    let ends = cuts.iter().copied().chain([word.len()]);
    let parts: Vec<&str> = std::iter::once(0).chain(cuts.iter().copied()).zip(ends).map(|(a, b)| &word[a..b]).collect();
    if parts.iter().any(|p| p.len() < SHORTEST_CAMEL_PART) { Vec::new() } else { parts }
}

pub(crate) struct Compounds<'a> {
    text: &'a str,
    end: usize,
    hyphens: usize,
    before_hyphen: &'a str,
    after_hyphen: &'a str,
    unspaced: Option<char>,
    pair: String,
}

impl<'a> Compounds<'a> {
    pub(crate) const fn new(text: &'a str) -> Self {
        Self { text, end: 0, hyphens: 0, before_hyphen: "", after_hyphen: "", unspaced: None, pair: String::new() }
    }

    pub(crate) fn next_word(&mut self, at: usize, word: &'a str, emit: &mut impl FnMut(&str)) {
        let gap = &self.text[self.end..at];
        self.end = at + word.len();
        if matches!(gap.as_bytes().first(), Some(b'-' | 0xE2)) && matches!(gap, "-" | "\u{2010}" | "\u{2011}") {
            self.hyphens += 1;
            self.after_hyphen = word;
        } else {
            self.finish(emit);
            self.before_hyphen = word;
        }
        if word.is_ascii() {
            self.unspaced = None;
            if has_inner_capital(word) {
                for part in camel_parts(word) {
                    emit(&stem_owned(part.to_ascii_lowercase()));
                }
            }
        } else {
            self.pair_up(gap.is_empty(), word, emit);
        }
    }

    fn pair_up(&mut self, adjacent: bool, word: &str, emit: &mut impl FnMut(&str)) {
        if !adjacent {
            self.unspaced = None;
        }
        if !word.chars().next().is_some_and(is_unspaced) {
            self.unspaced = None;
            return;
        }
        for c in word.chars() {
            if let Some(before) = self.unspaced.replace(c) {
                self.pair.clear();
                self.pair.extend([before, c]);
                let folded = fold_str(&self.pair);
                emit(&folded);
            }
        }
    }

    pub(crate) fn finish(&mut self, emit: &mut impl FnMut(&str)) {
        let hyphens = std::mem::take(&mut self.hyphens);
        let letters = |w: &str| w.chars().all(char::is_alphabetic);
        if hyphens == 1 && letters(self.before_hyphen) && letters(self.after_hyphen) {
            emit(&stem_owned(fold_str(&format!("{}{}", self.before_hyphen, self.after_hyphen))));
        }
    }
}

pub(crate) fn each_index_token(text: &str, mut emit: impl FnMut(&str)) {
    let mut buf = String::new();
    let mut compounds = Compounds::new(text);
    for (at, word) in word_indices(text) {
        split_joined(word, &mut |w| {
            fold_into(w, &mut buf);
            stem_in_place(&mut buf);
            emit(&buf);
        });
        compounds.next_word(at, word, &mut emit);
    }
    compounds.finish(&mut emit);
}

pub(crate) fn query_tokens(text: &str) -> Vec<String> {
    fn flush(run: &mut Vec<char>, out: &mut Vec<String>) {
        let size = run.len().min(2);
        if size > 0 {
            out.extend(run.windows(size).map(|pair| fold_str(&pair.iter().collect::<String>())));
        }
        run.clear();
    }
    let mut out = Vec::new();
    let mut run: Vec<char> = Vec::new();
    let mut end = 0;
    for (at, word) in word_indices(text) {
        let unspaced = word.chars().next().is_some_and(is_unspaced);
        if at > end || !unspaced {
            flush(&mut run, &mut out);
        }
        end = at + word.len();
        if unspaced {
            run.extend(word.chars());
        } else {
            split_joined(word, &mut |w| {
                let mut w = fold_str(w);
                stem_in_place(&mut w);
                out.push(w);
            });
        }
    }
    flush(&mut run, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<&str> {
        let mut out = Vec::new();
        each_word(text, |w| out.push(w));
        out
    }

    fn index_tokens(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        each_index_token(text, |t| out.push(t.to_string()));
        out
    }

    #[test]
    fn joined_words_are_split_and_numbers_are_not() {
        assert_eq!(words("call flush_segment in Cargo.toml"), ["call", "flush", "segment", "in", "Cargo", "toml"]);
        assert_eq!(words("v0.14.0 costs 3.50 status:done end.Next"), ["v0.14.0", "costs", "3.50", "status", "done", "end", "Next"]);
        assert_eq!(words("__init__ _ e.g."), ["init", "e", "g"]);
    }

    #[test]
    fn apostrophes_leave_the_word_that_carries_the_meaning() {
        assert_eq!(words("Siobhán's cat, Siobhán’s dog"), ["Siobhán", "cat", "Siobhán", "dog"]);
        assert_eq!(words("l'équipe d’accord O'Brien don't they've"), ["équipe", "accord", "Brien", "don", "they"]);
    }

    #[test]
    fn hyphenated_pairs_are_also_indexed_as_one_word() {
        assert!(index_tokens("The Wi-Fi is down").contains(&"wifi".to_string()));
        assert!(index_tokens("on-call\n").contains(&"oncall".to_string()));
        assert!(!index_tokens("state-of-the-art 2026-09").iter().any(|t| t.starts_with("stateof") || t.starts_with("202609")));
        assert!(!index_tokens("one - two").contains(&"onetwo".to_string()));
    }

    #[test]
    fn camel_case_names_are_also_indexed_by_part() {
        assert_eq!(index_tokens("SearchIndexWriter"), ["searchindexwriter", "search", "index", "writer"]);
        assert_eq!(index_tokens("mergePolicy"), ["mergepolicy", "merge", "policy"]);
        assert_eq!(index_tokens("JavaScript iPhone"), ["javascript", "iphone"]);
    }

    #[test]
    fn text_without_spaces_is_found_by_pairs_of_characters() {
        assert_eq!(query_tokens("東京旅行"), ["東京", "京旅", "旅行"]);
        assert_eq!(query_tokens("東"), ["東"]);
        assert_eq!(query_tokens("データ rope"), ["デー", "ータ", "rope"]);
        for (text, query) in [("データベース設計", "ベース"), ("清水寺は京都にある", "京都"), ("ต้มยำกุ้งต้องใช้", "กุ้ง"), ("旧機器", "機")]
        {
            let have = index_tokens(text);
            assert!(query_tokens(query).iter().all(|t| have.contains(t)), "{query} in {have:?}");
        }
        assert!(!index_tokens("東の京都").contains(&"東京".to_string()));
    }
}
