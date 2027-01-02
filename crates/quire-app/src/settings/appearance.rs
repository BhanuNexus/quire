// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    pub theme_file: String,
    pub accent: String,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self { theme_file: String::new(), accent: String::new(), other: toml::Table::new() }
    }
}
