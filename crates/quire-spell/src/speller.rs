// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::io::Read as _;
use std::ops::Range;
use std::path::Path;
use std::sync::{OnceLock, PoisonError, RwLock, RwLockReadGuard};

use spellbook::Dictionary;

use crate::SpellError;
use crate::cache::LineCache;
use crate::scan::{self, LineContext};
use crate::system::{self, DictionarySource, Encoding};
use crate::user_dict::{UserDictionary, possessive_stem, straight_apostrophes};

const EN_US_AFF: &str = include_str!("../dictionaries/en_US.aff");
const EN_US_DIC_GZ: &[u8] = include_bytes!("../dictionaries/en_US.dic.gz");
const EN_GB_AFF: &str = include_str!("../dictionaries/en_GB.aff");
const EN_GB_DIC_GZ: &[u8] = include_bytes!("../dictionaries/en_GB.dic.gz");

pub struct Speller {
    lang: String,
    dict: Dictionary,
    scripts: Scripts,
    fold_accents: bool,
    personal: RwLock<Personal>,
    cache: LineCache,
}

#[derive(Debug, Default)]
struct Personal {
    user: UserDictionary,
    ignored: HashSet<String>,
}

impl Personal {
    fn accepts(&self, word: &str) -> bool {
        if self.user.contains(word) {
            return true;
        }
        if self.ignored.is_empty() {
            return false;
        }
        let lower = word.to_lowercase();
        self.ignored.contains(&lower) || possessive_stem(&lower).is_some_and(|stem| self.ignored.contains(stem))
    }
}

impl fmt::Debug for Speller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Speller").field("lang", &self.lang).field("fold_accents", &self.fold_accents).finish_non_exhaustive()
    }
}

