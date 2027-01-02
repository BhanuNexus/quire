// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use unicode_segmentation::UnicodeSegmentation;

pub fn words(text: &str) -> impl Iterator<Item = &str> {
    word_indices(text).map(|(_, word)| word)
}

pub fn word_indices(text: &str) -> impl Iterator<Item = (usize, &str)> {
    pieces(text).flat_map(|(start, piece)| piece.unicode_word_indices().map(move |(at, word)| (start + at, word)))
}

fn pieces(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let cut = rest.bytes().position(|b| !b.is_ascii()).map_or(rest.len(), |odd| {
            let before = rest[..odd].bytes().enumerate().rev().find(|(i, b)| is_gap(*b) && ends_a_word(&rest[..*i]));
            let after = || rest[odd..].bytes().enumerate().find(|(i, b)| is_gap(*b) && ends_a_word(&rest[..odd + i])).map(|(i, _)| odd + i);
            before.map(|(i, _)| i).or_else(after).unwrap_or(rest.len())
        });
        let (piece, after) = rest.split_at(cut);
        let start = text.len() - rest.len();
        rest = after;
        Some((start, piece))
    })
}

const fn is_gap(b: u8) -> bool {
    matches!(b, b' ' | b'\n')
}

fn ends_a_word(text: &str) -> bool {
    text.chars().next_back().is_some_and(|c| {
        matches!(c, '\0'..='\u{2ff}' | '\u{370}'..='\u{482}' | '\u{2010}'..='\u{2027}') && !matches!(c, ' ' | '\n' | '\u{ad}')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_words_as_over_the_whole_text() {
        let alphabet: Vec<char> =
            "aZ9 \n\r\t_'.,:;\"-!/\u{b}\u{a0}é\u{301}\u{345}\u{200d}\u{ad}’“字かカ한कि\u{93f}ไทยא״🇩🇪👩❤\u{fe0f}©\u{3000}\u{2028}ß٣ʼ"
                .chars()
                .collect();
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % n as u64).expect("small")
        };
        for _ in 0..40_000 {
            let plain = next(3) == 0;
            let text: String = (0..next(24)).map(|_| alphabet[next(if plain { 15 } else { alphabet.len() })]).collect();
            assert_eq!(word_indices(&text).collect::<Vec<_>>(), text.unicode_word_indices().collect::<Vec<_>>(), "{text:?}");
        }
        let text = "A plain start, then café “quoted” words; 3.14 and it's fine. ".repeat(50);
        assert!(words(&text).eq(text.unicode_words()));
    }
}
