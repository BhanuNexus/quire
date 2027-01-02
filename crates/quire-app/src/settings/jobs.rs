// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JobSettings {
    pub pause_on_typing_ms: u64,
    pub max_threads: u32,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for JobSettings {
    fn default() -> Self {
        Self { pause_on_typing_ms: 1500, max_threads: 1, other: toml::Table::new() }
    }
}
