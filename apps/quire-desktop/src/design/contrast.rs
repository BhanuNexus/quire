// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use egui::Color32;

fn luminance(color: Color32) -> f32 {
    let linear = |channel: u8| {
        let share = f32::from(channel) / 255.0;
        if share <= 0.040_45 { share / 12.92 } else { ((share + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
}

pub(crate) fn ratio(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

pub(crate) fn readable_on(fill: Color32) -> Color32 {
    if ratio(Color32::WHITE, fill) >= ratio(Color32::BLACK, fill) { Color32::WHITE } else { Color32::BLACK }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{BASE_DARK, BASE_LIGHT, Palette, build};

    const READABLE: f32 = 4.5;
    const PERCEIVABLE: f32 = 3.0;

    fn bundled_palettes() -> Vec<(String, Palette)> {
        let mut all = vec![("Built-in light".to_string(), BASE_LIGHT), ("Built-in dark".to_string(), BASE_DARK)];
        for (name, file) in quire_app::themes::BUNDLED {
            let theme = quire_app::themes::parse(name, file).expect("a bundled theme parses");
            all.push((format!("{name} light"), build(&BASE_LIGHT, Some(&theme.light), None)));
            all.push((format!("{name} dark"), build(&BASE_DARK, Some(&theme.dark), None)));
        }
        all
    }

    fn surfaces(p: &Palette) -> [(&'static str, Color32); 5] {
        [("bg", p.bg), ("panel", p.panel), ("raised", p.raised), ("hover", p.hover), ("active_bg", p.active_bg)]
    }

    #[test]
    fn every_bundled_theme_is_legible() {
        let mut failures = Vec::new();
        for (theme, p) in bundled_palettes() {
            let inks = [
                ("text", p.text, READABLE),
                ("strong", p.strong, READABLE),
                ("muted", p.muted, READABLE),
                ("accent", p.accent, READABLE),
                ("link", p.link, READABLE),
                ("tag", p.tag, READABLE),
                ("quote", p.quote, READABLE),
                ("warn", p.warn, READABLE),
                ("danger", p.danger, READABLE),
                ("added", p.added, READABLE),
                ("conflict", p.conflict, READABLE),
                ("faint", p.faint, PERCEIVABLE),
            ];
            for (ink, color, least) in inks {
                for (surface, fill) in surfaces(&p) {
                    let found = ratio(color, fill);
                    if found < least {
                        failures.push(format!("{theme}: {ink} on {surface} is {found:.2}, needs {least}"));
                    }
                }
            }
            for (ink, color, surface, fill) in [
                ("tag", p.tag, "tag_bg", p.tag_bg),
                ("text", p.text, "mark_bg", p.mark_bg),
                ("text", p.text, "code_bg", p.code_bg),
                ("muted", p.muted, "code_bg", p.code_bg),
                ("text", p.text, "selection", p.selection),
            ] {
                let found = ratio(color, fill);
                if found < READABLE {
                    failures.push(format!("{theme}: {ink} on {surface} is {found:.2}, needs {READABLE}"));
                }
            }
            for (level, heading) in p.h.iter().enumerate() {
                let found = ratio(*heading, p.bg);
                if found < READABLE {
                    failures.push(format!("{theme}: h{} on bg is {found:.2}, needs {READABLE}", level + 1));
                }
            }
        }
        assert!(failures.is_empty(), "{} pairs are hard to read:\n{}", failures.len(), failures.join("\n"));
    }

    #[test]
    fn black_on_white_is_the_largest_ratio() {
        assert!((ratio(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 0.01);
        assert_eq!(readable_on(Color32::from_rgb(20, 30, 120)), Color32::WHITE);
        assert_eq!(readable_on(Color32::from_rgb(240, 220, 90)), Color32::BLACK);
    }
}
