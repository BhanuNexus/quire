// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{Color32, RichText, Sense, Stroke, StrokeKind, Vec2};
use quire_app::Workspace;
use quire_canvas::drawing::{Align, Drawing, Z};
use quire_canvas::excalidraw;
use quire_canvas::ojson::Json;

use super::tool::Tool;
use super::{DrawingEditor, LinkDraft};
use crate::design::access::Access;
use crate::design::tokens::{font, height, radius, space, stroke};
use crate::panels::PanelOut;
use crate::theme::Palette;

impl DrawingEditor {
    pub(super) fn panel_ui(&mut self, ui: &mut egui::Ui, ws: &mut Workspace, pal: &Palette, out: &mut PanelOut) {
        let d = self.d.as_ref();
        let first = self.sel.first().and_then(|id| d?.get(id)).cloned();
        let kinds: Vec<String> = self.sel.iter().filter_map(|id| d?.get(id)?.str("type").map(str::to_string)).collect();
        let creating = self.tool.element_type().is_some() || self.tool == Tool::Text;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = space::TIGHT;
            if first.is_none() && !creating {
                ui.label(RichText::new("Select something to style it, or pick a tool.").color(pal.muted).size(font::SMALL));
                ui.add_space(space::BASE);
                ui.label(RichText::new("Double-click: add text. Ctrl+click a link to open it.").color(pal.muted).size(font::CAPTION));
                return;
            }
            let get_s = |k: &str, dflt: &str| first.as_ref().and_then(|e| e.str(k)).map_or_else(|| dflt.to_string(), str::to_string);
            let get_n = |k: &str, dflt: f64| first.as_ref().and_then(|e| e.num(k)).unwrap_or(dflt);
            let has = |k: &[&str]| kinds.iter().any(|x| k.contains(&x.as_str())) || (first.is_none() && creating);
            let mut set: Option<(&'static str, Json)> = None;
            let label = |ui: &mut egui::Ui, t: &str| {
                ui.add_space(space::TIGHT);
                ui.label(RichText::new(t).size(font::CAPTION).color(pal.muted));
            };
            label(ui, "Stroke");
            let stroke = get_s("strokeColor", &self.style.stroke);
            ui.horizontal_wrapped(|ui| {
                for c in ["#1e1e1e", "#e03131", "#2f9e44", "#1971c2", "#f08c00", "#9c36b5"] {
                    if swatch(ui, c, stroke == c, pal).clicked() {
                        set = Some(("strokeColor", Json::str(c)));
                    }
                }
            });
            if has(&["rectangle", "ellipse", "diamond", "line", "freedraw"]) || first.is_none() {
                label(ui, "Background");
                let bg = get_s("backgroundColor", &self.style.background);
                ui.horizontal_wrapped(|ui| {
                    for c in ["transparent", "#ffc9c9", "#b2f2bb", "#a5d8ff", "#ffec99", "#eebefa"] {
                        if swatch(ui, c, bg == c, pal).clicked() {
                            set = Some(("backgroundColor", Json::str(c)));
                        }
                    }
                });
                label(ui, "Fill");
                let fs = get_s("fillStyle", &self.style.fill_style);
                ui.horizontal_wrapped(|ui| {
                    for (v, t) in [("hachure", "Hachure"), ("cross-hatch", "Cross"), ("solid", "Solid")] {
                        if ui.selectable_label(fs == v, t).clicked() {
                            set = Some(("fillStyle", Json::str(v)));
                        }
                    }
                });
            }
            if !kinds.iter().all(|k| k == "text" || k == "image") || first.is_none() {
                label(ui, "Stroke width");
                let sw = get_n("strokeWidth", self.style.stroke_width);
                ui.horizontal_wrapped(|ui| {
                    for (v, t) in [(1.0, "Thin"), (2.0, "Bold"), (4.0, "Extra bold")] {
                        if ui.selectable_label((sw - v).abs() < 0.01, t).clicked() {
                            set = Some(("strokeWidth", Json::num(v)));
                        }
                    }
                });
                label(ui, "Stroke style");
                let ss = get_s("strokeStyle", &self.style.stroke_style);
                ui.horizontal_wrapped(|ui| {
                    for (v, t) in [("solid", "Solid"), ("dashed", "Dashed"), ("dotted", "Dotted")] {
                        if ui.selectable_label(ss == v, t).clicked() {
                            set = Some(("strokeStyle", Json::str(v)));
                        }
                    }
                });
                label(ui, "Sloppiness (kept for Excalidraw; drawn clean here)");
                let ro = get_n("roughness", self.style.roughness);
                ui.horizontal_wrapped(|ui| {
                    for (v, t) in [(0.0, "Architect"), (1.0, "Artist"), (2.0, "Cartoonist")] {
                        if ui.selectable_label((ro - v).abs() < 0.01, t).clicked() {
                            set = Some(("roughness", Json::num(v)));
                        }
                    }
                });
            }
            if has(&["rectangle", "diamond", "arrow", "line"]) {
                label(ui, "Edges");
                let round = first.as_ref().map_or(self.style.rounded, |e| e.get("roundness").is_some_and(|r| !r.is_null()));
                ui.horizontal_wrapped(|ui| {
                    if ui.selectable_label(!round, "Sharp").clicked() {
                        self.style.rounded = false;
                        set = Some(("roundness", Json::Null));
                    }
                    if ui.selectable_label(round, "Round").clicked() {
                        self.style.rounded = true;
                        let t = if first.as_ref().and_then(|e| e.str("type")) == Some("rectangle") { 3.0 } else { 2.0 };
                        set = Some(("roundness", Json::Obj(quire_canvas::ojson::Obj(vec![("type".into(), Json::num(t))]))));
                    }
                });
            }
            if has(&["arrow"]) {
                label(ui, "Arrowheads");
                for (key, cur) in [("startArrowhead", self.style.start_arrow.clone()), ("endArrowhead", self.style.end_arrow.clone())] {
                    let cur = first.as_ref().map_or(cur, |e| e.str(key).map(str::to_string));
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(if key == "startArrowhead" { "Start" } else { "End" }).size(font::CAPTION));
                        for (v, t) in [(None, "—"), (Some("arrow"), "→"), (Some("triangle"), "▶"), (Some("bar"), "|"), (Some("dot"), "●")]
                        {
                            if ui.selectable_label(cur.as_deref() == v, t).clicked() {
                                set = Some((key, v.map_or(Json::Null, Json::str)));
                            }
                        }
                    });
                }
            }
            if has(&["text"]) || self.tool == Tool::Text || kinds.iter().any(|k| matches!(k.as_str(), "rectangle" | "ellipse" | "diamond"))
            {
                let tfirst = first.as_ref().filter(|e| e.str("type") == Some("text"));
                label(ui, "Font");
                let fam = tfirst.as_ref().and_then(|e| e.num("fontFamily")).unwrap_or(self.style.font_family as f64) as i64;
                ui.horizontal_wrapped(|ui| {
                    for (v, t) in [(5, "Hand-drawn"), (6, "Normal"), (8, "Code")] {
                        if ui
                            .selectable_label(fam == v || (v == 5 && fam == 1) || (v == 6 && fam == 2) || (v == 8 && fam == 3), t)
                            .clicked()
                        {
                            set = Some(("fontFamily", Json::num(v as f64)));
                        }
                    }
                });
                label(ui, "Font size");
                let fsz = tfirst.as_ref().and_then(|e| e.num("fontSize")).unwrap_or(self.style.font_size);
                ui.horizontal_wrapped(|ui| {
                    for (v, t) in [(16.0, "S"), (20.0, "M"), (28.0, "L"), (36.0, "XL")] {
                        if ui.selectable_label((fsz - v).abs() < 0.01, t).clicked() {
                            set = Some(("fontSize", Json::num(v)));
                        }
                    }
                });
                label(ui, "Text align");
                let ta =
                    tfirst.as_ref().and_then(|e| e.str("textAlign").map(str::to_string)).unwrap_or_else(|| self.style.text_align.clone());
                ui.horizontal_wrapped(|ui| {
                    for (v, t) in [("left", "Left"), ("center", "Center"), ("right", "Right")] {
                        if ui.selectable_label(ta == v, t).clicked() {
                            set = Some(("textAlign", Json::str(v)));
                        }
                    }
                });
            }
            label(ui, "Opacity");
            let mut op = get_n("opacity", self.style.opacity);
            if ui.add(egui::Slider::new(&mut op, 0.0..=100.0).step_by(10.0).integer()).named("Opacity").changed() {
                set = Some(("opacity", Json::num(op.round())));
            }
            if let Some((k, v)) = set {
                self.set_style(k, &v);
            }
            if first.is_none() {
                return;
            }
            label(ui, "Layers");
            ui.horizontal_wrapped(|ui| {
                for (z, t, tip) in [
                    (Z::Back, "To back", "Send to back"),
                    (Z::Backward, "Back", "Send backward — Ctrl+["),
                    (Z::Forward, "Forward", "Bring forward — Ctrl+]"),
                    (Z::Front, "To front", "Bring to front"),
                ] {
                    if ui.button(t).on_hover_text(tip).clicked() {
                        self.on_sel(|d, s, cx| d.reorder(s, z, cx));
                    }
                }
            });
            if self.sel.len() > 1 {
                label(ui, "Align");
                ui.horizontal_wrapped(|ui| {
                    for (a, t, tip) in [
                        (Align::Left, "Left", "Ctrl+Shift+←"),
                        (Align::CenterX, "Centre", "Centre horizontally"),
                        (Align::Right, "Right", "Ctrl+Shift+→"),
                        (Align::Top, "Top", "Ctrl+Shift+↑"),
                        (Align::CenterY, "Middle", "Centre vertically"),
                        (Align::Bottom, "Bottom", "Ctrl+Shift+↓"),
                    ] {
                        if ui.button(t).on_hover_text(tip).clicked() {
                            self.on_sel(|d, s, cx| d.align(s, a, cx));
                        }
                    }
                });
            }
            label(ui, "Actions");
            ui.horizontal_wrapped(|ui| {
                if ui.button("Duplicate").on_hover_text("Ctrl+D").clicked() {
                    self.duplicate();
                }
                if ui.button("Delete").on_hover_text("Delete").clicked() {
                    self.delete_sel();
                }
                if self.sel.len() > 1 && ui.button("Group").clicked() {
                    self.on_sel(|d, s, cx| {
                        d.group(s, cx);
                    });
                }
                let grouped = first.as_ref().and_then(|e| e.arr("groupIds")).is_some_and(|g| !g.is_empty());
                if grouped && ui.button("Ungroup").clicked() {
                    self.on_sel(Drawing::ungroup);
                }
                let locked = first.as_ref().and_then(|e| e.bool("locked")) == Some(true);
                if ui.button(if locked { "Unlock" } else { "Lock" }).on_hover_text("Ctrl+Shift+L").clicked() {
                    self.toggle_lock();
                }
            });
            if self.sel.len() == 1 {
                label(ui, "Link ([[Note]] or a web address)");
                let cur = first.as_ref().and_then(|e| e.str("link")).unwrap_or_default().to_string();
                let id = self.sel[0].clone();
                if self.link_draft.as_ref().is_none_or(|l| l.element != id || l.saved != cur) {
                    self.link_draft = Some(LinkDraft { element: id, saved: cur.clone(), typed: cur.clone() });
                }
                let Some(LinkDraft { typed: buf, .. }) = self.link_draft.as_mut() else { return };
                let r = ui.add(egui::TextEdit::singleline(buf).hint_text("[[Note]]").desired_width(f32::INFINITY)).named("Link");
                if r.lost_focus() {
                    let v = buf.trim().to_string();
                    self.link_draft = None;
                    if v != cur {
                        self.on_sel(|d, s, cx| d.set_field(s, "link", &if v.is_empty() { Json::Null } else { Json::str(&v) }, cx));
                    }
                }
                if !cur.is_empty() && ui.link(format!("Open {cur}")).clicked() {
                    Self::open_link(ws, ui.ctx(), &cur, out);
                }
            }
        });
    }
}

fn swatch(ui: &mut egui::Ui, c: &str, on: bool, pal: &Palette) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(height::SMALLEST_TARGET), Sense::click());
    let col = excalidraw::Rgba::parse(c).map_or(Color32::TRANSPARENT, |c| {
        let [r, g, b, a] = c.0;
        Color32::from_rgba_unmultiplied(r, g, b, a)
    });
    let p = ui.painter();
    p.rect_filled(r.shrink(2.0), radius::CHIP, col);
    if col == Color32::TRANSPARENT {
        p.line_segment([r.shrink(5.0).left_bottom(), r.shrink(5.0).right_top()], Stroke::new(stroke::HAIRLINE, pal.danger));
    }
    p.rect_stroke(
        r.shrink(2.0),
        4.0,
        Stroke::new(if on { 2.0 } else { 1.0 }, if on { pal.accent } else { pal.border }),
        StrokeKind::Outside,
    );
    resp.choice(ui, &format!("Colour {c}"), on, pal).on_hover_text(c)
}
