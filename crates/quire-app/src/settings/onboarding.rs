// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OnboardingSettings {
    pub ai_done: bool,
    pub ai_choice: String,
    #[serde(flatten)]
    pub other: toml::Table,
}
