// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::SpellError;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserDictionary {
    words: BTreeSet<String>,
    lowercase: HashSet<String>,
    comments: Vec<String>,
    path: Option<PathBuf>,
}

impl UserDictionary {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load(path: impl Into<PathBuf>) -> Result<Self, SpellError> {
        let path = path.into();
        let mut dict = Self { path: Some(path.clone()), ..Self::default() };
        let text = match std::fs::read(&path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(dict),
            Err(source) => return Err(SpellError::Io { path, source }),
        };
        for line in text.lines() {
            let line = line.trim_start_matches('\u{feff}');
            if line.trim_start().starts_with('#') {
                dict.comments.push(line.to_owned());
            } else {
                dict.add(line);
            }
        }
        Ok(dict)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn save(&self) -> Result<(), SpellError> {
        match &self.path {
            Some(path) => self.save_to(path),
            None => Ok(()),
        }
    }

    pub fn save_to(&self, path: &Path) -> Result<(), SpellError> {
        let io = |source| SpellError::Io { path: path.to_owned(), source };
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        std::fs::create_dir_all(dir).map_err(io)?;
        let lines = || self.comments.iter().chain(&self.words);
        let mut text = String::with_capacity(lines().map(|line| line.len() + 1).sum());
        for line in lines() {
            text.push_str(line);
            text.push('\n');
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(io)?;
        tmp.write_all(text.as_bytes()).map_err(io)?;
        tmp.as_file().sync_all().map_err(io)?;
        quire_vault::replace_file(tmp, path).map_err(io)?;
        Ok(())
    }

    pub fn add(&mut self, word: &str) -> bool {
        let Some(word) = normalize(word) else { return false };
        if word.chars().all(|c| !c.is_uppercase()) {
            self.lowercase.insert(word.clone());
        }
        self.words.insert(word)
    }

    pub fn remove(&mut self, word: &str) -> bool {
        let Some(word) = normalize(word) else { return false };
        self.lowercase.remove(&word);
        self.words.remove(&word)
    }

    pub fn contains(&self, word: &str) -> bool {
        if self.words.is_empty() {
            return false;
        }
        let word = straight_apostrophes(word.trim());
        self.matches(&word) || possessive_stem(&word).is_some_and(|stem| self.matches(stem))
    }

    fn matches(&self, word: &str) -> bool {
        self.words.contains(word) || (!self.lowercase.is_empty() && self.lowercase.contains(&word.to_lowercase()))
    }

    pub fn words(&self) -> impl Iterator<Item = &str> {
        self.words.iter().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
}

fn normalize(word: &str) -> Option<String> {
    let word = word.trim();
    if word.is_empty() || word.chars().any(char::is_whitespace) {
        return None;
    }
    Some(straight_apostrophes(word).into_owned())
}

pub(crate) fn straight_apostrophes(word: &str) -> Cow<'_, str> {
    if word.contains('\u{2019}') { Cow::Owned(word.replace('\u{2019}', "'")) } else { Cow::Borrowed(word) }
}

pub(crate) fn possessive_stem(word: &str) -> Option<&str> {
    word.strip_suffix("'s").or_else(|| word.strip_suffix("'S")).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_rules() {
        let mut d = UserDictionary::new();
        assert!(d.add("quire"));
        assert!(!d.add("quire"));
        assert!(d.add("McAllister"));
        assert!(!d.add("two words"));
        assert!(!d.add("  "));
        assert!(d.contains("quire") && d.contains("Quire") && d.contains("QUIRE"));
        assert!(d.contains("Quire's") && d.contains("Quire\u{2019}s"));
        assert!(d.contains("McAllister"));
        assert!(!d.contains("mcallister"));
        assert!(d.remove("quire"));
        assert!(!d.contains("Quire"));
    }
}