impl Speller {
    pub fn english() -> &'static Self {
        static ENGLISH: OnceLock<Speller> = OnceLock::new();
        ENGLISH.get_or_init(|| Self::load("en_US").expect("the bundled en_US dictionary is valid"))
    }

    pub fn load(lang: &str) -> Result<Self, SpellError> {
        let wanted = system::normalize_lang(lang);
        match wanted.as_str() {
            "en" | "en_us" => return Self::bundled("en_US", EN_US_AFF, EN_US_DIC_GZ),
            "en_gb" | "en_uk" => return Self::bundled("en_GB", EN_GB_AFF, EN_GB_DIC_GZ),
            _ => {}
        }
        let installed = system::system_dictionaries();
        let prefix = format!("{wanted}_");
        let found = installed
            .iter()
            .find(|d| system::normalize_lang(&d.lang) == wanted)
            .or_else(|| installed.iter().find(|d| system::normalize_lang(&d.lang).starts_with(&prefix)));
        match found.map(|d| &d.source) {
            Some(DictionarySource::Files { aff, dic }) => Self::from_files(aff, dic),
            Some(DictionarySource::Bundled) | None => Err(SpellError::UnknownLanguage(lang.to_owned())),
        }
    }

    pub fn from_files(aff: impl AsRef<Path>, dic: impl AsRef<Path>) -> Result<Self, SpellError> {
        let (aff, dic) = (aff.as_ref(), dic.as_ref());
        let aff_bytes = std::fs::read(aff).map_err(|source| SpellError::Io { path: aff.to_owned(), source })?;
        let encoding = system::aff_encoding(&aff_bytes);
        let encoding = if encoding == Encoding::Unsupported { Encoding::Utf8 } else { encoding };
        let aff_text = system::read_dictionary_text(aff, encoding)?;
        let dic_text = system::read_dictionary_text(dic, encoding)?;
        let lang = aff.file_stem().map_or_default(|s| s.to_string_lossy().into_owned());
        Self::from_strings(&lang, &system::force_utf8_set(&aff_text), &dic_text)
    }

    pub fn from_strings(lang: &str, aff: &str, dic: &str) -> Result<Self, SpellError> {
        let dict = Dictionary::new(aff, dic).map_err(|e| SpellError::Parse { lang: lang.to_owned(), message: e.to_string() })?;
        Ok(Self {
            lang: lang.to_owned(),
            dict,
            scripts: Scripts::of(aff, dic),
            fold_accents: has_no_accented_words(dic),
            personal: RwLock::default(),
            cache: LineCache::default(),
        })
    }

    fn bundled(lang: &str, aff: &str, dic_gz: &[u8]) -> Result<Self, SpellError> {
        let mut dic = String::with_capacity(dic_gz.len() * 3);
        flate2::read::GzDecoder::new(dic_gz)
            .read_to_string(&mut dic)
            .map_err(|e| SpellError::Parse { lang: lang.to_owned(), message: format!("bundled dictionary: {e}") })?;
        Self::from_strings(lang, aff, &dic)
    }

    pub fn lang(&self) -> &str {
        &self.lang
    }

    fn personal(&self) -> RwLockReadGuard<'_, Personal> {
        self.personal.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn edit_personal<T>(&self, f: impl FnOnce(&mut Personal) -> T) -> T {
        let result = f(&mut self.personal.write().unwrap_or_else(PoisonError::into_inner));
        self.cache.clear();
        result
    }

    pub fn check(&self, word: &str) -> bool {
        let word = word.trim();
        word.is_empty() || self.check_with(word, &self.personal())
    }

    fn check_with(&self, word: &str, personal: &Personal) -> bool {
        let word = straight_apostrophes(word);
        if self.dict.check(&word) || personal.accepts(&word) {
            return true;
        }
        if self.fold_accents
            && !word.is_ascii()
            && let Some(folded) = fold_accents(&word)
        {
            return self.dict.check(&folded) || personal.accepts(&folded);
        }
        false
    }

    pub fn suggest(&self, word: &str, max: usize) -> Vec<String> {
        let word = word.trim();
        if max == 0 || word.is_empty() {
            return Vec::new();
        }
        let curly = word.contains('\u{2019}');
        let straight = straight_apostrophes(word);
        let mut out: Vec<String> = {
            let personal = self.personal();
            let limit = if straight.chars().count() <= 4 { 1 } else { 2 };
            let mut near: Vec<(usize, &str)> =
                personal.user.words().filter_map(|w| edit_distance(&straight, w, limit).filter(|&d| d > 0).map(|d| (d, w))).collect();
            near.sort_by_key(|&(d, _)| d);
            near.into_iter().map(|(_, w)| w.to_owned()).collect()
        };
        let mut from_dict = self.suggest_by_edits_else_by_ngrams(&straight);
        rank(&straight, &mut from_dict);
        for s in from_dict {
            if !out.contains(&s) {
                out.push(s);
            }
        }
        out.truncate(max);
        if curly {
            for s in &mut out {
                *s = s.replace('\'', "\u{2019}");
            }
        }
        out
    }

    fn suggest_by_edits_else_by_ngrams(&self, word: &str) -> Vec<String> {
        let mut out = Vec::new();
        self.dict.suggester().with_ngram_suggestions(false).suggest(word, &mut out);
        if out.is_empty() {
            self.dict.suggest(word, &mut out);
        }
        out
    }

    pub fn set_user_dictionary(&self, dict: UserDictionary) {
        self.edit_personal(|p| p.user = dict);
    }

    pub fn user_dictionary(&self) -> UserDictionary {
        self.personal().user.clone()
    }

    pub fn add_user_word(&self, word: &str) -> Result<bool, SpellError> {
        self.edit_personal(|p| {
            let added = p.user.add(word);
            if added {
                p.user.save()?;
            }
            Ok(added)
        })
    }

    pub fn remove_user_word(&self, word: &str) -> Result<bool, SpellError> {
        self.edit_personal(|p| {
            let removed = p.user.remove(word);
            if removed {
                p.user.save()?;
            }
            Ok(removed)
        })
    }

    pub fn ignore(&self, word: &str) {
        let word = straight_apostrophes(word.trim()).to_lowercase();
        if !word.is_empty() {
            self.edit_personal(|p| p.ignored.insert(word));
        }
    }

    pub fn clear_ignored(&self) {
        self.edit_personal(|p| p.ignored.clear());
    }

    pub fn misspellings(&self, line: &str, ctx: &mut LineContext) -> Vec<Range<usize>> {
        let before = *ctx;
        if let Some((ranges, after)) = self.cache.get(line, before) {
            *ctx = after;
            return ranges;
        }
        let epoch = self.cache.epoch();
        let ranges = self.misspellings_uncached(line, ctx, &self.personal());
        self.cache.insert(line, before, *ctx, ranges.clone(), epoch);
        ranges
    }

    fn misspellings_uncached(&self, line: &str, ctx: &mut LineContext, personal: &Personal) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        if ctx.advance(line) {
            scan::for_each_word(line, &mut |range| {
                let word = &line[range.clone()];
                if self.scripts.covers(word) && !self.check_with(word, personal) {
                    out.push(range);
                }
            });
        }
        out
    }

    pub fn check_document(&self, text: &str) -> Vec<(usize, Range<usize>)> {
        let personal = self.personal();
        let mut ctx = LineContext::for_document(text);
        let mut out = Vec::new();
        for (n, line) in text.split('\n').enumerate() {
            out.extend(self.misspellings_uncached(line, &mut ctx, &personal).into_iter().map(|r| (n, r)));
        }
        out
    }

    pub fn clear_cache(&self) {
        self.cache.clear();
    }
}

