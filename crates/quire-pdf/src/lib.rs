// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

pub mod annot;
pub mod find;
#[cfg(feature = "text")]
pub mod text;

#[cfg(feature = "text")]
pub use text::{PageInfo, PageText, PdfDoc};

pub const CAN_RENDER: bool = cfg!(feature = "render");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfError {
    NotAvailable(&'static str),
    Unreadable(String),
}

impl std::fmt::Display for PdfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAvailable(what) => write!(f, "{what} isn't available in this version of Quire"),
            Self::Unreadable(why) => write!(f, "can't read this PDF: {why}"),
        }
    }
}

impl std::error::Error for PdfError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub const MAX_SIDE: f32 = 8000.0;

pub const MAX_PIXELS: f32 = 40_000_000.0;

const MIN_SCALE: f64 = 0.05;

pub fn page_scale(want: f32, width: f32, height: f32) -> Option<f32> {
    if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
        return None;
    }
    let want = if want.is_finite() { want } else { 1.0 };
    let (w, h) = (f64::from(width), f64::from(height));
    let by_side = f64::from(MAX_SIDE) / w.max(h);
    let by_area = (f64::from(MAX_PIXELS) / (w * h)).sqrt();
    let at_least_one_pixel = 1.0 / w.min(h);
    let scale = f64::from(want).max(MIN_SCALE).max(at_least_one_pixel).min(by_side).min(by_area);
    (scale.is_finite() && w * scale >= 1.0 && h * scale >= 1.0).then_some(scale as f32)
}

#[cfg(feature = "render")]
pub fn render_page(doc: &PdfDoc, page: usize, scale: f32) -> Result<PageImage, PdfError> {
    use hayro::{RenderCache, RenderSettings, render};
    use hayro_interpret::InterpreterSettings;

    let p = doc.page(page)?;
    text::guard("Showing this page", || {
        let (w, h) = p.render_dimensions();
        let scale = page_scale(scale, w, h).ok_or_else(|| PdfError::Unreadable("this page has no usable size".into()))?;
        let cache = RenderCache::new();
        let settings =
            RenderSettings { x_scale: scale, y_scale: scale, bg_color: hayro::vello_cpu::color::palette::css::WHITE, ..Default::default() };
        let pix = render(p, &cache, &InterpreterSettings::default(), &settings);
        let (width, height) = (u32::from(pix.width()), u32::from(pix.height()));
        let rgba: Vec<u8> = pix.take_unpremultiplied().into_iter().flat_map(|c| [c.r, c.g, c.b, c.a]).collect();
        Ok(PageImage { width, height, rgba })
    })?
}

pub use quire_base::enc::sha256_hex;
