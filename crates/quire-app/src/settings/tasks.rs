// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskSettings {
    pub reminders: bool,
    pub new_occurrence: String,
    pub format: String,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for TaskSettings {
    fn default() -> Self {
        Self { reminders: true, new_occurrence: "above".into(), format: "emoji".into(), other: toml::Table::new() }
    }
}
