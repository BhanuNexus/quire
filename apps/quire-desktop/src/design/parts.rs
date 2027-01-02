// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use egui::{Button, Color32, CursorIcon, Id, Painter, Rect, Response, RichText, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo};

use super::contrast::readable_on;
use super::icon::Icon;
use super::tokens::{font, height, inset, radius, space, stroke};
use crate::theme::{Palette, title_font};

const ICON_SIZE: f32 = 16.0;
const SMALL_ICON_SIZE: f32 = 12.0;
const LONGEST_TAB_NAME: f32 = 200.0;
const BADGE_RADIUS: f32 = 3.5;
const EMPTY_STATE_ICON_SIZE: f32 = 32.0;
const SEARCH_OPENER_WIDTH: f32 = 240.0;
const READING_WIDTH: f32 = 420.0;

pub(crate) struct Tab<'a> {
    pub icon: Icon,
    pub name: &'a str,
    pub selected: bool,
    pub needs_attention: bool,
}

pub(crate) fn focus_ring(ui: &Ui, response: &Response, pal: &Palette) {
    if response.has_focus() {
        ui.painter().rect_stroke(response.rect, radius::CONTROL, Stroke::new(stroke::STRONG, pal.accent), StrokeKind::Inside);
    }
}

fn resting_fill(response: &Response, selected: bool, pal: &Palette) -> Color32 {
    if selected {
        pal.active_bg
    } else if response.hovered() {
        pal.hover
    } else {
        Color32::TRANSPARENT
    }
}

fn announce(response: &Response, selected: bool, name: &str) {
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, name));
}

pub(crate) fn row(ui: &mut Ui, name: &str, selected: bool, row_height: f32, pal: &Palette, paint: impl FnOnce(&Painter, Rect)) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_height), Sense::click());
    announce(&response, selected, name);
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, radius::CONTROL, resting_fill(&response, selected, pal));
        paint(ui.painter(), rect);
        focus_ring(ui, &response, pal);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

pub(crate) fn icon_button(ui: &mut Ui, icon: Icon, name: &str, selected: bool, pal: &Palette) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(height::CONTROL), Sense::click());
    announce(&response, selected, name);
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, radius::CONTROL, resting_fill(&response, selected, pal));
        let ink = if selected {
            pal.accent
        } else if response.hovered() {
            pal.strong
        } else {
            pal.muted
        };
        icon.paint(ui.painter(), rect.center(), ICON_SIZE, ink);
        focus_ring(ui, &response, pal);
    }
    response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(name)
}

pub(crate) fn close_button(ui: &mut Ui, name: &str, pal: &Palette) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(height::SMALLEST_TARGET), Sense::click());
    announce(&response, false, name);
    if ui.is_rect_visible(rect) {
        paint_close(ui, rect, &response, pal);
    }
    response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(name)
}

fn paint_close(ui: &Ui, rect: Rect, response: &Response, pal: &Palette) {
    ui.painter().rect_filled(rect.shrink(space::HAIR), radius::CHIP, resting_fill(response, false, pal));
    let ink = if response.hovered() { pal.strong } else { pal.muted };
    Icon::Close.paint(ui.painter(), rect.center(), SMALL_ICON_SIZE, ink);
    focus_ring(ui, response, pal);
}

pub(crate) struct DocumentTab {
    pub response: Response,
    pub close: bool,
}

pub(crate) fn document_tab(ui: &mut Ui, name: RichText, selected: bool, close_name: &str, pal: &Palette) -> DocumentTab {
    let spoken = name.text().to_string();
    let ink = if selected { pal.strong } else { pal.muted };
    let text = egui::WidgetText::from(name.size(font::BODY).color(ink)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        LONGEST_TAB_NAME,
        egui::TextStyle::Body,
    );
    let close_width = height::SMALLEST_TARGET;
    let size = Vec2::new(space::ROOMY + text.size().x + space::HAIR + close_width, height::ROW);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    announce(&response, selected, &spoken);
    let close_rect = Rect::from_center_size(rect.right_center() - Vec2::new(close_width / 2.0, 0.0), Vec2::splat(close_width));
    let close = ui.interact(close_rect, response.id.with("close"), Sense::click());
    announce(&close, false, close_name);
    if ui.is_rect_visible(rect) {
        let fill = if selected { pal.bg } else { resting_fill(&response, false, pal) };
        ui.painter().rect_filled(rect, radius::CONTROL, fill);
        if selected {
            ui.painter().rect_stroke(rect, radius::CONTROL, Stroke::new(stroke::HAIRLINE, pal.border), StrokeKind::Inside);
        }
        let text_at = egui::pos2(rect.left() + space::ROOMY, rect.center().y - text.size().y / 2.0);
        ui.painter().galley(text_at, text, ink);
        if selected || response.contains_pointer() || close.has_focus() {
            paint_close(ui, close_rect, &close, pal);
        }
        focus_ring(ui, &response, pal);
    }
    let close = close.on_hover_text(close_name).clicked();
    DocumentTab { response, close }
}

