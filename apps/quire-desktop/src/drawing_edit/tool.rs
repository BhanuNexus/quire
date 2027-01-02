// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::Key;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    Select,
    Hand,
    Rectangle,
    Diamond,
    Ellipse,
    Arrow,
    Line,
    Draw,
    Text,
    Image,
    Eraser,
}

pub(super) struct ToolButton {
    pub(super) tool: Tool,
    pub(super) icon: &'static str,
    pub(super) name: &'static str,
    pub(super) keys: &'static str,
}

impl Tool {
    pub(super) const BUTTONS: [ToolButton; 11] = [
        ToolButton { tool: Self::Hand, icon: "✋", name: "Hand (pan)", keys: "H" },
        ToolButton { tool: Self::Select, icon: "↖", name: "Select", keys: "V or 1" },
        ToolButton { tool: Self::Rectangle, icon: "□", name: "Rectangle", keys: "R or 2" },
        ToolButton { tool: Self::Diamond, icon: "◇", name: "Diamond", keys: "D or 3" },
        ToolButton { tool: Self::Ellipse, icon: "◯", name: "Ellipse", keys: "O or 4" },
        ToolButton { tool: Self::Arrow, icon: "→", name: "Arrow", keys: "A or 5" },
        ToolButton { tool: Self::Line, icon: "—", name: "Line", keys: "L or 6" },
        ToolButton { tool: Self::Draw, icon: "✏", name: "Draw", keys: "P or 7" },
        ToolButton { tool: Self::Text, icon: "A", name: "Text", keys: "T or 8" },
        ToolButton { tool: Self::Image, icon: "🖼", name: "Picture from the vault", keys: "9" },
        ToolButton { tool: Self::Eraser, icon: "⌫", name: "Eraser", keys: "E or 0" },
    ];

    pub(super) const fn element_type(self) -> Option<&'static str> {
        match self {
            Self::Rectangle => Some("rectangle"),
            Self::Diamond => Some("diamond"),
            Self::Ellipse => Some("ellipse"),
            Self::Arrow => Some("arrow"),
            Self::Line => Some("line"),
            Self::Draw => Some("freedraw"),
            _ => None,
        }
    }

    pub(super) fn for_key(k: Key) -> Option<Self> {
        Some(match k {
            Key::V | Key::Num1 => Self::Select,
            Key::H => Self::Hand,
            Key::R | Key::Num2 => Self::Rectangle,
            Key::D | Key::Num3 => Self::Diamond,
            Key::O | Key::Num4 => Self::Ellipse,
            Key::A | Key::Num5 => Self::Arrow,
            Key::L | Key::Num6 => Self::Line,
            Key::P | Key::X | Key::Num7 => Self::Draw,
            Key::T | Key::Num8 => Self::Text,
            Key::Num9 => Self::Image,
            Key::E | Key::Num0 => Self::Eraser,
            _ => return None,
        })
    }
}

pub(crate) const SHORTCUTS: &[(&str, &str)] = &[
    ("Ctrl+Z", "Undo"),
    ("Ctrl+Shift+Z", "Redo"),
    ("Ctrl+Y", "Redo"),
    ("Ctrl+A", "Select all"),
    ("Ctrl+D", "Duplicate"),
    ("Ctrl+Shift+L", "Lock or unlock"),
    ("Ctrl+CloseBracket", "Bring forward"),
    ("Ctrl+OpenBracket", "Send backward"),
    ("Ctrl+Shift+ArrowLeft", "Align left"),
    ("Ctrl+Shift+ArrowRight", "Align right"),
    ("Ctrl+Shift+ArrowUp", "Align top"),
    ("Ctrl+Shift+ArrowDown", "Align bottom"),
    ("Ctrl+0", "Zoom to 100 %"),
    ("Shift+1", "Zoom to fit"),
    ("Ctrl+Quote", "Grid on or off"),
];
