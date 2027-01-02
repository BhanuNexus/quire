// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_intel::format_number;

pub const REACHED: &str = "✓ goal";
pub const REACHED_TEXT: &str = "goal reached";

const HIGHEST_PERCENT_BEFORE_THE_GOAL: u128 = 99;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordCount {
    pub text: String,
    pub reached: bool,
}

pub fn count(n: usize) -> String {
    format_number(n as f64)
}

pub fn percent(words: usize, goal: usize) -> usize {
    let goal = goal.max(1) as u128;
    let p = (words as u128 * 100 + goal / 2) / goal;
    let p = if (words as u128) < goal { p.min(HIGHEST_PERCENT_BEFORE_THE_GOAL) } else { p };
    usize::try_from(p).unwrap_or(usize::MAX)
}

pub fn word_count(words: usize, goal: Option<usize>) -> WordCount {
    match goal.filter(|g| *g > 0) {
        None => WordCount { text: format!("{} words", count(words)), reached: false },
        Some(g) if words >= g => WordCount { text: format!("{} / {} words", count(words), count(g)), reached: true },
        Some(g) => WordCount { text: format!("{} / {} words · {}%", count(words), count(g), percent(words, g)), reached: false },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_text() {
        assert_eq!(word_count(640, Some(1500)), WordCount { text: "640 / 1,500 words · 43%".into(), reached: false });
        assert_eq!(word_count(0, Some(1500)).text, "0 / 1,500 words · 0%");
        assert_eq!(word_count(1499, Some(1500)).text, "1,499 / 1,500 words · 99%", "never 100% too early");
        assert_eq!(word_count(1500, Some(1500)), WordCount { text: "1,500 / 1,500 words".into(), reached: true });
        assert_eq!(word_count(12_345, Some(1500)), WordCount { text: "12,345 / 1,500 words".into(), reached: true });
        assert_eq!(word_count(1234, None), WordCount { text: "1,234 words".into(), reached: false });
        assert_eq!(word_count(5, Some(0)).text, "5 words", "no goal");
        assert_eq!(percent(usize::MAX, 1), usize::MAX, "no overflow");
    }

    #[test]
    fn a_goal_from_the_properties() {
        let src = "---\ngoal: 10\n---\nOne two three four five.\n";
        let ex = quire_markdown::extract(src);
        let goal = ex.front_matter.as_ref().and_then(quire_markdown::FrontMatter::word_goal);
        assert_eq!(goal, Some(10));
        assert_eq!(ex.stats.words, 5, "the properties aren't counted");
        assert_eq!(word_count(ex.stats.words, goal).text, "5 / 10 words · 50%");
        let src = "---\ngoal: soon\n---\nOne two.\n";
        let ex = quire_markdown::extract(src);
        assert_eq!(ex.front_matter.as_ref().and_then(quire_markdown::FrontMatter::word_goal), None);
    }
}
