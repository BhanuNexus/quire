// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use egui::{Color32, Ui, Vec2};
use quire_app::Workspace;
use quire_app::document::Document;
use quire_app::markdown::blocks;

use super::{DocView, FastEditor};

const MAX_IMAGE_HEIGHT: f32 = 360.0;
const FARTHEST_CALLOUT_HEADER: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Deco {
    Bullet(usize),
    Task { col: usize, done: bool },
    Rule,
    TableLine { width: f32, strong: bool },
    Callout { kind: usize, col: usize, label: bool },
    Math { col: usize, tex: egui::TextureId, w: f32, h: f32, baseline: f32 },
    Misspelled { start: usize, end: usize },
}

pub(super) fn callout_icon_width(size: f32) -> f32 {
    (size * 1.55).round()
}

pub(super) fn callout_color(kind: &quire_app::markdown::callout::CalloutKind) -> Color32 {
    Color32::from_rgb(kind.color[0], kind.color[1], kind.color[2])
}

fn is_quote_line(t: &str) -> bool {
    let trimmed = t.trim_start_matches(' ');
    t.len() - trimmed.len() <= 3 && trimmed.starts_with('>')
}

pub(super) type EmbedLines = Rc<Vec<(usize, crate::embed_edit::Embed)>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Block {
    None,
    Code,
    FrontMatter,
    Quote,
    Callout(usize),
}

pub(super) fn hideable_marker(text: &str, line_start: bool) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    let bullet = line_start
        && (matches!(t, "-" | "*" | "+")
            || (t.ends_with(['.', ')']) && t.len() > 1 && t[..t.len() - 1].bytes().all(|b| b.is_ascii_digit())));
    let task = matches!(t, "[ ]" | "[x]" | "[X]");
    let html = t.starts_with('<') && t.len() > 2 && t.ends_with('>');
    let rule = t.len() >= 3 && (t.bytes().all(|b| b == b'-') || t.bytes().all(|b| b == b'=') || t.bytes().all(|b| b == b'*'));
    !(bullet || task || html || rule || t.starts_with('>') || t.starts_with("```") || t.starts_with("~~~"))
}

pub(super) fn hideable_rule(t: &str) -> bool {
    t.len() >= 3 && b"-*_".iter().any(|c| t.bytes().all(|b| b == *c))
}

impl FastEditor {
    pub(super) fn figures_of(view: &mut DocView, doc: &Document) -> Rc<Vec<blocks::Figure>> {
        match &view.figures {
            Some((r, f)) if *r == doc.revision() => Rc::clone(f),
            _ => {
                let f = Rc::new(if doc.large { Vec::new() } else { blocks::figures(&doc.text()) });
                view.figures = Some((doc.revision(), Rc::clone(&f)));
                f
            }
        }
    }

    pub(super) fn embeds_of(view: &mut DocView, doc: &Document) -> EmbedLines {
        if let Some((r, e)) = &view.embeds
            && *r == doc.revision()
        {
            return Rc::clone(e);
        }
        let mut out = Vec::new();
        if !doc.large {
            let text = doc.text();
            if text.contains("![[") {
                let code = blocks::verbatim_blocks(&text);
                let mut at = 0;
                for (i, line) in text.split('\n').enumerate() {
                    let start = at;
                    at += line.len() + 1;
                    if !line.contains("![[") || code.iter().any(|r| r.contains(&start)) {
                        continue;
                    }
                    if let Some(e) = crate::embed_edit::embed_on_line(line) {
                        out.push((i, e));
                    }
                }
            }
        }
        let e = Rc::new(out);
        view.embeds = Some((doc.revision(), Rc::clone(&e)));
        e
    }

    pub(super) fn block_of(view: &mut DocView, doc: &Document, line: usize) -> Block {
        if view.block_memo.0 != doc.revision() {
            view.block_memo = (doc.revision(), HashMap::new());
        }
        if let Some(b) = view.block_memo.1.get(&line) {
            return *b;
        }
        let b = Self::block_of_uncached(view, doc, line);
        view.block_memo.1.insert(line, b);
        b
    }

    fn block_of_uncached(view: &mut DocView, doc: &Document, line: usize) -> Block {
        let buf = doc.buffer();
        if line >= buf.len_lines() {
            return Block::None;
        }
        let lr = buf.line_range(line);
        let b0 = buf.char_to_byte(lr.start);
        let b1 = buf.char_to_byte(lr.end).max(b0 + 1);
        let runs = Self::runs_for(view, doc, line..line + 1);
        let i = runs.partition_point(|r| r.range.end <= b0);
        let mut quote = false;
        for r in runs[i..].iter().take_while(|r| r.range.start < b1) {
            if r.style.code_block {
                return Block::Code;
            }
            if r.style.front_matter {
                return Block::FrontMatter;
            }
            quote |= r.style.quote;
        }
        if !quote {
            return Block::None;
        }
        let mut l = line;
        loop {
            let t = buf.line(l);
            if let Some(h) = quire_app::markdown::callout::parse_header(&t) {
                let k = quire_app::markdown::callout::KINDS.iter().position(|k| k.id == h.kind.id).unwrap_or(0);
                return Block::Callout(k);
            }
            if l == 0 || line - l > FARTHEST_CALLOUT_HEADER || !is_quote_line(&buf.line(l - 1)) {
                return Block::Quote;
            }
            l -= 1;
        }
    }

    pub(super) fn line_image(ctx: &egui::Context, ws: &Workspace, doc: &Document, line: usize) -> Option<String> {
        if !ws.settings.inline_images {
            return None;
        }
        let text = doc.buffer().line(line);
        let target = quire_app::attach::image_embed(&text)?;
        crate::locked_media::uri(ctx, ws, target)
    }

    pub(super) fn image_size(ui: &Ui, uri: &str, width: f32) -> Option<Vec2> {
        let img = egui::Image::new(uri.to_string());
        match img.load_for_size(ui.ctx(), Vec2::new(width, MAX_IMAGE_HEIGHT)) {
            Ok(egui::load::TexturePoll::Ready { texture }) => {
                let s = texture.size;
                let scale = (width / s.x).min(MAX_IMAGE_HEIGHT / s.y).min(1.0);
                Some(s * scale)
            }
            Ok(egui::load::TexturePoll::Pending { .. }) => {
                ui.ctx().request_repaint_after(Duration::from_millis(50));
                Some(Vec2::new(width.min(120.0), 30.0))
            }
            Err(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_preview_hides_syntax_but_keeps_structure() {
        for (m, start) in [("**", false), ("*", false), ("# ", true), ("[[", false), ("]](x)", false), ("`", false), ("==", false)] {
            assert!(hideable_marker(m, start), "{m:?} should hide");
        }
        for (m, start) in [
            ("-", true),
            ("*", true),
            ("12.", true),
            ("[ ]", true),
            ("[x]", true),
            ("> ", true),
            ("```rust", true),
            ("---", true),
            ("<br>", false),
        ] {
            assert!(!hideable_marker(m, start), "{m:?} should stay");
        }
    }

    #[test]
    fn a_rule_is_three_or_more_of_one_character() {
        assert!(hideable_rule("---") && hideable_rule("***") && !hideable_rule("--") && !hideable_rule("-*-"));
    }
}
