// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{Color32, TextureHandle, Vec2};

pub(crate) const AVAILABLE: bool = cfg!(feature = "typeset");

#[cfg(feature = "typeset")]
mod engine;
#[cfg(feature = "typeset")]
pub(crate) use engine::{request, request_zoomed, zoom_bucket};

#[cfg(not(feature = "typeset"))]
pub(crate) fn request(_ctx: &egui::Context, _job: &Job) -> Out {
    Out::Pending
}

#[cfg(not(feature = "typeset"))]
pub(crate) fn request_zoomed(_ctx: &egui::Context, _job: &Job, _bucket: f32) -> Out {
    Out::Pending
}

#[cfg(not(feature = "typeset"))]
pub(crate) const fn zoom_bucket(_factor: f32) -> Option<f32> {
    None
}

#[derive(Debug, Clone, PartialEq, Hash)]
pub(crate) enum Job {
    Math { latex: String, display: bool, size: u32, color: [u8; 4] },
    Diagram { source: String, dark: bool },
}

#[derive(Clone)]
pub(crate) struct Picture {
    pub texture: TextureHandle,
    pub size: Vec2,
    pub baseline: f32,
}

#[derive(Clone)]
#[cfg_attr(not(feature = "typeset"), expect(dead_code, reason = "Quire Lite never renders, so only Pending is made"))]
pub(crate) enum Out {
    Pending,
    Ready(Picture),
    Failed(String),
}

pub(crate) fn rgba(c: Color32) -> [u8; 4] {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    [r, g, b, a]
}
