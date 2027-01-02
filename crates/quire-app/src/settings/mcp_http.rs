// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpHttpSettings {
    pub enabled: bool,
    pub bind: String,
    pub port: u16,
    pub public_url: String,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for McpHttpSettings {
    fn default() -> Self {
        Self { enabled: false, bind: "127.0.0.1".into(), port: 7311, public_url: String::new(), other: toml::Table::new() }
    }
}
