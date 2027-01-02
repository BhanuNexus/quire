// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditingSettings {
    pub vim: bool,
    pub vim_ctrl_scroll: bool,
    pub tab_mode: String,
    pub display_titles: bool,
    pub homepage: String,
    pub two_pane: bool,
    pub new_note_folder: String,
    pub date_format: String,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for EditingSettings {
    fn default() -> Self {
        Self {
            vim: false,
            vim_ctrl_scroll: true,
            tab_mode: "reuse".into(),
            display_titles: false,
            homepage: String::new(),
            two_pane: false,
            new_note_folder: "current".into(),
            date_format: String::new(),
            other: toml::Table::new(),
        }
    }
}
