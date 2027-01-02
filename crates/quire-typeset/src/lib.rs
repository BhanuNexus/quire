// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

mod cache;
mod diagram;
pub mod fonts;
mod markdown;
mod math;
mod world;

pub use diagram::diagram_svg;
pub use markdown::{BIB_STYLES, BibCite, Bibliography, CiteForm, ImageLoader, PageSize, PdfOptions, cite_placeholder, markdown_pdf};
pub use math::{MathStyle, math_svg};

#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    pub svg: String,
    pub width_pt: f32,
    pub height_pt: f32,
    pub baseline_pt: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TypesetError {
    #[error("LaTeX error: {0}")]
    Latex(String),
    #[error("{0}")]
    Typst(String),
    #[error("diagram error: {0}")]
    Diagram(String),
    #[error("{0}")]
    Invalid(String),
    #[error("internal error: {0}")]
    Internal(String),
}

pub(crate) fn typst_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
