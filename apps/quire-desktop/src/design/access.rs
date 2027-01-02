// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use egui::{Color32, CursorIcon, Id, Label, Rect, Response, Role, Sense, Stroke, Ui, Vec2, WidgetInfo, accesskit};

use super::parts::focus_ring;
use super::tokens::{height, stroke};
use crate::theme::Palette;

const SWATCH_RADIUS: f32 = 8.0;
const CHOSEN_RING_RADIUS: f32 = 10.5;

pub(crate) trait Access: Sized {
    fn named(self, name: &str) -> Self;
    fn announced(self, live: accesskit::Live) -> Self;
    fn drawing_surface(self, name: &str) -> Self;
    fn pressable(self, ui: &Ui, name: &str, pal: &Palette) -> Self;
    fn choice(self, ui: &Ui, name: &str, chosen: bool, pal: &Palette) -> Self;
}

impl Access for Response {
    fn named(self, name: &str) -> Self {
        self.ctx.accesskit_node_builder(self.id, |node| node.set_label(name));
        self
    }

    fn announced(self, live: accesskit::Live) -> Self {
        self.ctx.accesskit_node_builder(self.id, |node| node.set_live(live));
        self
    }

    fn drawing_surface(self, name: &str) -> Self {
        self.ctx.accesskit_node_builder(self.id, |node| node.set_role(Role::Canvas));
        self.named(name)
    }

    fn pressable(self, ui: &Ui, name: &str, pal: &Palette) -> Self {
        self.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
        focus_ring(ui, &self, pal);
        self
    }

    fn choice(self, ui: &Ui, name: &str, chosen: bool, pal: &Palette) -> Self {
        self.widget_info(|| WidgetInfo::selected(Role::Button, true, chosen, name));
        focus_ring(ui, &self, pal);
        self
    }
}

pub(crate) fn text_button(ui: &mut Ui, label: Label, pal: &Palette) -> Response {
    let name = label.text().to_string();
    ui.add(label.sense(Sense::click())).pressable(ui, &name, pal).on_hover_cursor(CursorIcon::PointingHand)
}

pub(crate) fn swatch(ui: &mut Ui, color: Color32, name: &str, chosen: bool, pal: &Palette) -> Response {
    let (area, response) = ui.allocate_exact_size(Vec2::splat(height::SMALLEST_TARGET), Sense::click());
    ui.painter().circle_filled(area.center(), SWATCH_RADIUS, color);
    if chosen {
        ui.painter().circle_stroke(area.center(), CHOSEN_RING_RADIUS, Stroke::new(stroke::STRONG, pal.strong));
    }
    response.choice(ui, name, chosen, pal).on_hover_cursor(CursorIcon::PointingHand).on_hover_text(name)
}

pub(crate) fn keep_clicks_from_what_is_below(ui: &Ui, area: Rect, id: Id) {
    let response = ui.interact(area, id, Sense::CLICK);
    response.ctx.accesskit_node_builder(response.id, accesskit::Node::set_hidden);
}
