// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentPanelSettings {
    pub enabled: bool,
    pub backend: String,
    pub model: String,
    pub max_steps: u32,
    pub acp_command: String,
    pub acp_args: Vec<String>,
    pub acp_risk_ack: bool,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for AgentPanelSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: "provider".into(),
            model: String::new(),
            max_steps: 20,
            acp_command: String::new(),
            acp_args: Vec::new(),
            acp_risk_ack: false,
            other: toml::Table::new(),
        }
    }
}
