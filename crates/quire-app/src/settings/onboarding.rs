// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OnboardingSettings {
    pub ai_done: bool,
    pub ai_choice: String,
    pub upgrade_card_done: bool,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for OnboardingSettings {
    fn default() -> Self {
        Self { ai_done: false, ai_choice: String::new(), upgrade_card_done: false, other: toml::Table::new() }
    }
}