pub(crate) fn icon_tabs(ui: &mut Ui, tabs: &[Tab<'_>], pal: &Palette) -> Option<usize> {
    let mut chosen = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::HAIR);
        for (position, tab) in tabs.iter().enumerate() {
            let response = icon_button(ui, tab.icon, tab.name, tab.selected, pal);
            if tab.needs_attention {
                let corner = response.rect.right_top() + Vec2::new(-space::SNUG, space::SNUG);
                ui.painter().circle(corner, BADGE_RADIUS, pal.accent, Stroke::new(stroke::HAIRLINE, pal.panel));
            }
            if response.clicked() {
                chosen = Some(position);
            }
        }
    });
    chosen
}

pub(crate) fn search_opener(ui: &mut Ui, text: &str, keys: &str, pal: &Palette) -> Response {
    let button = Button::new(RichText::new(text).size(font::SMALL).color(pal.muted))
        .shortcut_text(RichText::new(keys).size(font::CAPTION).color(pal.muted))
        .fill(pal.bg)
        .min_size(Vec2::new(SEARCH_OPENER_WIDTH, height::CONTROL));
    ui.add(button).on_hover_cursor(CursorIcon::PointingHand)
}

pub(crate) fn panel_title(ui: &mut Ui, title: &str, pal: &Palette, actions: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(title_font(font::LEAD)).color(pal.strong));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = space::HAIR;
            actions(ui);
        });
    });
}

pub(crate) fn disclosure(ui: &mut Ui, openness: f32, response: &Response) {
    let icon = if openness > 0.5 { Icon::ChevronDown } else { Icon::ChevronRight };
    icon.paint(ui.painter(), response.rect.center(), SMALL_ICON_SIZE, ui.style().interact(response).fg_stroke.color);
}

pub(crate) fn section_title(ui: &mut Ui, title: &str, pal: &Palette) {
    ui.add_space(space::ROOMY);
    ui.label(RichText::new(title).size(font::SMALL).strong().color(pal.muted));
    ui.add_space(space::HAIR);
}

pub(crate) fn hint(ui: &mut Ui, text: &str, pal: &Palette) -> Response {
    ui.add(egui::Label::new(RichText::new(text).size(font::SMALL).color(pal.muted)).wrap())
}

pub(crate) fn primary_button<'a>(label: &str, pal: &Palette) -> Button<'a> {
    Button::new(RichText::new(label).strong().color(readable_on(pal.accent))).fill(pal.accent)
}

pub(crate) fn danger_button<'a>(label: &str, pal: &Palette) -> Button<'a> {
    Button::new(RichText::new(label).strong().color(readable_on(pal.danger))).fill(pal.danger)
}

pub(crate) fn empty_state(ui: &mut Ui, icon: Icon, title: &str, text: &str, pal: &Palette) {
    ui.add_space(space::SECTION);
    ui.vertical_centered(|ui| {
        ui.set_max_width(READING_WIDTH.min(ui.available_width()));
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(EMPTY_STATE_ICON_SIZE), Sense::hover());
        icon.paint(ui.painter(), rect.center(), EMPTY_STATE_ICON_SIZE, pal.faint);
        ui.add_space(space::BASE);
        ui.label(RichText::new(title).font(title_font(font::LEAD)).color(pal.strong));
        ui.add(egui::Label::new(RichText::new(text).size(font::SMALL).color(pal.muted)).wrap());
    });
}

pub(crate) fn card(pal: &Palette) -> egui::Frame {
    egui::Frame::NONE
        .fill(pal.raised)
        .stroke(Stroke::new(stroke::HAIRLINE, pal.border))
        .corner_radius(radius::CARD)
        .inner_margin(inset::CARD)
}

pub(crate) fn dialog(ctx: &egui::Context, name: &str, pal: &Palette) -> egui::Modal {
    egui::Modal::new(Id::unique(name))
        .frame(egui::Frame::popup(&ctx.global_style()).fill(pal.panel).corner_radius(radius::DIALOG).inner_margin(inset::DIALOG))
}
