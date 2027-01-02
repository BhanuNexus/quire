// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolbarSettings {
    pub show: bool,
    pub floating: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<ToolbarItem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub floating_items: Option<Vec<ToolbarItem>>,
    #[serde(flatten)]
    pub other: toml::Table,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Bar {
    #[default]
    Main,
    Floating,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolbarItem {
    pub command: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl ToolbarItem {
    pub fn new(command: &str) -> Self {
        Self { command: command.into(), ..Self::default() }
    }

    pub fn is_separator(&self) -> bool {
        self.command == SEPARATOR
    }
}

pub const SEPARATOR: &str = "|";

pub const DEFAULT_ITEMS: &[&str] = &[
    "Bold",
    "Italic",
    "Strikethrough",
    "Highlight",
    "InlineCode",
    SEPARATOR,
    "InsertMarkdownLink",
    "InsertLink",
    SEPARATOR,
    "menu:headings",
    "BulletList",
    "NumberedList",
    "ToggleTask",
    "Quote",
    "InsertCallout",
    SEPARATOR,
    "InsertTable",
    "InlineMath",
    "InsertFootnote",
    "InsertRule",
    "InsertAttachment",
];

pub const FLOATING_ITEMS: &[&str] =
    &["Bold", "Italic", "Strikethrough", "Highlight", "InlineCode", "InlineMath", "InsertMarkdownLink", "InsertLink"];

pub fn default_items() -> Vec<ToolbarItem> {
    DEFAULT_ITEMS.iter().map(|c| ToolbarItem::new(c)).collect()
}

pub fn default_floating_items() -> Vec<ToolbarItem> {
    FLOATING_ITEMS.iter().map(|c| ToolbarItem::new(c)).collect()
}

impl ToolbarSettings {
    pub fn items(&self) -> Vec<ToolbarItem> {
        self.items.clone().unwrap_or_else(default_items)
    }

    pub fn floating_items(&self) -> Vec<ToolbarItem> {
        self.floating_items.clone().unwrap_or_else(default_floating_items)
    }

    pub fn items_of(&self, bar: Bar) -> Vec<ToolbarItem> {
        match bar {
            Bar::Main => self.items(),
            Bar::Floating => self.floating_items(),
        }
    }

    pub const fn stored_mut(&mut self, bar: Bar) -> &mut Option<Vec<ToolbarItem>> {
        match bar {
            Bar::Main => &mut self.items,
            Bar::Floating => &mut self.floating_items,
        }
    }

    pub fn all_stored_mut(&mut self) -> impl Iterator<Item = &mut Vec<ToolbarItem>> {
        self.items.iter_mut().chain(self.floating_items.iter_mut())
    }
}
