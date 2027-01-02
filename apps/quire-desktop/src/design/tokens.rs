// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
pub(crate) mod font {
    pub(crate) const CAPTION: f32 = 11.5;
    pub(crate) const SMALL: f32 = 12.5;
    pub(crate) const BODY: f32 = 13.5;
    pub(crate) const LEAD: f32 = 15.0;
    pub(crate) const TITLE: f32 = 18.0;
    pub(crate) const HEADING: f32 = 22.0;
    pub(crate) const DISPLAY: f32 = 28.0;
    pub(crate) const HERO: f32 = 40.0;
}

pub(crate) mod space {
    pub(crate) const HAIR: f32 = 2.0;
    pub(crate) const TIGHT: f32 = 4.0;
    pub(crate) const SNUG: f32 = 6.0;
    pub(crate) const BASE: f32 = 8.0;
    pub(crate) const ROOMY: f32 = 12.0;
    pub(crate) const LOOSE: f32 = 16.0;
    pub(crate) const SECTION: f32 = 24.0;
    pub(crate) const PAGE: f32 = 32.0;
}

pub(crate) mod inset {
    use egui::Margin;

    pub(crate) const CHIP: Margin = Margin::symmetric(6, 2);
    pub(crate) const MENU: Margin = Margin::same(6);
    pub(crate) const CONTROL: Margin = Margin::symmetric(8, 4);
    pub(crate) const TOOLBAR: Margin = Margin::symmetric(8, 6);
    pub(crate) const PANEL: Margin = Margin::symmetric(12, 4);
    pub(crate) const BANNER: Margin = Margin::symmetric(12, 8);
    pub(crate) const CARD: Margin = Margin::same(12);
    pub(crate) const DIALOG: Margin = Margin::same(20);
    pub(crate) const PAGE: Margin = Margin::symmetric(24, 16);
    pub(crate) const EDITOR: Margin = Margin::symmetric(2, 28);
}

pub(crate) mod radius {
    pub(crate) const SQUARE: f32 = 0.0;
    pub(crate) const MARK: f32 = 2.0;
    pub(crate) const CHIP: f32 = 4.0;
    pub(crate) const CONTROL: f32 = 6.0;
    pub(crate) const CARD: f32 = 8.0;
    pub(crate) const DIALOG: f32 = 12.0;
}

pub(crate) mod stroke {
    pub(crate) const HAIRLINE: f32 = 1.0;
    pub(crate) const REGULAR: f32 = 1.5;
    pub(crate) const STRONG: f32 = 2.0;
}

pub(crate) mod height {
    pub(crate) const CONTROL: f32 = 26.0;
    pub(crate) const ROW: f32 = 28.0;
    pub(crate) const MENU_ROW: f32 = 34.0;
    pub(crate) const SMALLEST_TARGET: f32 = 24.0;
}

pub(crate) mod motion {
    pub(crate) const QUICK_SECONDS: f32 = 0.09;
}
