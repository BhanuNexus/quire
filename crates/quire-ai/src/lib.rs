// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

#[cfg(feature = "client")]
pub mod catalog;
#[cfg(feature = "client")]
pub mod download;
#[cfg(feature = "client")]
pub mod engine;
#[cfg(feature = "client")]
pub mod local;
#[cfg(feature = "client")]
pub mod memory;
pub mod protocol;
#[cfg(feature = "client")]
pub mod readiness;
pub mod toolcall;
pub mod wav;
