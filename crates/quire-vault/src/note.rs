// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use std::fmt;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NotePath(Arc<str>);

impl NotePath {
    pub fn new(p: impl Into<String>) -> Self {
        let s: String = p.into().replace('\\', "/");
        Self(s.trim_start_matches("./").trim_start_matches('/').into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn stem(&self) -> &str {
        let name = self.file_name();
        name.rsplit_once('.').map_or(name, |(s, _)| s)
    }

    pub fn file_name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    pub fn folder(&self) -> &str {
        self.0.rsplit_once('/').map_or("", |(d, _)| d)
    }

    pub fn without_ext(&self) -> &str {
        self.0.strip_suffix(".md").unwrap_or(&self.0)
    }

    pub fn is_markdown(&self) -> bool {
        self.0.to_ascii_lowercase().ends_with(".md")
    }

    pub fn join(folder: &str, file: &str) -> Self {
        if folder.is_empty() { Self::new(file) } else { Self::new(format!("{}/{file}", folder.trim_end_matches('/'))) }
    }

    #[must_use]
    pub fn with_stem(&self, stem: &str) -> Self {
        Self::join(self.folder(), &format!("{stem}.md"))
    }
}

impl fmt::Display for NotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for NotePath {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl serde::Serialize for NotePath {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for NotePath {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Self::new)
    }
}

const INVALID_IN_A_FILE_NAME_ON_SOME_SYSTEM: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
const BREAKS_A_WIKILINK: [char; 5] = ['[', ']', '#', '|', '^'];

pub fn sanitize_title(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| if INVALID_IN_A_FILE_NAME_ON_SOME_SYSTEM.contains(&c) || BREAKS_A_WIKILINK.contains(&c) { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim_matches('.').trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_parts() {
        let p = NotePath::new("./Projects\\Quire Plan.md");
        assert_eq!(p.as_str(), "Projects/Quire Plan.md");
        assert_eq!(p.stem(), "Quire Plan");
        assert_eq!(p.folder(), "Projects");
        assert_eq!(p.without_ext(), "Projects/Quire Plan");
        assert_eq!(p.with_stem("Roadmap").as_str(), "Projects/Roadmap.md");
    }

    #[test]
    fn a_title_loses_what_breaks_file_names_and_wikilinks() {
        assert_eq!(sanitize_title("  What? A/B: [test] #1  "), "What A B test 1");
        assert_eq!(sanitize_title(".."), "");
    }
}
