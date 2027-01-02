// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::RichText;
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use quire_app::Workspace;
use quire_app::markdown::render::{for_preview, parse_note_url};

use super::PanelOut;
use crate::design::tokens::inset;
use crate::theme::Palette;

pub(crate) fn callout_alerts() -> egui_commonmark::AlertBundle {
    egui_commonmark::AlertBundle::from_alerts(
        quire_app::markdown::callout::KINDS
            .iter()
            .map(|k| egui_commonmark::Alert {
                accent_color: egui::Color32::from_rgb(k.color[0], k.color[1], k.color[2]),
                icon: k.glyph,
                identifier: k.id.to_uppercase(),
                identifier_rendered: k.label.to_string(),
            })
            .collect(),
    )
}

pub(crate) fn preview(ui: &mut egui::Ui, ws: &mut Workspace, cache: &mut CommonMarkCache, pal: &Palette) -> PanelOut {
    let mut out = PanelOut::default();
    let Some(doc) = ws.active_doc() else {
        return out;
    };
    if doc.large {
        ui.label(RichText::new("Preview is off for very large files.").color(pal.muted));
        return out;
    }
    let text = doc.text().to_string();
    let text = match doc.path.clone() {
        Some(p) => crate::trust_ui::mark_flagged_citations(ws, &p, text),
        None => text,
    };
    let figures = quire_app::markdown::blocks::figures(&text);
    let mut diagrams: Vec<String> = Vec::new();
    let text = if figures.iter().any(|f| f.kind == quire_app::markdown::blocks::FigureKind::Diagram) {
        let lines: Vec<&str> = text.split('\n').collect();
        let mut out = Vec::with_capacity(lines.len());
        let mut i = 0;
        while i < lines.len() {
            if let Some(f) = figures.iter().find(|f| f.first_line == i && f.kind == quire_app::markdown::blocks::FigureKind::Diagram) {
                let indent: String = lines[i].chars().take_while(|c| c.is_whitespace()).collect();
                out.push(format!("{indent}$$quire-diagram:{}$$", diagrams.len()));
                diagrams.push(f.source.clone());
                i = f.last_line + 1;
            } else {
                out.push(lines[i].to_string());
                i += 1;
            }
        }
        out.join("\n")
    } else {
        text
    };
    let text = quire_app::citations::render_source(ws, &text);
    let ctx = ui.ctx().clone();
    let md = for_preview(&text, &|t| crate::locked_media::uri(&ctx, ws, t));
    let urls: Vec<String> =
        md.match_indices("(quire://note/").filter_map(|(i, _)| md[i + 1..].find(')').map(|e| md[i + 1..i + 1 + e].to_string())).collect();
    for u in &urls {
        cache.add_link_hook(u.clone());
    }
    egui::ScrollArea::vertical().id_salt("preview").auto_shrink([false, false]).show(ui, |ui| {
        egui::Frame::NONE.inner_margin(inset::PAGE).show(ui, |ui| {
            crate::theme::reading_style(ui, ws.settings.font_size);
            let (text_color, dark, size) = (pal.text, pal.dark, ui.style().text_styles[&egui::TextStyle::Body].size);
            let pal_c = *pal;
            let math = move |ui: &mut egui::Ui, src: &str, inline: bool| {
                let diagram = src.trim().strip_prefix("quire-diagram:").and_then(|n| n.parse::<usize>().ok()).and_then(|n| diagrams.get(n));
                let job = match diagram {
                    Some(source) => crate::typeset_ui::Job::Diagram { source: source.clone(), dark },
                    None => crate::typeset_ui::Job::Math {
                        latex: src.trim().to_string(),
                        display: !inline,
                        size: size.round() as u32,
                        color: crate::typeset_ui::rgba(text_color),
                    },
                };
                match crate::typeset_ui::request(ui.ctx(), &job) {
                    crate::typeset_ui::Out::Ready(p) => {
                        let scale = (ui.available_width() / p.size.x).min(1.0);
                        if let Some(source) = diagram {
                            let (r, _) = ui.allocate_exact_size(p.size * scale, egui::Sense::hover());
                            let _ = crate::diagram_ui::show(ui, r, &p, source, &pal_c, false);
                        } else {
                            ui.image((p.texture.id(), p.size * scale));
                        }
                    }
                    crate::typeset_ui::Out::Pending => {
                        ui.label(RichText::new("…").weak());
                    }
                    crate::typeset_ui::Out::Failed(e) => {
                        ui.label(RichText::new(if inline { src.to_string() } else { format!("{src}\n({e})") }).monospace().weak());
                    }
                }
            };
            CommonMarkViewer::new()
                .alerts(callout_alerts())
                .render_math_fn(crate::typeset_ui::AVAILABLE.then_some(&math as &egui_commonmark::RenderMathFn))
                .show(ui, cache, &md);
        });
    });
    let mut target = None;
    for u in &urls {
        if cache.get_link_hook(u) == Some(true) {
            target = parse_note_url(u);
        }
        cache.remove_link_hook(u);
    }
    if let Some((t, h)) = target {
        out.jumped = ws.open_link(&t, h.as_deref()).is_some();
    }
    out
}
