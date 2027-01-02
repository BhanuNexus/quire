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

impl Tool {
    pub(crate) const ALL: [(Self, &'static str, &'static str, &'static str); 11] = [
        (Self::Hand, "✋", "Hand (pan)", "H"),
        (Self::Select, "↖", "Select", "V or 1"),
        (Self::Rectangle, "□", "Rectangle", "R or 2"),
        (Self::Diamond, "◇", "Diamond", "D or 3"),
        (Self::Ellipse, "◯", "Ellipse", "O or 4"),
        (Self::Arrow, "→", "Arrow", "A or 5"),
        (Self::Line, "—", "Line", "L or 6"),
        (Self::Draw, "✏", "Draw", "P or 7"),
        (Self::Text, "A", "Text", "T or 8"),
        (Self::Image, "🖼", "Picture from the vault", "9"),
        (Self::Eraser, "⌫", "Eraser", "E or 0"),
    ];

    pub(super) const fn kind(self) -> Option<&'static str> {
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
