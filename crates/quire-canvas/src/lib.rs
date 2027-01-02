// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

pub mod drawing;
pub mod excalidraw;
pub mod geom;
pub mod ink;
pub mod model;
pub mod ojson;
pub mod ops;
mod rng;

pub use model::{Canvas, Color, Edge, Node, NodeKind, parse, to_canonical};
