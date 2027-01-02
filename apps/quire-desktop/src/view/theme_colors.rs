// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::Color32;
use quire_app::Workspace;
use quire_app::markdown::StyleRun;

use super::line_layout::Cx;
use crate::theme::Palette;

pub(super) struct ThemeCx {
    tag_colors: Vec<(String, Color32)>,
    text_font: bool,
}

pub(super) fn recolor(job: &mut egui::text::LayoutJob, text: &str, runs: &[StyleRun], cx: &Cx<'_>) {
    let Some(t) = &cx.theme else { return };
    let pal = cx.pal;
    let mut i = 0;
    for sec in &mut job.sections {
        let a = sec.byte_range.start.0;
        while i < runs.len() && runs[i].range.end <= a {
            i += 1;
        }
        if t.text_font && sec.format.font_id.family == egui::FontFamily::Proportional {
            sec.format.font_id.family = egui::FontFamily::Name(crate::theme::TEXT.into());
        }
        let Some(run) = runs.get(i).filter(|r| r.range.start <= a) else { continue };
        let st = run.style;
        if st.marker || st.code_block || st.front_matter {
            continue;
        }
        if st.heading > 0 && !st.link && !st.wikilink && !st.tag {
            sec.format.color = pal.h[(st.heading as usize - 1).min(5)];
        }
        if (st.link || st.wikilink) && sec.format.color == pal.accent {
            sec.format.color = pal.link;
        }
        if st.quote && sec.format.color == pal.muted {
            sec.format.color = pal.quote;
        }
        if st.conflict {
            sec.format.color = pal.conflict;
        }
        if st.tag && !t.tag_colors.is_empty() {
            let name = text.get(run.range.clone()).unwrap_or_default().trim_start_matches('#').to_lowercase();
            let mut n = name.as_str();
            let found = loop {
                if let Some((_, c)) = t.tag_colors.iter().find(|(k, _)| k == n) {
                    break Some(*c);
                }
                match n.rsplit_once('/') {
                    Some((p, _)) => n = p,
                    None => break None,
                }
            };
            if let Some(c) = found {
                sec.format.color = c;
                sec.format.background = c.gamma_multiply(if pal.dark { 0.22 } else { 0.13 });
            }
        }
    }
}

pub(super) fn theme_cx(ws: &Workspace, pal: &Palette) -> Option<ThemeCx> {
    let tags = &ws.features.themes.tag_colors;
    let text_font = crate::theme::text_font();
    let plain = pal.h.iter().all(|h| *h == pal.strong) && pal.link == pal.accent && pal.quote == pal.muted && pal.conflict == pal.warn;
    if plain && tags.is_empty() && !text_font {
        return None;
    }
    Some(ThemeCx { tag_colors: tags.iter().map(|(k, v)| (k.clone(), crate::theme::color(*v))).collect(), text_font })
}