fn has_no_accented_words(dic: &str) -> bool {
    dic.is_ascii()
}

fn rank(word: &str, suggestions: &mut [String]) {
    let lower = word.to_lowercase();
    let mut letters: Vec<char> = lower.chars().collect();
    letters.sort_unstable();
    let first = lower.chars().next();
    suggestions.sort_by_cached_key(|s| {
        let s_lower = s.to_lowercase();
        let distance = edit_distance(&lower, &s_lower, 3).unwrap_or(4);
        let mut s_letters: Vec<char> = s_lower.chars().collect();
        s_letters.sort_unstable();
        let only_apostrophe_added = s_lower.contains('\'') && s_lower.replace('\'', "") == lower;
        let has_other_letters = s_letters != letters;
        let has_other_first_letter = s_lower.chars().next() != first;
        let is_split = s.contains([' ', '-']);
        (!only_apostrophe_added, distance, has_other_letters, has_other_first_letter, is_split)
    });
}

pub(crate) fn edit_distance(a: &str, b: &str, limit: usize) -> Option<usize> {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > limit {
        return None;
    }
    let width = b.len() + 1;
    let mut rows = vec![0usize; width * (a.len() + 1)];
    for (j, cell) in rows.iter_mut().take(width).enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        rows[i * width] = i;
        let mut row_min = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut d = (rows[(i - 1) * width + j] + 1).min(rows[i * width + j - 1] + 1).min(rows[(i - 1) * width + j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(rows[(i - 2) * width + j - 2] + 1);
            }
            rows[i * width + j] = d;
            row_min = row_min.min(d);
        }
        if row_min > limit {
            return None;
        }
    }
    Some(rows[a.len() * width + b.len()]).filter(|&d| d <= limit)
}

fn fold_accents(word: &str) -> Option<String> {
    let mut out = String::with_capacity(word.len());
    let mut changed = false;
    for c in word.chars() {
        if scan::is_mark(c) {
            changed = true;
            continue;
        }
        match fold_char(c) {
            Some(s) => {
                out.push_str(s);
                changed = true;
            }
            None => out.push(c),
        }
    }
    changed.then_some(out)
}

