// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandSettings {
    pub keys: BTreeMap<String, Vec<String>>,
    pub pinned: Vec<String>,
    pub macros: Vec<Macro>,
    #[serde(flatten)]
    pub other: toml::Table,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Macro {
    pub name: String,
    pub steps: Vec<String>,
    #[serde(flatten)]
    pub other: toml::Table,
}

pub fn macro_id(name: &str) -> String {
    format!("macro:{name}")
}
