// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::PathBuf;

use quire_vault::{NotePath, Vault, VaultPrefs};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CitationPrefs {
    pub library: Files,
    pub style: String,
    pub watch: String,
    #[serde(flatten)]
    pub other: toml::Table,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Files {
    #[default]
    None,
    One(String),
    Many(Vec<String>),
}

impl Files {
    pub fn list(&self) -> Vec<String> {
        match self {
            Self::None => Vec::new(),
            Self::One(s) => vec![s.clone()],
            Self::Many(v) => v.clone(),
        }
    }
}

pub const STYLES: [(&str, &str); 3] = [("apa", "APA"), ("chicago-author-date", "Chicago (author-date)"), ("ieee", "IEEE")];

pub const DEFAULT_LIBRARY: &str = "references.bib";

impl CitationPrefs {
    pub fn load(vault: &Vault) -> Self {
        VaultPrefs::load(vault).section("citations")
    }

    pub fn library_files(&self, vault: &Vault) -> Vec<NotePath> {
        let named = self.library.list();
        let names = if named.is_empty() { vec![DEFAULT_LIBRARY.to_string()] } else { named };
        names.iter().map(|n| NotePath::new(n.trim().trim_start_matches("./"))).filter(|p| vault.exists(p)).collect()
    }

    pub(super) fn library_files_names(&self) -> Vec<String> {
        self.library.list().into_iter().map(|n| n.trim().trim_start_matches("./").to_string()).collect()
    }

    pub fn import_target(&self) -> NotePath {
        NotePath::new(self.library.list().first().map_or(DEFAULT_LIBRARY, String::as_str).trim().trim_start_matches("./"))
    }

    pub fn style(&self) -> &str {
        STYLES.iter().find(|(id, _)| *id == self.style).map_or("apa", |(id, _)| id)
    }

    pub fn watch_path(&self) -> Option<PathBuf> {
        let w = self.watch.trim();
        if w.is_empty() {
            return None;
        }
        if let Some(rest) = w.strip_prefix("~/") {
            return directories::BaseDirs::new().map(|d| d.home_dir().join(rest));
        }
        Some(PathBuf::from(w))
    }
}
