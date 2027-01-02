// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

use crate::commands::Owner;
use crate::document::DocId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ActionId {
    pub owner: Owner,
    pub id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WidgetId {
    pub owner: Owner,
    pub id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tone {
    Added,
    Removed,
    Conflict,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecorationKind {
    Tint(Tone),
    Strike,
    Ghost { after_line: usize, lines: Vec<String>, tone: Tone, actions: Vec<(ActionId, String)> },
    Widget { after_line: usize, id: WidgetId },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoration {
    pub lines: Range<usize>,
    pub kind: DecorationKind,
}

impl Decoration {
    pub const fn tint(lines: Range<usize>, tone: Tone) -> Self {
        Self { lines, kind: DecorationKind::Tint(tone) }
    }

    pub const fn strike(lines: Range<usize>) -> Self {
        Self { lines, kind: DecorationKind::Strike }
    }

    pub fn ghost(after_line: usize, lines: Vec<String>, tone: Tone, actions: Vec<(ActionId, String)>) -> Self {
        Self { lines: after_line..after_line + 1, kind: DecorationKind::Ghost { after_line, lines, tone, actions } }
    }

    pub const fn widget(after_line: usize, id: WidgetId) -> Self {
        Self { lines: after_line..after_line + 1, kind: DecorationKind::Widget { after_line, id } }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecorationEvent {
    pub doc: DocId,
    pub action: ActionId,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusItem {
    pub owner: Owner,
    pub text: String,
    pub tooltip: String,
    pub command: Option<crate::Command>,
    pub warn: bool,
}