fn fold_char(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' => "A",
        'æ' => "ae",
        'Æ' => "Ae",
        'ç' | 'ć' | 'č' => "c",
        'Ç' | 'Ć' | 'Č' => "C",
        'ď' => "d",
        'Ď' => "D",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
        'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ė' | 'Ę' | 'Ě' => "E",
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' => "i",
        'Ì' | 'Í' | 'Î' | 'Ï' | 'Ī' | 'Į' => "I",
        'ñ' | 'ń' | 'ň' => "n",
        'Ñ' | 'Ń' | 'Ň' => "N",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => "o",
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ő' => "O",
        'œ' => "oe",
        'Œ' => "Oe",
        'ř' => "r",
        'Ř' => "R",
        'ś' | 'š' | 'ş' => "s",
        'Ś' | 'Š' | 'Ş' => "S",
        'ť' => "t",
        'Ť' => "T",
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => "u",
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ū' | 'Ů' | 'Ű' => "U",
        'ý' | 'ÿ' => "y",
        'Ý' | 'Ÿ' => "Y",
        'ź' | 'ż' | 'ž' => "z",
        'Ź' | 'Ż' | 'Ž' => "Z",
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Scripts(Vec<u32>);

impl Scripts {
    fn of(aff: &str, dic: &str) -> Self {
        let mut set = BTreeSet::new();
        let mut add = |text: &str| set.extend(text.chars().filter(|c| c.is_alphabetic()).map(script_of));
        for line in aff.lines() {
            if let Some(letters) = line.strip_prefix("TRY ") {
                add(letters);
            }
        }
        if dic.is_ascii() {
            set.insert(LATIN);
        } else {
            let entries = dic.lines().skip(1);
            for line in entries {
                let word = line.split(['/', '\t', ' ']).next().unwrap_or_default();
                add(word);
            }
        }
        Self(set.into_iter().collect())
    }

    fn covers(&self, word: &str) -> bool {
        let mut any = false;
        for c in word.chars().filter(|c| c.is_alphabetic()) {
            if self.0.binary_search(&script_of(c)).is_err() {
                return false;
            }
            any = true;
        }
        any
    }
}

const LATIN: u32 = 0;
const GREEK: u32 = 1;
const CYRILLIC: u32 = 2;
const FIRST_OTHER_SCRIPT: u32 = 0x100;

const fn block_of_128_code_points(cp: u32) -> u32 {
    cp >> 7
}

fn script_of(c: char) -> u32 {
    let cp = u32::from(c);
    match cp {
        0..=0x024F | 0x1E00..=0x1EFF | 0x2C60..=0x2C7F | 0xA720..=0xA7FF | 0xAB30..=0xAB6F | 0xFF21..=0xFF5A => LATIN,
        0x0370..=0x03FF | 0x1F00..=0x1FFF => GREEK,
        0x0400..=0x052F | 0x1C80..=0x1C8F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => CYRILLIC,
        _ => FIRST_OTHER_SCRIPT + block_of_128_code_points(cp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance() {
        assert_eq!(edit_distance("tset", "test", 2), Some(1));
        assert_eq!(edit_distance("ntoe", "note", 2), Some(1));
        assert_eq!(edit_distance("kitten", "sitting", 2), None);
        assert_eq!(edit_distance("", "ab", 2), Some(2));
    }

    #[test]
    fn folding() {
        assert_eq!(fold_accents("café").as_deref(), Some("cafe"));
        assert_eq!(fold_accents("cafe\u{301}").as_deref(), Some("cafe"));
        assert_eq!(fold_accents("plain"), None);
    }

    #[test]
    fn scripts() {
        let s = Scripts::of("TRY abc", "1\nhello/S");
        assert!(s.covers("héllo"));
        assert!(!s.covers("नमस्ते"));
        assert!(!s.covers("привет"));
        assert!(!s.covers("''"));
        let ru = Scripts::of("SET UTF-8", "1\nпривет/S");
        assert!(ru.covers("привет"));
    }
}
