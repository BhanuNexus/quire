// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecuritySettings {
    pub lock_after_idle_minutes: u32,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for SecuritySettings {
    fn default() -> Self {
        Self { lock_after_idle_minutes: 15, other: toml::Table::new() }
    }
}
