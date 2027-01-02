// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrustSettings {
    pub contradictions: bool,
    pub claims_daily_cap: u32,
    pub ask_before_tell: bool,
    pub staleness: bool,
    pub verify_citations: bool,
    pub read_log_notice_seen: bool,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for TrustSettings {
    fn default() -> Self {
        Self {
            contradictions: false,
            claims_daily_cap: 200,
            ask_before_tell: false,
            staleness: true,
            verify_citations: true,
            read_log_notice_seen: false,
            other: toml::Table::new(),
        }
    }
}
