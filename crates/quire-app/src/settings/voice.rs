// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceSettings {
    pub transcribe: String,
    pub device_model: String,
    pub provider_model: String,
    pub language: String,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            transcribe: String::new(),
            device_model: "whisper-base".into(),
            provider_model: "whisper-1".into(),
            language: String::new(),
            other: toml::Table::new(),
        }
    }
}
